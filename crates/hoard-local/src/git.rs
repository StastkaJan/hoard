//! git by shelling out (ADR 0003): `history` (log, blame) and proposals (plumbing commits on
//! branches, merge). User input never becomes a git option: paths go after `--` with literal
//! pathspecs, and the only refs are our own (`proposal/<ulid>`) or read from git.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use hoard_core::model::{Source, SourceKind};
use hoard_core::notes::MAX_PROPOSAL_BYTES;
use hoard_core::ports::{BlameRun, Commit};
use hoard_core::secrets::redact;

use crate::config::{self, Config};
use crate::guard;

/// Commits and merges Hoard makes are committed by Hoard; authors vary.
const HOARD: (&str, &str) = ("hoard", "hoard@localhost");
const AGENT_EMAIL: &str = "agent@hoard.invalid";

/// Runs `git <args>` in `dir`; stdout, or stderr + stdout as the error.
fn run(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&str>,
) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args(["-c", "core.quotepath=off", "-c", "color.ui=never"])
        .args(args)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_COMMITTER_NAME", HOARD.0)
        .env("GIT_COMMITTER_EMAIL", HOARD.1)
        .envs(env.iter().copied())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("git: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes())
            .map_err(|e| format!("git {}: {e}", args[0]))?;
    }
    let o = child
        .wait_with_output()
        .map_err(|e| format!("git {}: {e}", args[0]))?;
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    if o.status.success() {
        return Ok(out);
    }
    let err = String::from_utf8_lossy(&o.stderr);
    Err(format!(
        "git {}: {}",
        args[0],
        format!("{}\n{}", err.trim(), out.trim()).trim()
    ))
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    run(dir, args, &[], None)
}

/// `git --version` works (checked once per process).
pub fn available() -> bool {
    static GIT: OnceLock<bool> = OnceLock::new();
    *GIT.get_or_init(|| {
        Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

pub fn is_repo(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|o| o.trim() == "true")
}

/// Newest-first commits touching `rel` (relative to `dir`), at most `limit`.
pub fn log(dir: &Path, rel: &str, limit: usize) -> Result<Vec<Commit>, String> {
    let n = format!("-n{limit}");
    let out = git(
        dir,
        &[
            "log",
            &n,
            "--date=format:%Y-%m-%d %H:%M",
            "--format=%H%x1f%an%x1f%ad%x1f%s",
            "--",
            rel,
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\x1f');
            Some(Commit {
                hash: f.next()?.into(),
                author: f.next()?.into(),
                date: f.next()?.into(),
                subject: f.next().unwrap_or("").into(),
            })
        })
        .collect())
}

/// Runs of consecutive lines in `start..=end` of `rel` last changed by the same commit.
pub fn blame(dir: &Path, rel: &str, start: u32, end: u32) -> Result<Vec<BlameRun>, String> {
    let range = format!("-L{start},{end}");
    let out = git(dir, &["blame", "--line-porcelain", &range, "--", rel])?;
    Ok(parse_blame(&out))
}

fn parse_blame(out: &str) -> Vec<BlameRun> {
    let mut runs: Vec<BlameRun> = Vec::new();
    let (mut hash, mut line, mut author, mut time, mut tz, mut subject) = (
        String::new(),
        0,
        String::new(),
        0i64,
        String::new(),
        String::new(),
    );
    for l in out.lines() {
        if l.starts_with('\t') {
            // The line's content ends its record; it is never returned.
            match runs.last_mut() {
                Some(r) if r.commit.hash == hash && r.end + 1 == line => r.end = line,
                _ => runs.push(BlameRun {
                    start: line,
                    end: line,
                    commit: Commit {
                        hash: hash.clone(),
                        author: author.clone(),
                        date: date(time, &tz),
                        subject: subject.clone(),
                    },
                }),
            }
        } else if let Some(v) = l.strip_prefix("author ") {
            author = v.into();
        } else if let Some(v) = l.strip_prefix("author-time ") {
            time = v.parse().unwrap_or(0);
        } else if let Some(v) = l.strip_prefix("author-tz ") {
            tz = v.into();
        } else if let Some(v) = l.strip_prefix("summary ") {
            subject = v.into();
        } else {
            let mut f = l.split(' ');
            let h = f.next().unwrap_or("");
            if matches!(h.len(), 40 | 64) && h.bytes().all(|b| b.is_ascii_hexdigit()) {
                hash = h.into();
                line = f.nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
            }
        }
    }
    runs
}

/// `YYYY-MM-DD HH:MM` of unix `secs` in time zone `tz` (`+0100`).
fn date(secs: i64, tz: &str) -> String {
    let off = match (tz.get(..1), tz.get(1..3), tz.get(3..5)) {
        (Some(sign), Some(h), Some(m)) => {
            let o = h.parse::<i64>().unwrap_or(0) * 3600 + m.parse::<i64>().unwrap_or(0) * 60;
            if sign == "-" { -o } else { o }
        }
        _ => 0,
    };
    let local = secs + off;
    let (hh, mm) = (local.rem_euclid(86_400) / 3600, local.rem_euclid(3600) / 60);
    // Civil-from-days (H. Hinnant).
    let z = local.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!(
        "{:04}-{m:02}-{d:02} {hh:02}:{mm:02}",
        yoe + era * 400 + i64::from(m <= 2)
    )
}

/// First `hoard mcp` on a machine: `$HOARD_HOME/kb` becomes a git repo (branch `main`, one
/// empty commit) registered as the writable knowledge source `kb`. Does nothing when git is
/// missing, a source is already named `kb`, or the folder exists (a removed `kb` stays removed).
pub fn ensure_kb(home: &Path) -> Result<(), String> {
    let cfg_path = home.join("config.toml");
    let mut cfg = Config::load(&cfg_path)?;
    if !available() || cfg.sources.iter().any(|s| s.name == "kb") {
        return Ok(());
    }
    let dir = home.join("kb");
    let _ = std::fs::create_dir_all(home);
    // create_dir (not _all) claims the folder, so two first sessions do not both init it.
    match std::fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    git(&dir, &["init", "-q"])?;
    git(&dir, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
    run(
        &dir,
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "hoard: init knowledge base",
        ],
        &[("GIT_AUTHOR_NAME", HOARD.0), ("GIT_AUTHOR_EMAIL", HOARD.1)],
        None,
    )?;
    let (root, _) = config::canonical_root(&dir)?;
    cfg.add(Source {
        name: "kb".into(),
        root,
        kind: SourceKind::Knowledge,
        writable: true,
        auto_approve: false,
        push: false,
    })?;
    cfg.save(&cfg_path)?;
    eprintln!("kb: created {} (source kb)", dir.display());
    Ok(())
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A ULID: 48-bit milliseconds + 80 bits from blake3 of (time, pid, counter).
pub fn ulid() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mut seed = now.as_nanos().to_le_bytes().to_vec();
    seed.extend(std::process::id().to_le_bytes());
    seed.extend(N.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    let rand = blake3::hash(&seed);
    let mut v = (now.as_millis() & ((1 << 48) - 1)) << 80;
    for (i, b) in rand.as_bytes()[..10].iter().enumerate() {
        v |= u128::from(*b) << (8 * i);
    }
    (0..26)
        .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
        .collect()
}

/// `id` (any case) as a ULID, or `None`: the only proposal ids that reach git.
pub fn proposal_id(id: &str) -> Option<String> {
    let id = id.to_ascii_uppercase();
    (id.len() == 26 && id.bytes().all(|b| CROCKFORD.contains(&b))).then_some(id)
}

/// An MCP client name as a git author name: no control characters or `<>`, ≤ 64 chars.
pub fn author(client: Option<&str>) -> String {
    let name: String = client
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>'))
        .take(64)
        .collect();
    match name.trim() {
        "" => "hoard-agent".into(),
        n => n.into(),
    }
}

/// The branch proposals start from and merge into: origin's HEAD, else `main`, else `master`.
fn default_branch(root: &Path) -> Result<String, String> {
    let origin = git(
        root,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .ok()
    .and_then(|r| r.trim().strip_prefix("origin/").map(str::to_string));
    origin
        .into_iter()
        .chain(["main".into(), "master".into()])
        .find(|b| {
            git(
                root,
                &["rev-parse", "-q", "--verify", &format!("refs/heads/{b}")],
            )
            .is_ok()
        })
        .ok_or_else(|| {
            format!(
                "{}: no default branch (origin/HEAD, main or master)",
                root.display()
            )
        })
}

/// What to propose; `rel` passed `notes::proposal_path`.
pub struct Draft<'a> {
    pub id: &'a str,
    pub rel: &'a str,
    pub content: Option<&'a str>,
    pub patch: Option<&'a str>,
    pub reason: &'a str,
    pub author: &'a str,
}

/// Commits `d` on a new branch `proposal/<id>` from the default branch with plumbing and a
/// temporary index under `tmp`: no checkout, no worktree, no hooks, no filters, so the
/// user's branch and working tree are never touched. `auto_approve` sources then merge it
/// at once. Returns the status to record and, when an `auto_approve` proposal was left for
/// review, why.
pub fn propose(
    src: &Source,
    tmp: &Path,
    d: &Draft,
) -> Result<(&'static str, Option<String>), String> {
    let root = Path::new(&src.root);
    if !src.writable {
        return Err(format!(
            "propose: source {} is not writable (proposals need `hoard add --writable`)",
            src.name
        ));
    }
    if !is_repo(root) {
        return Err(format!(
            "propose: source {} is not a git repository",
            src.name
        ));
    }
    // The checkout the proposal will be merged into must not lead `rel` outside the root.
    guard::write_target(root, d.rel)?;
    // Source roots may be a folder inside the repo; plumbing runs at the top.
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    let prefix = git(root, &["rev-parse", "--show-prefix"])?;
    let base = default_branch(root)?;
    std::fs::create_dir_all(tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let index = tmp.join(format!("index-{}", d.id));
    let made = commit_draft(
        Path::new(top.trim()),
        &index,
        &tmp.join("no-hooks"),
        &base,
        prefix.trim(),
        d,
    );
    let _ = std::fs::remove_file(&index);
    made?;
    if !src.auto_approve {
        return Ok(("open", None));
    }
    Ok(match merge(root, d.id) {
        Ok(Merged::Done) => ("applied", None),
        Ok(Merged::Conflict(why)) => ("conflict", Some(format!("merge conflict: {why}"))),
        Err(why) => ("open", Some(why)),
    })
}

/// Builds the proposal commit for `<prefix><rel>` (the source root is `prefix` below the repo
/// top `top`) on `base` in the temporary `index`, checks the resulting file, and creates
/// `proposal/<id>`.
fn commit_draft(
    top: &Path,
    index: &Path,
    no_hooks: &Path,
    base: &str,
    prefix: &str,
    d: &Draft,
) -> Result<(), String> {
    let repo_rel = &format!("{prefix}{}", d.rel);
    let utf8 = |p: &Path| {
        p.to_str()
            .map(str::to_string)
            .ok_or_else(|| format!("propose: {} is not UTF-8", p.display()))
    };
    let (index, no_hooks) = (utf8(index)?, utf8(no_hooks)?);
    // Env config ranks like `-c`: an empty hooks dir (no reference-transaction etc.), no fsmonitor.
    let env = [
        ("GIT_INDEX_FILE", index.as_str()),
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "core.hooksPath"),
        ("GIT_CONFIG_VALUE_0", no_hooks.as_str()),
        ("GIT_CONFIG_KEY_1", "core.fsmonitor"),
        ("GIT_CONFIG_VALUE_1", "false"),
    ];
    let g = |args: &[&str], stdin: Option<&str>| {
        run(top, args, &env, stdin).map(|o| o.trim().to_string())
    };
    let parent = g(
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{base}^{{commit}}"),
        ],
        None,
    )?;
    g(&["read-tree", &parent], None)?;
    if let Some(c) = d.content {
        let blob = g(&["hash-object", "-w", "--no-filters", "--stdin"], Some(c))?;
        let info = format!("100644,{blob},{repo_rel}");
        g(&["update-index", "--add", "--cacheinfo", &info], None)
            .map_err(|e| format!("propose: {e}"))?;
    }
    if let Some(p) = d.patch {
        let dir = format!("--directory={prefix}");
        let apply = |extra: &[&str]| {
            let mut a = vec!["apply"];
            a.extend_from_slice(extra);
            if !prefix.is_empty() {
                a.push(&dir);
            }
            a.push("-");
            run(top, &a, &env, Some(p)).map_err(|e| format!("propose: patch: {e}"))
        };
        let numstat = apply(&["--numstat"])?;
        let rows: Vec<Vec<&str>> = numstat
            .lines()
            .map(|l| l.splitn(3, '\t').collect())
            .collect();
        let paths: Vec<&str> = rows.iter().filter_map(|r| r.get(2).copied()).collect();
        if paths.is_empty() || paths.iter().any(|p| *p != repo_rel) {
            return Err(format!(
                "propose: refused patch: it must change {} only (touches {})",
                d.rel,
                paths.join(", ")
            ));
        }
        let summary = apply(&["--summary"])?;
        let summary = summary.trim();
        if rows.iter().any(|r| r[0] == "-")
            || !(summary.is_empty() || summary == format!("create mode 100644 {repo_rel}"))
        {
            return Err(format!(
                "propose: refused patch: it may only edit or create {} as a text file (no rename, copy, delete, mode change, symlink or binary): {summary}",
                d.rel
            ));
        }
        apply(&["--cached"]).map_err(|e| format!("propose: patch does not apply: {e}"))?;
    }
    // What the branch will hold: a regular file within the size cap and with no secrets.
    let staged = g(&["ls-files", "-s", "--", repo_rel], None)?;
    let mut f = staged.split([' ', '\t']);
    let (mode, blob) = (f.next().unwrap_or(""), f.next().unwrap_or(""));
    if !matches!(mode, "100644" | "100755") {
        return Err(format!(
            "propose: refused: {} would not be a regular file",
            d.rel
        ));
    }
    let text = g(&["cat-file", "blob", blob], None)?;
    if text.len() > MAX_PROPOSAL_BYTES {
        return Err(format!(
            "propose: refused: larger than {} KB",
            MAX_PROPOSAL_BYTES / 1024
        ));
    }
    if let Some(line) = redact(&text).1.first() {
        return Err(format!("propose: refused: line {line} looks like a secret"));
    }
    let tree = g(&["write-tree"], None)?;
    if tree == g(&["rev-parse", &format!("{parent}^{{tree}}")], None)? {
        return Err(format!("propose: no change to {}", d.rel));
    }
    let msg = format!(
        "hoard: propose {}\n\n{}\n\nHoard-Proposal: {}\n",
        d.rel, d.reason, d.id
    );
    let author = [
        ("GIT_AUTHOR_NAME", d.author),
        ("GIT_AUTHOR_EMAIL", AGENT_EMAIL),
    ];
    let commit = run(
        top,
        &["commit-tree", &tree, "-p", &parent],
        &[&env[..], &author[..]].concat(),
        Some(&msg),
    )?;
    // Create-only: an existing branch of that name is never moved.
    g(
        &[
            "update-ref",
            &format!("refs/heads/proposal/{}", d.id),
            commit.trim(),
            "",
        ],
        None,
    )?;
    Ok(())
}

/// `git diff <default>...proposal/<id>`.
pub fn diff(root: &Path, id: &str) -> Result<String, String> {
    let base = default_branch(root)?;
    git(root, &["diff", &format!("{base}...proposal/{id}"), "--"])
}

/// `rel` (relative to `root`) as committed on `proposal/<id>`; `None` if not there.
pub fn branch_file(root: &Path, id: &str, rel: &str) -> Option<String> {
    git(
        root,
        &["cat-file", "blob", &format!("proposal/{id}:./{rel}")],
    )
    .ok()
}

pub enum Merged {
    Done,
    /// Merge aborted; the branch is kept. Holds git's account of the conflict.
    Conflict(String),
}

pub fn branch_exists(root: &Path, id: &str) -> bool {
    let r = format!("refs/heads/proposal/{id}");
    git(root, &["rev-parse", "-q", "--verify", &r]).is_ok()
}

/// Why `root`'s checkout is not Hoard's to merge into: a merge, cherry-pick, revert or rebase
/// the user started, or staged changes.
fn busy(root: &Path) -> Option<String> {
    for (head, what) in [
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ] {
        if git(root, &["rev-parse", "-q", "--verify", head]).is_ok() {
            return Some(format!("a {what} in progress ({head})"));
        }
    }
    for dir in ["rebase-merge", "rebase-apply"] {
        if git(root, &["rev-parse", "--git-path", dir]).is_ok_and(|p| root.join(p.trim()).exists())
        {
            return Some(format!("a rebase in progress ({dir})"));
        }
    }
    git(root, &["diff", "--cached", "--quiet"])
        .is_err()
        .then(|| "staged changes in the index".into())
}

/// Merges `proposal/<id>` into the default branch (fast-forward if possible), which must be
/// checked out in `root` with nothing in progress and nothing staged; on conflict aborts the
/// merge (only ever one it started). Deletes the branch once merged. A branch already gone
/// counts as merged if the default branch has a commit with its `Hoard-Proposal:` trailer.
pub fn merge(root: &Path, id: &str) -> Result<Merged, String> {
    let base = default_branch(root)?;
    let branch = format!("proposal/{id}");
    if !branch_exists(root, id) {
        if merged(root, id)? {
            return Ok(Merged::Done);
        }
        return Err(format!(
            "{}: branch {branch} is gone and {base} has no commit with `Hoard-Proposal: {id}`; reject it with `hoard review reject {id}`",
            root.display()
        ));
    }
    let head = git(root, &["symbolic-ref", "-q", "--short", "HEAD"]).unwrap_or_default();
    if head.trim() != base {
        return Err(format!(
            "{}: check out {base} first (HEAD is {})",
            root.display(),
            head.trim()
        ));
    }
    if let Some(why) = busy(root) {
        return Err(format!(
            "{}: {why}; finish it or clean it up, then approve again (Hoard leaves it alone)",
            root.display()
        ));
    }
    // A merge commit needs an author; fall back to Hoard where git has no identity.
    let env: &[(&str, &str)] = if git(root, &["var", "GIT_AUTHOR_IDENT"]).is_ok() {
        &[]
    } else {
        &[("GIT_AUTHOR_NAME", HOARD.0), ("GIT_AUTHOR_EMAIL", HOARD.1)]
    };
    let msg = format!("Merge proposal {id}\n\nHoard-Proposal: {id}");
    match run(
        root,
        &["merge", "--no-edit", "-m", &msg, &branch],
        env,
        None,
    ) {
        Ok(_) => {
            delete_branch(root, id)?;
            Ok(Merged::Done)
        }
        // `busy` saw no MERGE_HEAD before, so this merge is ours to abort.
        Err(e) if git(root, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok() => {
            git(root, &["merge", "--abort"])?;
            Ok(Merged::Conflict(e))
        }
        Err(e) => Err(e),
    }
}

/// The default branch has a commit with the trailer `Hoard-Proposal: <id>`.
pub fn merged(root: &Path, id: &str) -> Result<bool, String> {
    let base = default_branch(root)?;
    let grep = format!("--grep=Hoard-Proposal: {id}");
    let found = git(
        root,
        &[
            "log",
            "-n1",
            "-F",
            &grep,
            "--format=%H",
            &format!("refs/heads/{base}"),
        ],
    )?;
    Ok(!found.trim().is_empty())
}

/// Unified diff of `old` → `new` for `rel`, via `git diff --no-index` on files under `tmp`.
pub fn diff_texts(tmp: &Path, rel: &str, old: &str, new: &str) -> Result<String, String> {
    let dir = tmp.join(format!("diff-{}", ulid()));
    let write = |side: &str, text: &str| {
        let p = dir.join(side);
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&p, text))
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    let out = write("a", old)
        .and_then(|()| write("b", new))
        .and_then(|()| {
            Command::new("git")
                .current_dir(&dir)
                .args(["-c", "color.ui=never", "diff", "--no-index", "--", "a", "b"])
                .output()
                .map_err(|e| format!("git: {e}"))
        });
    let _ = std::fs::remove_dir_all(&dir);
    let out = out?;
    // Exit 1 means "differs".
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(format!(
            "git diff: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (a, b) = (format!("a/{rel}"), format!("b/{rel}"));
    Ok(text
        .split_inclusive('\n')
        .map(|l| {
            match l.starts_with("diff --git ") || l.starts_with("--- ") || l.starts_with("+++ ") {
                true => l.replace("a/a", &a).replace("b/b", &b),
                false => l.to_string(),
            }
        })
        .collect())
}

/// Deletes `proposal/<id>`; a branch already gone is fine.
pub fn delete_branch(root: &Path, id: &str) -> Result<(), String> {
    if !branch_exists(root, id) {
        return Ok(());
    }
    git(root, &["branch", "-D", &format!("proposal/{id}")]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_in_author_time_zone() {
        assert_eq!(date(0, "+0000"), "1970-01-01 00:00");
        // 2026-11-13 23:30 UTC is the 14th in Prague (+0100), still the 13th in New York.
        let t = 1_794_612_600;
        assert_eq!(date(t, "+0000"), "2026-11-13 23:30");
        assert_eq!(date(t, "+0100"), "2026-11-14 00:30");
        assert_eq!(date(t, "-0500"), "2026-11-13 18:30");
        assert_eq!(date(t, "+0545"), "2026-11-14 05:15");
        assert_eq!(date(951_782_400, "+0000"), "2000-02-29 00:00");
    }

    #[test]
    fn blame_porcelain_runs() {
        let rec = |h: char, line: u32, who: &str| {
            format!(
                "{} {line} {line}\nauthor {who}\nauthor-mail <x>\nauthor-time 0\nauthor-tz +0000\nsummary s{h}\nfilename f\n\tcontent\n",
                h.to_string().repeat(40)
            )
        };
        let out = [
            rec('a', 3, "Ann"),
            rec('a', 4, "Ann"),
            rec('b', 5, "Bo"),
            rec('a', 6, "Ann"),
        ]
        .concat();
        let runs: Vec<(u32, u32, String)> = parse_blame(&out)
            .into_iter()
            .map(|r| (r.start, r.end, r.commit.author))
            .collect();
        assert_eq!(
            runs,
            [
                (3, 4, "Ann".into()),
                (5, 5, "Bo".into()),
                (6, 6, "Ann".into())
            ]
        );
    }

    #[test]
    fn ids_and_authors() {
        let (a, b) = (ulid(), ulid());
        assert_ne!(a, b);
        assert_eq!(proposal_id(&a.to_lowercase()), Some(a));
        for bad in [
            "",
            "-x",
            "01ARZ3NDEKTSV4RRFFQ69G5FAU",
            "../../../../etc/passwd/xxxxxx",
        ] {
            assert_eq!(proposal_id(bad), None, "{bad}");
        }
        assert_eq!(author(Some("claude <code>\n")), "claude code");
        assert_eq!(author(Some(" \u{7} ")), "hoard-agent");
        assert_eq!(author(None), "hoard-agent");
    }
}
