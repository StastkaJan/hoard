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
        let base = match (named, n.kind.as_str()) {
            (Some(s), _) if !s.is_empty() => s,
            (_, "skill") if h.path == "SKILL.md" || h.path.ends_with("/SKILL.md") => {
                h.path.rsplit('/').nth(1).unwrap_or(h.source.as_str())
            }
            _ => stem(&h.path),
        };
        let (name, description) = match n.kind.as_str() {
            "skill" => (base.to_string(), String::new()),
            "tone" => (format!("tone/{base}"), format!("Tone guide: {}", n.title)),
            _ => continue,
        };
        let default = n.kind == "tone"
            && n.meta.get("default") == Some(&Value::Bool(true))
            && !out.iter().any(|p| p.source == h.source && p.default);
        out.push(Prompt {
            name,
            description: n
                .meta
                .get("description")
                .and_then(Value::as_str)
                .map_or(description, |d| d.trim().to_string()),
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
        ];
        let p = prompts(&notes);
        let names: Vec<&str> = p.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["kb/a", "bee", "tone/press", "tone/social", "other/a"]
        );
        assert_eq!(p[0].description, "Does A");
        assert_eq!(p[2].applies_to, ["press-release", "social"]);
        assert_eq!(p[2].description, "Tone guide: Press");
        // Second default tone in a source is not honoured.
        assert!(p[2].default && !p[3].default);
    }
}
