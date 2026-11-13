//! `read` path guard: only indexed, real files inside a source root, never secrets.

use std::path::{Component, Path, PathBuf};

use hoard_core::model::SourceKind;
use hoard_core::secrets::{is_secret_path, redact};

use crate::ingest::lang_in;
use crate::ingest::read::{self, is_document};
use crate::sources::max_bytes;

/// Text of `root/rel` in a source of `kind`, or its 1-based inclusive `start..=end` lines;
/// for documents (PDF, DOCX, knowledge HTML) the extracted text, never the bytes.
/// Refuses absolute paths, anything that resolves (via `..` or symlinks) outside the
/// canonical root, files `indexed` does not know (gitignored, `.git/`, never indexed),
/// secret paths, binaries and files over the size cap. Secret-like lines read as
/// `[redacted]`, as indexed. `indexed` gets the canonical root-relative path in stored form
/// (`/`-separated).
pub fn read(
    root: &str,
    kind: SourceKind,
    rel: &str,
    start: Option<u32>,
    end: Option<u32>,
    indexed: impl Fn(&str) -> Result<bool, String>,
) -> Result<String, String> {
    let refuse = |why: &str| Err(format!("refused {rel:?}: {why}"));
    let (target, inside) = resolve(root, rel, indexed)?;
    if is_secret_path(rel) || is_secret_path(&inside) {
        return refuse("secret file");
    }
    let meta = std::fs::metadata(&target).map_err(|e| format!("{rel}: {e}"))?;
    if !meta.is_file() {
        return refuse("not a file");
    }
    let lang = lang_in(&inside, kind);
    let max = max_bytes(lang);
    if meta.len() > max {
        return refuse(&format!("larger than {} MB", max >> 20));
    }
    let bytes = std::fs::read(&target).map_err(|e| format!("{rel}: {e}"))?;
    if !is_document(lang) && bytes[..bytes.len().min(8192)].contains(&0) {
        return refuse("binary file");
    }
    // Same extraction and redaction as the indexer, so line numbers match search hits.
    let (text, _) = redact(&read::text(lang, &bytes).or_else(refuse)?);
    line_range(text, rel, start, end)
}

/// `text`, or its 1-based inclusive `start..=end` lines.
pub fn line_range(
    text: String,
    rel: &str,
    start: Option<u32>,
    end: Option<u32>,
) -> Result<String, String> {
    if start.is_none() && end.is_none() {
        return Ok(text);
    }
    let lines: Vec<&str> = text.lines().collect();
    let (s, e) = (start.unwrap_or(1), end.unwrap_or(lines.len() as u32));
    if s == 0 || s > e || s as usize > lines.len() {
        return Err(format!(
            "{rel}: bad range {s}-{e} (file has {} lines)",
            lines.len()
        ));
    }
    let e = (e as usize).min(lines.len());
    Ok(lines[s as usize - 1..e].join("\n") + "\n")
}

/// Canonical `root/rel` and its stored form (root-relative, `/`-separated), if it is a file
/// `indexed` knows inside the canonical root: refuses absolute paths and anything that
/// resolves (via `..` or symlinks) outside the root, with one message for missing and
/// outside so callers cannot probe beyond the root.
pub fn resolve(
    root: &str,
    rel: &str,
    indexed: impl Fn(&str) -> Result<bool, String>,
) -> Result<(PathBuf, String), String> {
    let refuse = |why: &str| Err(format!("refused {rel:?}: {why}"));
    let p = Path::new(rel);
    if rel.is_empty()
        || p.components()
            .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    {
        return refuse("want a path relative to the source root");
    }
    let root = dunce::canonicalize(root).map_err(|e| format!("source root {root}: {e}"))?;
    // One message for missing and outside, so `read` cannot probe for files beyond the root.
    const NO_FILE: &str = "no such file inside the source root";
    let Ok(target) = dunce::canonicalize(root.join(p)) else {
        return refuse(NO_FILE);
    };
    // Path::strip_prefix is component-wise: `/a/b` does not contain `/a/bc`.
    let Ok(inside) = target.strip_prefix(&root) else {
        return refuse(NO_FILE);
    };
    let inside = inside.to_string_lossy().replace('\\', "/");
    // The walker decides what may be served; the disk checks above still run because the
    // file may have changed (e.g. become a symlink) since it was indexed.
    if !indexed(&inside)? {
        return refuse(NO_FILE);
    }
    Ok((target, inside))
}

/// Where a proposal may write `root/rel` (`rel` already passed `notes::proposal_path`):
/// the file itself if it exists, else its deepest existing ancestor, must resolve inside
/// the canonical root, so neither `..` nor a symlink (dangling ones included) escapes it.
pub fn write_target(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let refuse = |why: &str| Err(format!("refused {rel:?}: {why}"));
    let root = dunce::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let target = root.join(rel);
    let mut probe = target.as_path();
    loop {
        if std::fs::symlink_metadata(probe).is_ok() {
            let Ok(real) = dunce::canonicalize(probe) else {
                return refuse("dangling symlink");
            };
            if real.strip_prefix(&root).is_err() {
                return refuse("resolves outside the source root");
            }
            if probe == target && !real.is_file() {
                return refuse("not a file");
            }
            return Ok(target);
        }
        probe = match probe.parent() {
            Some(p) => p,
            None => return refuse("no existing ancestor"),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::MAX_BYTES;

    struct Fx {
        _dir: tempfile::TempDir,
        root: String,
        base: std::path::PathBuf,
    }

    /// `<tmp>/root` with a.txt, sub/b.txt; `<tmp>/root2/out.txt` and `<tmp>/out.txt` outside.
    fn fixture() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_path_buf();
        let root = base.join("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(base.join("root2")).unwrap();
        std::fs::write(root.join("a.txt"), "one\r\ntwo\nthree\n").unwrap();
        std::fs::write(root.join("sub/b.txt"), "bee\n").unwrap();
        std::fs::write(base.join("root2/out.txt"), "sibling\n").unwrap();
        std::fs::write(base.join("out.txt"), "outside\n").unwrap();
        Fx {
            root: root.to_str().unwrap().into(),
            base,
            _dir: dir,
        }
    }

    /// Every file counts as indexed, so these tests exercise the disk checks alone.
    fn rd(root: &str, rel: &str, s: Option<u32>, e: Option<u32>) -> Result<String, String> {
        read(root, SourceKind::Code, rel, s, e, |_| Ok(true))
    }

    #[test]
    fn only_indexed_files_are_served() {
        let f = fixture();
        let only_a = |p: &str| Ok(p == "a.txt");
        assert!(read(&f.root, SourceKind::Code, "./a.txt", None, None, only_a).is_ok());
        let e = read(&f.root, SourceKind::Code, "sub/b.txt", None, None, only_a).unwrap_err();
        assert!(e.contains("no such file inside the source root"), "{e}");
        // The lookup gets the stored form, whatever spelling was asked for.
        let seen = std::cell::RefCell::new(String::new());
        let _ = read(
            &f.root,
            SourceKind::Code,
            "sub/./../sub//b.txt",
            None,
            None,
            |p| {
                *seen.borrow_mut() = p.into();
                Ok(true)
            },
        );
        assert_eq!(*seen.borrow(), "sub/b.txt");
    }

    fn refused(r: Result<String, String>, why: &str) {
        let e = r.unwrap_err();
        assert!(e.contains(why), "{e}");
    }

    #[test]
    fn reads_inside_root() {
        let f = fixture();
        assert_eq!(
            rd(&f.root, "a.txt", None, None).unwrap(),
            "one\ntwo\nthree\n"
        );
        assert_eq!(
            rd(&f.root, "sub/../sub/b.txt", None, None).unwrap(),
            "bee\n"
        );
    }

    #[test]
    fn dotdot_escape_is_refused() {
        let f = fixture();
        refused(
            rd(&f.root, "../out.txt", None, None),
            "no such file inside the source root",
        );
        refused(
            rd(&f.root, "sub/../../out.txt", None, None),
            "inside the source root",
        );
    }

    #[test]
    fn sibling_prefix_dir_is_refused() {
        let f = fixture();
        refused(
            rd(&f.root, "../root2/out.txt", None, None),
            "inside the source root",
        );
    }

    #[test]
    fn absolute_paths_are_refused() {
        let f = fixture();
        let abs = f.base.join("root/a.txt");
        refused(rd(&f.root, abs.to_str().unwrap(), None, None), "relative");
        refused(rd(&f.root, "/etc/passwd", None, None), "relative");
        refused(rd(&f.root, "", None, None), "relative");
    }

    #[test]
    fn symlink_escape_is_refused() {
        let f = fixture();
        let link = Path::new(&f.root).join("link.txt");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(f.base.join("out.txt"), &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(f.base.join("out.txt"), &link);
        if let Err(e) = made {
            eprintln!("skip symlink_escape_is_refused: cannot create symlinks here ({e})");
            return;
        }
        refused(
            rd(&f.root, "link.txt", None, None),
            "inside the source root",
        );
    }

    #[test]
    fn write_target_allows_new_files_inside_only() {
        let f = fixture();
        let root = Path::new(&f.root);
        let canon = dunce::canonicalize(root).unwrap();
        assert_eq!(
            write_target(root, "new/deep/n.md").unwrap(),
            canon.join("new/deep/n.md")
        );
        assert!(write_target(root, "a.txt").is_ok());
        let e = write_target(root, "sub").unwrap_err();
        assert!(e.contains("not a file"), "{e}");
        // Directory symlink to outside, and a dangling one.
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&f.base, root.join("out"))
            .and_then(|()| std::os::unix::fs::symlink(f.base.join("gone"), root.join("dang")));
        // Junctions need no privilege, so this runs on any Windows.
        #[cfg(windows)]
        let made = [("out", f.base.clone()), ("dang", f.base.join("gone"))]
            .iter()
            .try_for_each(|(name, to)| {
                let o = std::process::Command::new("cmd")
                    .args(["/c", "mklink", "/J"])
                    .arg(root.join(name))
                    .arg(to)
                    .output()?;
                match o.status.success() {
                    true => Ok(()),
                    false => Err(std::io::Error::other(
                        String::from_utf8_lossy(&o.stderr).into_owned(),
                    )),
                }
            });
        if let Err(e) = made {
            eprintln!("skip symlink part: cannot create symlinks here ({e})");
            return;
        }
        let e = write_target(root, "out/new/n.md").unwrap_err();
        assert!(e.contains("outside the source root"), "{e}");
        let e = write_target(root, "dang/n.md").unwrap_err();
        assert!(e.contains("dangling"), "{e}");
    }

    #[test]
    fn secrets_are_refused() {
        let f = fixture();
        std::fs::write(Path::new(&f.root).join(".env"), "A=1\n").unwrap();
        refused(rd(&f.root, ".env", None, None), "secret file");
        std::fs::write(
            Path::new(&f.root).join("conf.txt"),
            concat!("x\naws_access_key_id = AKIA", "IOSFODNN7EXAMPLE\ny\n"),
        )
        .unwrap();
        assert_eq!(
            rd(&f.root, "conf.txt", None, None).unwrap(),
            "x\n[redacted]\ny\n"
        );
        assert_eq!(
            rd(&f.root, "conf.txt", Some(2), Some(2)).unwrap(),
            "[redacted]\n"
        );
    }

    #[test]
    fn line_range() {
        let f = fixture();
        assert_eq!(
            rd(&f.root, "a.txt", Some(2), Some(3)).unwrap(),
            "two\nthree\n"
        );
        assert_eq!(rd(&f.root, "a.txt", Some(3), None).unwrap(), "three\n");
        assert_eq!(rd(&f.root, "a.txt", None, Some(1)).unwrap(), "one\n");
        assert_eq!(
            rd(&f.root, "a.txt", Some(2), Some(99)).unwrap(),
            "two\nthree\n"
        );
        refused(rd(&f.root, "a.txt", Some(0), None), "bad range");
        refused(rd(&f.root, "a.txt", Some(3), Some(2)), "bad range");
        refused(rd(&f.root, "a.txt", Some(9), None), "file has 3 lines");
    }

    #[test]
    fn too_big_binary_and_missing_are_refused() {
        let f = fixture();
        let root = Path::new(&f.root);
        std::fs::write(root.join("big.txt"), "x".repeat(MAX_BYTES as usize + 1)).unwrap();
        refused(rd(&f.root, "big.txt", None, None), "larger than 1 MB");
        std::fs::write(root.join("bin.dat"), b"a\0b").unwrap();
        refused(rd(&f.root, "bin.dat", None, None), "binary");
        refused(rd(&f.root, "nope.txt", None, None), "no such file inside");
        refused(rd(&f.root, "sub", None, None), "not a file");
    }
}
