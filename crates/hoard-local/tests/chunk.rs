//! Golden-file tests for the chunkers. Regenerate snapshots with `HOARD_BLESS=1`.

use hoard_local::ingest::{chunk_text, is_test_path, lang_of};
use std::path::Path;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/chunk");

fn fixtures() -> Vec<(String, String)> {
    let mut out: Vec<_> = std::fs::read_dir(FIXTURES)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_none_or(|e| e != "snap"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .collect();
    out.sort();
    out
}

#[test]
fn golden_snapshots() {
    let mut failed = Vec::new();
    for (name, text) in fixtures() {
        let got: String = chunk_text(lang_of(&name), &text)
            .iter()
            .map(|c| {
                format!(
                    "{} {} {} {}-{} | {}\n",
                    c.ord,
                    c.kind,
                    c.symbol.as_deref().unwrap_or("-"),
                    c.start_line,
                    c.end_line,
                    c.content.lines().next().unwrap_or("")
                )
            })
            .collect();
        let snap = Path::new(FIXTURES).join(format!("{name}.snap"));
        if std::env::var_os("HOARD_BLESS").is_some() {
            std::fs::write(&snap, &got).unwrap();
        } else if std::fs::read_to_string(&snap)
            .unwrap_or_default()
            .replace("\r\n", "\n")
            != got
        {
            failed.push(format!("--- {name}\n{got}"));
        }
    }
    assert!(
        failed.is_empty(),
        "snapshot mismatch:\n{}",
        failed.join("\n")
    );
}

#[test]
fn chunks_cover_every_non_blank_line_exactly_once() {
    for (name, text) in fixtures() {
        let lines: Vec<&str> = text.lines().collect();
        let mut seen = vec![0u32; lines.len()];
        for (i, c) in chunk_text(lang_of(&name), &text).iter().enumerate() {
            assert_eq!(c.ord as usize, i, "{name}: ord");
            let (s, e) = (c.start_line as usize, c.end_line as usize);
            assert!(
                1 <= s && s <= e && e <= lines.len(),
                "{name}: range {s}-{e}"
            );
            let mut body: Vec<&str> = c.content.lines().collect();
            // A continuation part carries one extra, prepended signature line.
            if body.len() == e - s + 2 {
                body.remove(0);
            }
            assert_eq!(body, lines[s - 1..e], "{name}: content of {s}-{e}");
            for n in &mut seen[s - 1..e] {
                *n += 1;
            }
        }
        for (row, line) in lines.iter().enumerate() {
            let want = u32::from(!line.trim().is_empty());
            assert!(
                seen[row] == want || (want == 0 && seen[row] == 1),
                "{name}: line {} covered {} times",
                row + 1,
                seen[row]
            );
        }
    }
}

#[test]
fn continuation_parts_start_with_the_signature() {
    let text = std::fs::read_to_string(Path::new(FIXTURES).join("lexer.rs")).unwrap();
    let parts: Vec<_> = chunk_text(lang_of("lexer.rs"), &text)
        .into_iter()
        .filter(|c| c.symbol.as_deref() == Some("keyword"))
        .collect();
    assert_eq!(parts.len(), 2);
    let sig = "pub fn keyword(word: &str) -> Option<&'static str> {";
    assert_eq!(parts[1].content.lines().next(), Some(sig));
    assert_eq!(parts[1].start_line, parts[0].end_line + 1);
}

#[test]
fn empty_and_blank_files_have_no_chunks() {
    for path in ["a.rs", "a.md", "a.txt", "a.py"] {
        assert!(chunk_text(lang_of(path), "").is_empty());
        assert!(chunk_text(lang_of(path), "\n  \n\n").is_empty());
    }
}

#[test]
fn lang_by_extension() {
    let cases = [
        ("src/main.rs", Some("rust")),
        ("a/b.ts", Some("typescript")),
        ("App.tsx", Some("tsx")),
        ("x.js", Some("javascript")),
        ("x.mjs", Some("javascript")),
        ("x.cjs", Some("javascript")),
        ("x.jsx", Some("javascript")),
        ("tool.py", Some("python")),
        ("README.md", Some("markdown")),
        ("Cargo.toml", None),
        ("Makefile", None),
    ];
    for (path, want) in cases {
        assert_eq!(lang_of(path), want, "{path}");
    }
}

#[test]
fn test_paths() {
    for p in [
        "tests/chunk.rs",
        "crates/x/tests/a.rs",
        "test/a.js",
        "src/__tests__/a.ts",
        "pkg/foo_test.go",
        "a.test.ts",
        "a.spec.js",
        "pkg/test_inventory.py",
        "src\\tests\\win.rs",
    ] {
        assert!(is_test_path(p), "{p}");
    }
    for p in [
        "src/main.rs",
        "src/testing.rs",
        "src/contest/a.rs",
        "test_data.rs",
        "latest.ts",
        "tests.md",
    ] {
        assert!(!is_test_path(p), "{p}");
    }
}
