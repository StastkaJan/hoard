//! The walker lists only clean files: ignore rules, default ignores, binaries, big files and secrets are skipped.

use std::fs;

#[test]
fn walk_lists_only_clean_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |p: &str, data: &[u8]| {
        let p = root.join(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    };
    write(".gitignore", b"ignored.txt\n");
    write("ignored.txt", b"x");
    write(".ignore", b"also-ignored.md\n");
    write("also-ignored.md", b"x");
    write("src/main.rs", b"fn main() {}\n");
    write("docs/readme.md", b"# hi\npassword is mentioned here\n");
    write("node_modules/x.js", b"x");
    write("target/debug/out.rs", b"x");
    write("logo.png", b"\x89PNG\r\n\x1a\n\0\0\0");
    write(".env", b"A=1");
    write("prod.env.local", b"A=1");
    write("id_rsa", b"x");
    // Split so this test file does not itself look like it holds a key.
    write(
        "aws.cfg",
        concat!("[default]\nkey = AKIA", "IOSFODNN7EXAMPLE\n").as_bytes(),
    );
    write("big.txt", &vec![b'a'; 1024 * 1024 + 1]);

    assert_eq!(
        hoard_local::sources::walk(root),
        [".gitignore", ".ignore", "docs/readme.md", "src/main.rs"]
    );
}
