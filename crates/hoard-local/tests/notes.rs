//! Notes, backlinks, skills and tone guides over a real `hoard mcp` stdio session (plan 3.1, 3.6).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

/// Runs `hoard <args>`; returns stderr.
fn hoard(home: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .env("HOARD_EMBED", "none")
        .args(args)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "{err}");
    err
}

fn session(home: &Path, msgs: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .env("HOARD_EMBED", "none")
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for m in msgs {
        writeln!(stdin, "{m}").unwrap();
    }
    drop(stdin);
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn req(id: u32, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn tool_text(reply: &Value) -> (&str, bool) {
    let r = &reply["result"];
    (
        r["content"][0]["text"].as_str().unwrap(),
        r["isError"].as_bool().unwrap(),
    )
}

#[test]
fn notes_backlinks_skills_and_tones_over_stdio() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let kb = dir.path().join("kb");
    let w = |rel: &str, text: &str| {
        let p = kb.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    w(
        "deploy.md",
        "---\ntitle: Deploy Steps\ntags: [ops, release]\n---\nRun the script.\n",
    );
    w("plain.md", "# Plain Note\nSee [[Deploy Steps]].\n");
    w("sub/rel.md", "Details in [deploy](../deploy.md#run).\n");
    w("broken.md", "---\ntitle: [unclosed\n---\n# Broken\n");
    w(
        "skills/review/SKILL.md",
        "---\ndescription: Review a diff\n---\nCheck the tests first.\n",
    );
    w(
        "tones/company.md",
        include_str!("../../../docs/templates/tone.md"),
    );
    w(
        "tones/other.md",
        "---\ntype: tone\ndefault: true\n---\n# Other\n",
    );
    hoard(
        home.path(),
        &["add", kb.to_str().unwrap(), "--kind", "knowledge"],
    );
    let err = hoard(home.path(), &["index"]);
    assert!(
        err.contains("note: broken.md: frontmatter ignored"),
        "{err}"
    );
    assert!(
        err.contains("warn: kb: several default tones (tones/company.md, tones/other.md); using tones/company.md"),
        "{err}"
    );

    let init = req(
        1,
        "initialize",
        json!({ "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "test", "version": "0" } }),
    );
    let call = |id, name: &str, args: Value| {
        req(id, "tools/call", json!({ "name": name, "arguments": args }))
    };
    let r = session(
        home.path(),
        &[
            init,
            req(2, "prompts/list", json!({})),
            req(3, "prompts/get", json!({ "name": "tone/company-voice" })),
            req(4, "prompts/get", json!({ "name": "review" })),
            call(5, "note", json!({ "title": "deploy steps" })),
            call(6, "note", json!({ "source": "kb", "path": "broken.md" })),
            call(7, "sources", json!({})),
            call(
                8,
                "note",
                json!({ "source": "kb", "path": "../outside.md" }),
            ),
        ],
    );
    assert!(r[0]["result"]["capabilities"]["prompts"].is_object());
    assert_eq!(
        r[1]["result"]["prompts"],
        json!([
            { "name": "review", "description": "Skill — fetch with prompts/get before working on this topic: Review a diff", "arguments": [] },
            { "name": "tone/company-voice", "description": "Tone guide: Company voice", "arguments": [] },
            { "name": "tone/other", "description": "Tone guide: Other", "arguments": [] }
        ])
    );
    let body = r[2]["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(
        body.starts_with("# Company voice\n\n## Voice") && !body.contains("applies_to"),
        "{body}"
    );
    assert_eq!(
        r[3]["result"]["messages"][0]["content"]["text"],
        "Check the tests first."
    );

    let (t, err) = tool_text(&r[4]);
    assert!(!err, "{t}");
    assert!(
        t.starts_with("[kb] deploy.md\ntitle: Deploy Steps\ntype: note\ntags: ops, release\nbacklinks: plain.md, sub/rel.md\n\nRun the script."),
        "{t}"
    );
    let (t, err) = tool_text(&r[5]);
    assert!(
        !err && t.starts_with("[kb] broken.md\ntitle: Broken\ntype: note\n"),
        "{t}"
    );

    let (t, _) = tool_text(&r[6]);
    assert!(
        t.ends_with("\ntone/company-voice [kb] applies to: press-release, social, email, pr-description (default)\ntone/other [kb] applies to: "),
        "{t}"
    );
    let (t, err) = tool_text(&r[7]);
    assert!(err && t == "note: no indexed note at ../outside.md", "{t}");
}
