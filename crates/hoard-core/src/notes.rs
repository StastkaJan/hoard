//! Notes (plan 3.1): frontmatter, title, type and links of a markdown file; skills and tone
//! guides as MCP prompts (3.6). Pure: the host reads files and stores rows.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::model::Note;
use crate::ports::NoteHit;

pub const TYPES: &[&str] = &["note", "decision", "howto", "gotcha", "skill", "tone"];

/// `[[Target]]`, `[[Target|alias]]`, `[[Target#heading]]`.
static WIKI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\[([^\[\]|#]+)[^\[\]]*\]\]").unwrap());
/// `[text](rel/path.md)` or `(path.md#anchor)`; URLs are dropped in `resolve`.
static MD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\]\(<?([^)\s<>#]+\.(?:md|markdown))(?:#[^)\s>]*)?>?(?:\s[^)]*)?\)").unwrap()
});

/// Largest proposed note (content, patch, or the file a patch produces).
pub const MAX_PROPOSAL_BYTES: usize = 256 * 1024;

/// A proposal path in stored form (`/`-separated), or why it is refused: must be a relative,
/// normalised `.md` path with no `.`/`..`/empty segment, no `.git`, no `:` (drives, NTFS
/// streams), no `~` (8.3 short names such as `GIT~1`), no segment ending in `.` or space
/// (Windows aliases), and not a secret path. The host still checks it against the disk.
pub fn proposal_path(path: &str) -> Result<String, String> {
    let p = path.replace('\\', "/");
    let refuse = |why: &str| Err(format!("refused path {path:?}: {why}"));
    if p.is_empty() || p.len() > 512 || p.starts_with('/') {
        return refuse("want a relative path inside the source");
    }
    if !p.ends_with(".md") {
        return refuse("only .md notes can be proposed");
    }
    for seg in p.split('/') {
        if matches!(seg, "" | "." | "..")
            || seg.eq_ignore_ascii_case(".git")
            || seg.ends_with(['.', ' '])
            || seg.contains([':', '~'])
            || seg.contains(char::is_control)
        {
            return refuse("want a normalised relative path (no ., .., .git, :, ~)");
        }
        // Windows device names, whatever the extension (`nul.md`, `COM1.x.md`).
        let dev = seg.split('.').next().unwrap_or("").to_ascii_uppercase();
        let numbered = |p: &str| {
            dev.strip_prefix(p)
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        };
        if matches!(
            dev.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || numbered("COM")
            || numbered("LPT")
        {
            return refuse("Windows device name");
        }
    }
    if crate::secrets::is_secret_path(&p) {
        return refuse("secret path");
    }
    Ok(p)
}

/// Frontmatter YAML (between a leading `---` line and the next `---`/`...` line) and the body.
pub fn split(text: &str) -> (Option<&str>, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return (None, text);
    };
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if matches!(line.trim_end(), "---" | "...") {
            return (Some(&rest[..at]), &rest[at + line.len()..]);
        }
        at += line.len();
    }
    (None, text)
}

/// The note of a markdown file at source-relative `path`, plus a warning when the
/// frontmatter is unusable (the file is then read as plain markdown).
pub fn parse(path: &str, text: &str) -> (Note, Option<String>) {
    let (yaml, mut body) = split(text);
    let mut warning = None;
    let meta = match yaml.map(serde_saphyr::from_str::<Value>) {
        None | Some(Ok(Value::Null)) => Map::new(),
        Some(Ok(Value::Object(m))) => m,
        Some(other) => {
            let why = other
                .err()
                .map_or("not a mapping".into(), |e| e.to_string());
            warning = Some(format!("frontmatter ignored ({why})"));
            body = text;
            Map::new()
        }
    };
    let str_of = |k: &str| meta.get(k).and_then(Value::as_str).map(str::trim);
    let file = path.rsplit('/').next().unwrap_or(path);
    let kind = match str_of("type") {
        Some(t) if TYPES.contains(&t) => t,
        Some(t) => {
            warning = Some(format!("unknown type {t:?}, read as note"));
            "note"
        }
        None if file == "SKILL.md" => "skill",
        None => "note",
    };
    let mut links: Vec<String> = Vec::new();
    let mut heading = None;
    let mut fenced = false;
    for line in body.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if heading.is_none() {
            heading = line.strip_prefix("# ").map(str::trim);
        }
        links.extend(WIKI.captures_iter(line).map(|c| wiki_key(&c[1])));
        links.extend(MD.captures_iter(line).filter_map(|c| resolve(path, &c[1])));
    }
    // Frontmatter `links`: paths if they end in .md, else titles/stems.
    for l in strings(meta.get("links")) {
        links.extend(match l.ends_with(".md") {
            true => resolve(path, &l),
            false => Some(wiki_key(&l)),
        });
    }
    links.sort();
    links.dedup();
    let note = Note {
        title: str_of("title")
            .filter(|t| !t.is_empty())
            .or(heading)
            .unwrap_or_else(|| stem(path))
            .to_string(),
        kind: kind.to_string(),
        tags: strings(meta.get("tags")),
        meta,
        links,
    };
    (note, warning)
}

/// A list, or one comma-separated string.
fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
            .collect(),
        Some(Value::String(s)) => s.split(',').map(|s| s.trim().to_string()).collect(),
        _ => Vec::new(),
    }
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect()
}

fn stem(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(s, _)| s)
}

/// Stored link target of a wiki link: `[[lowercased title or stem]]`, matched on read.
pub fn wiki_key(target: &str) -> String {
    let last = target.trim().rsplit('/').next().unwrap_or("");
    format!("[[{}]]", last.trim_end_matches(".md").to_lowercase())
}

/// Targets a link to `path` (titled `title`) may be stored under.
pub fn link_keys(path: &str, title: &str) -> [String; 3] {
    [path.to_string(), wiki_key(title), wiki_key(stem(path))]
}

/// `target` relative to the directory of `from` (or the root if it starts with `/`);
/// `None` for URLs and paths that leave the root.
/// shortcut: `%20`-style escapes are not decoded; decode when such links show up.
fn resolve(from: &str, target: &str) -> Option<String> {
    if target.contains("://") {
        return None;
    }
    let mut parts: Vec<&str> = match (target.starts_with('/'), from.rsplit_once('/')) {
        (false, Some((dir, _))) => dir.split('/').collect(),
        _ => Vec::new(),
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// A `type: skill` or `type: tone` note served as an MCP prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    /// Skill name, or `tone/<name>`; `<source>/` in front when two sources use it.
    pub name: String,
    pub description: String,
    pub source: String,
    pub path: String,
    pub kind: String,
    pub applies_to: Vec<String>,
    /// Only the first `default: true` tone of a source (by path) keeps it.
    pub default: bool,
}

/// Prompts of skill and tone notes ordered by source and path. A name used in two sources
/// gets a `<source>/` prefix; a name repeated within one source keeps its first note.
pub fn prompts(notes: &[NoteHit]) -> Vec<Prompt> {
    let mut out: Vec<Prompt> = Vec::new();
    for h in notes {
        let n = &h.note;
        let named = n.meta.get("name").and_then(Value::as_str).map(str::trim);
        let valid = |s: &str| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
        };
        let base = match named {
            Some(s) if valid(s) => s.to_string(),
            _ => {
                let title = slug(&n.title);
                let fallback = match n.kind.as_str() {
                    "skill" if h.path == "SKILL.md" || h.path.ends_with("/SKILL.md") => {
                        h.path.rsplit('/').nth(1).unwrap_or(h.source.as_str())
                    }
                    "tone" if !title.is_empty() => title.as_str(),
                    _ => stem(&h.path),
                };
                let s: String = fallback
                    .chars()
                    .map(|c| {
                        if valid(c.encode_utf8(&mut [0; 4])) {
                            c
                        } else {
                            '-'
                        }
                    })
                    .take(64)
                    .collect();
                if s.is_empty() { "prompt".into() } else { s }
            }
        };
        let given = n.meta.get("description").and_then(Value::as_str);
        let (name, description) = match n.kind.as_str() {
            "skill" => (
                base.to_string(),
                format!(
                    "Skill — fetch with prompts/get before working on this topic: {}",
                    given.unwrap_or(&base)
                ),
            ),
            "tone" => (
                format!("tone/{base}"),
                given.map_or_else(|| format!("Tone guide: {}", n.title), str::to_string),
            ),
            _ => continue,
        };
        let default = n.kind == "tone"
            && n.meta.get("default") == Some(&Value::Bool(true))
            && !out.iter().any(|p| p.source == h.source && p.default);
        out.push(Prompt {
            name,
            description: one_line(&description),
            source: h.source.clone(),
            path: h.path.clone(),
            kind: n.kind.clone(),
            applies_to: strings(n.meta.get("applies_to")),
            default,
        });
    }
    let mut sources: HashMap<String, Vec<String>> = HashMap::new();
    for p in &out {
        let s = sources.entry(p.name.clone()).or_default();
        if !s.contains(&p.source) {
            s.push(p.source.clone());
        }
    }
    let mut seen = Vec::new();
    out.retain_mut(|p| {
        if sources[&p.name].len() > 1 {
            p.name = format!("{}/{}", p.source, p.name);
        }
        let first = !seen.contains(&p.name);
        seen.push(p.name.clone());
        first
    });
    out
}

/// Lowercase ASCII letters and digits of `s`, other runs as one `-` (`Company Voice` ->
/// `company-voice`).
fn slug(s: &str) -> String {
    s.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// `s` with control characters dropped and whitespace collapsed; over 300 chars it is cut
/// at the last word boundary that leaves room for `…` (a single long word is cut hard).
fn one_line(s: &str) -> String {
    const MAX: usize = 300;
    let s: String = s
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= MAX {
        return s;
    }
    let head: String = s.chars().take(MAX - 1).collect();
    // `head` ends exactly on a word when the next char is the space after it.
    let cut = if s.chars().nth(MAX - 1) == Some(' ') {
        head.len()
    } else {
        head.rfind(' ').filter(|&i| i > 0).unwrap_or(head.len())
    };
    format!("{}…", &head[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(source: &str, path: &str, text: &str) -> NoteHit {
        NoteHit {
            source: source.into(),
            path: path.into(),
            note: parse(path, text).0,
        }
    }

    #[test]
    fn proposal_paths() {
        assert_eq!(proposal_path(r"tones\press.md").unwrap(), "tones/press.md");
        assert_eq!(proposal_path("a.md").unwrap(), "a.md");
        for bad in [
            "",
            "/abs.md",
            "C:/x.md",
            "c:x.md",
            "../x.md",
            "a/../x.md",
            "./x.md",
            "a//x.md",
            ".git/x.md",
            ".GIT/x.md",
            "GIT~1/x.md",
            "a./x.md",
            "a.md:stream.md",
            "x.txt",
            "x.md.exe",
            ".env.md",
            "a\nb.md",
        ] {
            assert!(proposal_path(bad).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn proposal_paths_refuse_windows_device_names() {
        for bad in [
            "con.md",
            "a/NUL.md",
            "Aux.x.md",
            "prn/x.md",
            "com1.md",
            "LPT9.md",
            "conin$.md",
            "CONOUT$/a.md",
        ] {
            let e = proposal_path(bad).unwrap_err();
            assert!(e.contains("device name"), "{bad:?}: {e}");
        }
        for good in [
            "console.md",
            "com10.md",
            "a/nulls.md",
            "comx.md",
            "auxiliary/a.md",
        ] {
            assert!(proposal_path(good).is_ok(), "{good:?} refused");
        }
    }

    #[test]
    fn prompt_names_and_descriptions_are_sanitised() {
        let notes = [
            hit(
                "kb",
                "skills/my skill/SKILL.md",
                "---\nname: \"evil\\nname\\u001b[31m\"\ndescription: \"line\\n\\n  two\\u001b[0m\\tend\"\n---\n",
            ),
            hit(
                "kb",
                "tones/t.md",
                &format!("---\ntype: tone\nname: {}\n---\n", "x".repeat(65)),
            ),
            hit(
                "kb",
                "ok/SKILL.md",
                &format!(
                    "---\nname: a.b_c/d-1\ndescription: {}\n---\n",
                    "y".repeat(400)
                ),
            ),
        ];
        let p = prompts(&notes);
        let skill = "Skill — fetch with prompts/get before working on this topic: ";
        assert_eq!(p[0].name, "my-skill");
        assert_eq!(p[0].description, format!("{skill}line two[0m end"));
        // Invalid `name`, title falls back to the stem.
        assert_eq!(p[1].name, "tone/t");
        assert_eq!(p[2].name, "a.b_c/d-1");
        // A 400-char word after the prefix: cut at the word boundary before it.
        assert_eq!(p[2].description, format!("{}…", skill.trim_end()));
        assert_eq!(one_line(&"y".repeat(400)), format!("{}…", "y".repeat(299)));
    }

    #[test]
    fn long_descriptions_cut_at_a_word() {
        let long = "word ".repeat(100);
        let notes = [hit(
            "kb",
            "s/SKILL.md",
            &format!("---\ndescription: {long}\n---\n"),
        )];
        let d = &prompts(&notes)[0].description;
        assert!(d.chars().count() <= 300 && d.ends_with(" word…"), "{d}");
        assert_eq!(one_line("short \n text"), "short text");
        assert_eq!(one_line(&"a ".repeat(150)), "a ".repeat(150).trim_end());
        // 299 chars then a space: the cut keeps the whole last word.
        let exact = format!("{} tail", "b".repeat(299));
        assert_eq!(one_line(&exact), format!("{}…", "b".repeat(299)));
    }

    #[test]
    fn frontmatter_variants_and_title_fallback() {
        let (n, w) = parse("kb/plain.md", "intro\n# Heading One\nbody\n");
        assert_eq!(
            (n.title.as_str(), n.kind.as_str(), w),
            ("Heading One", "note", None)
        );
        let (n, _) = parse("kb/plain.md", "no heading\n");
        assert_eq!(n.title, "plain");
        let (n, w) = parse("a.md", "---\ntitle: Only Title\n---\n# Other\n");
        assert_eq!((n.title.as_str(), w), ("Only Title", None));
        assert!(n.tags.is_empty() && n.meta.len() == 1);
        let (n, _) = parse(
            "a.md",
            "---\ntitle: T\ntype: gotcha\ntags: [db, perf]\nsources: [app]\n---\nx\n",
        );
        assert_eq!(
            (n.kind.as_str(), n.tags.clone()),
            ("gotcha", vec!["db".into(), "perf".into()])
        );
        assert_eq!(n.meta["sources"], serde_json::json!(["app"]));
        // Broken YAML: plain markdown plus a warning, never an error.
        let (n, w) = parse("b.md", "---\ntitle: [unclosed\n---\n# Real\n");
        assert_eq!(n.title, "Real");
        assert!(n.meta.is_empty() && w.unwrap().contains("frontmatter ignored"));
        // No closing fence: not frontmatter.
        let (n, _) = parse("c.md", "---\ntitle: x\n# H\n");
        assert_eq!(n.title, "H");
        let (n, w) = parse("d.md", "---\ntype: essay\n---\n");
        assert_eq!(n.kind, "note");
        assert!(w.unwrap().contains("essay"));
    }

    #[test]
    fn links_both_styles_resolved_per_source() {
        let (n, _) = parse(
            "docs/guide/a.md",
            "---\nlinks: [Extra, ../x.md]\n---\nSee [[Deploy Steps|deploy]] and [[folder/Other#h]].\n\
             [b](b.md) [up](../c.md#top) [root](/d.md) [web](https://e.com/f.md) [out](../../../g.md)\n\
             ```\n[[InCode]] [z](z.md)\n```\n",
        );
        assert_eq!(
            n.links,
            [
                "[[deploy steps]]",
                "[[extra]]",
                "[[other]]",
                "d.md",
                "docs/c.md",
                "docs/guide/b.md",
                "docs/x.md"
            ]
        );
        assert_eq!(
            link_keys("docs/Deploy.md", "Deploy Steps"),
            ["docs/Deploy.md", "[[deploy steps]]", "[[deploy]]"]
        );
    }

    #[test]
    fn skills_and_tones_become_prompts() {
        let notes = [
            hit("kb", "a/SKILL.md", "---\ndescription: Does A\n---\nbody"),
            hit("kb", "b/SKILL.md", "---\nname: bee\n---\n"),
            hit("kb", "plain.md", "# Not a prompt\n"),
            hit(
                "kb",
                "tones/press.md",
                "---\ntype: tone\ntitle: Press\napplies_to: [press-release, social]\ndefault: true\n---\n",
            ),
            hit(
                "kb",
                "tones/social.md",
                "---\ntype: tone\ndefault: true\n---\n# Social\n",
            ),
            hit("other", "x/SKILL.md", "---\nname: a\n---\n"),
            hit(
                "kb",
                "tones/cv.md",
                "---\ntype: tone\ntitle: Company Voice!\n---\n",
            ),
            hit(
                "kb",
                "tones/x.md",
                "---\ntype: tone\nname: brand\ntitle: Ignored\n---\n",
            ),
        ];
        let p = prompts(&notes);
        let names: Vec<&str> = p.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "kb/a",
                "bee",
                "tone/press",
                "tone/social",
                "other/a",
                "tone/company-voice",
                "tone/brand"
            ]
        );
        assert_eq!(
            p[0].description,
            "Skill — fetch with prompts/get before working on this topic: Does A"
        );
        assert!(
            p[1].description.ends_with("topic: bee"),
            "{}",
            p[1].description
        );
        assert_eq!(p[2].applies_to, ["press-release", "social"]);
        assert_eq!(p[2].description, "Tone guide: Press");
        // Second default tone in a source is not honoured.
        assert!(p[2].default && !p[3].default);
    }
}
