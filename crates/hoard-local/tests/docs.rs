//! Step 3.5: documents (PDF, DOCX, HTML) are extracted, redacted, chunked and cited.
//! PDF and DOCX fixtures are built here; `fixtures/docs/handbook.html` is checked in.

use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;
use std::process::Command;

use hoard_core::model::{Source, SourceKind};
use hoard_core::ports::Backend;
use hoard_local::compose::{IndexReport, SearchOpts, Services};
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};

/// A PDF with one page per entry, each line its own text object; an empty page has no
/// text layer at all (like a scan).
fn pdf(pages: &[&[&str]]) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let resources = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font } });
    let mut kids = Vec::new();
    for lines in pages {
        let mut ops = vec![Operation::new("q", vec![]), Operation::new("Q", vec![])];
        for (i, line) in lines.iter().enumerate() {
            ops.extend([
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                Operation::new("Td", vec![72.into(), (720 - 16 * i as i64).into()]),
                Operation::new("Tj", vec![Object::string_literal(*line)]),
                Operation::new("ET", vec![]),
            ]);
        }
        let content = Content { operations: ops }.encode().unwrap();
        let content_id = doc.add_object(Stream::new(dictionary! {}, content));
        kids.push(
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
            })
            .into(),
        );
    }
    let count = kids.len() as i64;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => count, "Resources" => resources,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

/// A DOCX whose paragraphs are `(style id, text)`. `Nadpis1` is declared in styles.xml as
/// `heading 1` (what Czech Word writes); `Heading2` is known by its id alone.
fn docx(paras: &[(Option<&str>, &str)]) -> Vec<u8> {
    let mut body = String::new();
    for (style, text) in paras {
        body.push_str("<w:p>");
        if let Some(s) = style {
            body.push_str(&format!(r#"<w:pPr><w:pStyle w:val="{s}"/></w:pPr>"#));
        }
        body.push_str(&format!(
            r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#
        ));
    }
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {ns}><w:body>{body}</w:body></w:document>"#
    );
    let styles = format!(
        r#"<?xml version="1.0"?><w:styles {ns}><w:style w:type="paragraph" w:styleId="Nadpis1"><w:name w:val="heading 1"/></w:style></w:styles>"#
    );
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, xml) in [
        ("word/document.xml", document.as_str()),
        ("word/styles.xml", styles.as_str()),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn services(root: &Path, db: &Path) -> Services {
    services_of(root, db, SourceKind::Knowledge)
}

fn services_of(root: &Path, db: &Path, kind: SourceKind) -> Services {
    let source = Source {
        name: "s".into(),
        root: root.to_str().unwrap().into(),
        kind,
        writable: false,
        auto_approve: false,
        push: false,
    };
    Services::open(vec![source], db).unwrap()
}

fn run(svc: &mut Services) -> IndexReport {
    svc.index(Some("s")).unwrap().remove(0).unwrap()
}

fn read(svc: &Services, path: &str, s: Option<u32>, e: Option<u32>) -> Result<String, String> {
    pollster::block_on(Backend::read(svc, "s", path, s, e))
}

/// `(path, symbol, start, end)` of the best hit.
fn top(svc: &Services, q: &str) -> (String, Option<String>, u32, u32) {
    let hits = svc.search(q, &SearchOpts::default(), 5).unwrap();
    let f = hits.first().unwrap_or_else(|| panic!("no hit for {q}"));
    let h = &f.hits[0];
    let (s, e) = h.loc.rsplit_once(':').unwrap().1.split_once('-').unwrap();
    (
        f.path.clone(),
        h.symbol.clone(),
        s.parse().unwrap(),
        e.parse().unwrap(),
    )
}

fn handbook_docx() -> Vec<u8> {
    docx(&[
        (None, "Company handbook"),
        (Some("Nadpis1"), "Leave"),
        (None, "Ask your lead before booking leave."),
        (Some("Heading2"), "Sick days"),
        (None, "Report sick days to the frobnicator desk by nine."),
    ])
}

#[test]
fn documents_are_cited_by_page_or_heading_path_and_reindex_is_free() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = src.path();
    fs::write(
        root.join("report.pdf"),
        pdf(&[
            &["Quarterly overview", "Revenue grew."],
            &["Warehouses", "The zanzibar depot closed in May."],
        ]),
    )
    .unwrap();
    fs::write(root.join("handbook.docx"), handbook_docx()).unwrap();
    fs::copy(
        "tests/fixtures/docs/handbook.html",
        root.join("handbook.html"),
    )
    .unwrap();
    let mut svc = services(root, &home.path().join("hoard.db"));
    let r = run(&mut svc);
    assert_eq!((r.scanned, r.changed, r.skipped), (3, 3, 0));

    let (path, symbol, s, e) = top(&svc, "zanzibar");
    assert_eq!(
        (path.as_str(), symbol.as_deref()),
        ("report.pdf", Some("p. 2"))
    );
    // Hit lines are lines of the extracted text, so `read` serves the same span.
    assert!(
        read(&svc, "report.pdf", Some(s), Some(e))
            .unwrap()
            .contains("zanzibar depot")
    );
    let text = read(&svc, "report.pdf", None, None).unwrap();
    assert!(
        text.starts_with("Quarterly overview\n") && !text.contains("%PDF"),
        "{text}"
    );

    let (path, symbol, ..) = top(&svc, "frobnicator");
    assert_eq!(
        (path.as_str(), symbol.as_deref()),
        ("handbook.docx", Some("Leave › Sick days"))
    );
    assert_eq!(
        read(&svc, "handbook.docx", None, None).unwrap(),
        "Company handbook\n\n# Leave\n\nAsk your lead before booking leave.\n\n\
         ## Sick days\n\nReport sick days to the frobnicator desk by nine.\n\n"
    );

    let (path, symbol, ..) = top(&svc, "pangolin");
    assert_eq!(
        (path.as_str(), symbol.as_deref()),
        ("handbook.html", Some("Travel › Per diem"))
    );
    // Script bodies and comments are not visible text.
    assert!(
        svc.search("quokkascript", &SearchOpts::default(), 5)
            .unwrap()
            .is_empty()
    );

    let r = run(&mut svc);
    assert_eq!((r.scanned, r.changed, r.deleted), (3, 0, 0));
}

#[test]
fn secret_in_docx_is_redacted_in_index_and_read() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // Split so this test file does not itself look like it holds a key.
    let value = concat!("AKIA", "IOSFODNN7EXAMPLE");
    let line = format!("aws_access_key_id = {value}");
    fs::write(
        src.path().join("ops.docx"),
        docx(&[(None, "Deploy runbook for marmoset"), (None, &line)]),
    )
    .unwrap();
    let db = home.path().join("hoard.db");
    let mut svc = services(src.path(), &db);
    assert_eq!(run(&mut svc).changed, 1);

    let conn = rusqlite::Connection::open(&db).unwrap();
    let leaks: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunk WHERE instr(content, ?1) > 0",
            [value],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(leaks, 0);
    assert_eq!(top(&svc, "marmoset").0, "ops.docx");
    assert_eq!(
        read(&svc, "ops.docx", None, None).unwrap(),
        "Deploy runbook for marmoset\n\n[redacted]\n\n"
    );
}

#[test]
fn size_caps_skip_documents_and_never_truncate() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = src.path();
    // 1.5 MB of document: over the 1 MB code cap, under both document caps.
    let para = "<p>wombat ".to_string() + &"lorem ipsum ".repeat(80) + "</p>\n";
    fs::write(root.join("mid.html"), para.repeat(1500)).unwrap();
    // 2.5 MB of extracted text: over the 2 MB text cap.
    fs::write(root.join("long.html"), para.repeat(2500)).unwrap();
    // Over 50 MB: never walked.
    fs::write(root.join("huge.pdf"), vec![b' '; 50 * 1024 * 1024 + 1]).unwrap();
    // Code keeps its 1 MB cap.
    fs::write(root.join("big.txt"), "x".repeat(1024 * 1024 + 1)).unwrap();

    assert_eq!(
        hoard_local::sources::walk_under(root, "", SourceKind::Knowledge),
        ["long.html", "mid.html"]
    );
    let mut svc = services(root, &home.path().join("hoard.db"));
    let r = run(&mut svc);
    assert_eq!((r.scanned, r.changed, r.skipped), (2, 1, 1));
    assert_eq!(svc.counts("s").unwrap().unwrap().0, 1);
    assert!(read(&svc, "long.html", None, None).is_err());
    assert!(read(&svc, "huge.pdf", None, None).is_err());
}

#[test]
fn unreadable_and_textless_documents_are_skipped_and_logged() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let proj = src.path().join("docs");
    fs::create_dir(&proj).unwrap();
    fs::write(proj.join("scan.pdf"), pdf(&[&[], &[]])).unwrap();
    fs::write(proj.join("broken.docx"), b"PK\x03\x04 not really a zip").unwrap();
    fs::write(proj.join("ok.pdf"), pdf(&[&["Okapi sightings"]])).unwrap();
    let hoard = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_hoard"))
            .env("HOARD_HOME", home.path())
            .env("HOARD_EMBED", "none")
            .args(args)
            .output()
            .unwrap()
    };
    let proj = proj.to_str().unwrap();
    assert!(
        hoard(&["add", proj, "--kind", "knowledge"])
            .status
            .success()
    );
    let o = hoard(&["index"]);
    let (out, err) = (
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr),
    );
    assert!(o.status.success(), "{err}");
    assert!(err.contains("skip (no text): scan.pdf"), "{err}");
    assert!(err.contains("skip (unreadable): broken.docx"), "{err}");
    assert!(
        out.contains("scanned 3, changed 1, deleted 0, skipped 2"),
        "{out}"
    );
    let o = hoard(&["search", "okapi"]);
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("ok.pdf:1-1  p. 1"),
        "{o:?}"
    );
}

#[test]
fn html_in_a_code_source_stays_source_text() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let page = "<h1>Demo</h1>\n<script>function frobWidget() {}</script>\n";
    fs::write(src.path().join("index.html"), page).unwrap();
    let mut svc = services_of(src.path(), &home.path().join("hoard.db"), SourceKind::Code);
    assert_eq!(run(&mut svc).changed, 1);
    assert_eq!(top(&svc, "frobWidget").0, "index.html");
    assert_eq!(read(&svc, "index.html", None, None).unwrap(), page);
}
