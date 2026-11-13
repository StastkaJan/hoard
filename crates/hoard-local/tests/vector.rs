//! Step 2.1/2.2: vectors in the index (fake embedder), model change, cascade, failure, expand.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use hoard_core::model::{Source, SourceKind};
use hoard_core::ports::Embedder;
use hoard_local::compose::{IndexReport, Mode, SearchOpts, Services};
use hoard_local::config;

/// Deterministic bag-of-words vectors: each lowercase word adds 1 to bucket `hash % dim`.
struct Fake {
    id: String,
    dim: usize,
    fail: bool,
    /// Runs inside every `embed_documents` call (to change the DB mid-embed).
    on_docs: Option<Box<dyn Fn() + Send + Sync>>,
}

impl Fake {
    fn boxed(id: &str, dim: usize, fail: bool) -> Box<Self> {
        Box::new(Self {
            id: id.into(),
            dim,
            fail,
            on_docs: None,
        })
    }
    fn vec(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0.0; self.dim];
        for w in text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            let h = w
                .to_lowercase()
                .bytes()
                .fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
            v[(h % self.dim as u64) as usize] += 1.0;
        }
        v
    }
}

impl Embedder for Fake {
    fn id(&self) -> &str {
        &self.id
    }
    fn dim(&self) -> usize {
        self.dim
    }
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        if self.fail {
            return Err("fake: down".into());
        }
        if let Some(f) = &self.on_docs {
            f();
        }
        Ok(texts.iter().map(|t| self.vec(t)).collect())
    }
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, String> {
        if self.fail {
            return Err("fake: down".into());
        }
        Ok(self.vec(text))
    }
}

fn open(root: &Path, db: &Path) -> Services {
    let source = Source {
        name: "s".into(),
        root: root.to_str().unwrap().into(),
        kind: SourceKind::Code,
        writable: false,
        auto_approve: false,
        push: false,
    };
    Services::open(vec![source], db).unwrap()
}

fn index(svc: &mut Services) -> IndexReport {
    svc.index(Some("s")).unwrap().remove(0).unwrap()
}

fn paths(svc: &Services, q: &str, mode: Mode) -> Vec<String> {
    let opts = SearchOpts {
        mode,
        ..SearchOpts::default()
    };
    svc.search(q, &opts, 10)
        .unwrap()
        .into_iter()
        .map(|f| f.path)
        .collect()
}

/// Vector rows in the DB, read from sqlite-vec's plain shadow table.
fn vectors(db: &Path) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row("SELECT count(*) FROM chunk_vec_rowids", [], |r| r.get(0))
        .unwrap()
}

fn chunks(svc: &Services) -> i64 {
    svc.counts("s").unwrap().unwrap().1
}

fn write_fixture(dir: &Path) {
    fs::write(dir.join("zoo.txt"), "the zebra grazes near the river\n").unwrap();
    fs::write(dir.join("net.txt"), "socket buffers and packet loss\n").unwrap();
}

#[test]
fn vectors_are_stored_searched_and_only_new_chunks_embedded() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_fixture(src.path());
    let db = home.path().join("hoard.db");
    let mut svc = open(src.path(), &db).with_embedder(Fake::boxed("fake/a", 64, false));
    let r = index(&mut svc);
    assert_eq!((r.changed, r.embedded), (2, 2));
    assert_eq!(vectors(&db), chunks(&svc));
    assert_eq!(paths(&svc, "zebra", Mode::Vector)[0], "zoo.txt");
    assert_eq!(paths(&svc, "packet", Mode::Hybrid)[0], "net.txt");
    // Nothing changed: nothing re-embedded.
    assert_eq!(index(&mut svc).embedded, 0);
    fs::write(src.path().join("new.txt"), "a lonely giraffe\n").unwrap();
    let r = index(&mut svc);
    assert_eq!((r.changed, r.embedded), (1, 1));
}

#[test]
fn model_change_rebuilds_vectors_only() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_fixture(src.path());
    let db = home.path().join("hoard.db");
    index(&mut open(src.path(), &db).with_embedder(Fake::boxed("fake/a", 64, false)));
    let mut svc = open(src.path(), &db).with_embedder(Fake::boxed("fake/b", 32, false));
    let r = index(&mut svc);
    // Files and chunks untouched; every chunk re-embedded at the new dimension.
    assert_eq!((r.changed, r.embedded), (0, 2));
    assert_eq!(vectors(&db), chunks(&svc));
    assert_eq!(paths(&svc, "zebra", Mode::Bm25), ["zoo.txt"]);
    assert_eq!(paths(&svc, "zebra", Mode::Vector)[0], "zoo.txt");
    // Vectors of another model are never queried.
    let other = open(src.path(), &db).with_embedder(Fake::boxed("fake/c", 32, false));
    assert!(paths(&other, "zebra", Mode::Vector).is_empty());
}

#[test]
fn deleted_and_replaced_chunks_drop_their_vectors() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_fixture(src.path());
    let db = home.path().join("hoard.db");
    let mut svc = open(src.path(), &db).with_embedder(Fake::boxed("fake/a", 64, false));
    index(&mut svc);
    fs::write(src.path().join("zoo.txt"), "now about lions\n").unwrap();
    assert_eq!(index(&mut svc).embedded, 1);
    assert_eq!(vectors(&db), chunks(&svc));
    fs::remove_file(src.path().join("net.txt")).unwrap();
    assert_eq!(index(&mut svc).deleted, 1);
    assert_eq!(vectors(&db), chunks(&svc));
    svc.forget("s").unwrap();
    assert_eq!(vectors(&db), 0);
}

#[test]
fn embedder_failure_keeps_keyword_search_and_retries_later() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_fixture(src.path());
    let db = home.path().join("hoard.db");
    let mut svc = open(src.path(), &db).with_embedder(Fake::boxed("fake/a", 64, true));
    let r = index(&mut svc);
    assert_eq!((r.changed, r.embedded), (2, 0));
    assert_eq!(paths(&svc, "zebra", Mode::Hybrid), ["zoo.txt"]);
    // Back up: the chunks that failed are embedded on the next run.
    let mut svc = open(src.path(), &db).with_embedder(Fake::boxed("fake/a", 64, false));
    assert_eq!(index(&mut svc).embedded, 2);

    // A provider that cannot load (server down) is the same: keyword only.
    let cfg = config::Embed {
        provider: "ollama".into(),
        model: Some("m".into()),
        url: Some("http://127.0.0.1:1".into()),
        api_key_env: None,
        batch: None,
    };
    let mut svc = open(src.path(), &db).with_embed_config(Some(cfg));
    assert_eq!(index(&mut svc).embedded, 0);
    assert_eq!(paths(&svc, "zebra", Mode::Hybrid), ["zoo.txt"]);
}

#[test]
fn expand_adds_neighbours_and_header() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::write(
        src.path().join("lib.rs"),
        "use std::io;\n\nfn alpha() {}\n\nfn beta_zebra() {}\n\nfn gamma() {}\n\nfn delta() {}\n",
    )
    .unwrap();
    let mut svc = open(src.path(), &home.path().join("hoard.db"));
    index(&mut svc);
    let hits = |expand| {
        let opts = SearchOpts {
            expand,
            ..SearchOpts::default()
        };
        let files = svc.search("zebra", &opts, 1).unwrap();
        assert_eq!(files.len(), 1);
        files[0]
            .hits
            .iter()
            .map(|h| h.symbol.clone().unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert_eq!(hits(false), ["beta_zebra"]);
    let got = hits(true);
    for want in ["alpha", "beta_zebra", "gamma"] {
        assert!(got.iter().any(|s| s == want), "{got:?}");
    }
    assert!(!got.iter().any(|s| s == "delta"), "{got:?}");
}

#[test]
fn expand_does_not_trim_the_top_hit() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let body = "    let filler = 1; // padding so the chunk is big enough here\n".repeat(75);
    fs::write(
        src.path().join("lib.rs"),
        format!(
            "use std::io;\n\nfn alpha() {{}}\n\nfn beta_zebra() {{\n{body}}}\n\nfn gamma() {{}}\n"
        ),
    )
    .unwrap();
    let mut svc = open(src.path(), &home.path().join("hoard.db"));
    index(&mut svc);
    let top = |expand| {
        let opts = SearchOpts {
            expand,
            ..SearchOpts::default()
        };
        let files = svc.search("zebra", &opts, 1).unwrap();
        let hit = files[0].hits.iter().find(|h| h.score > 0.0).unwrap();
        (hit.snippet.len(), files[0].hits.len())
    };
    let (plain, _) = top(false);
    let (expanded, n) = top(true);
    assert!(plain > 4000, "{plain}");
    assert!(expanded >= plain, "{expanded} < {plain}");
    assert!(n > 1, "context still added when there is budget");
}

#[test]
fn chunks_deleted_during_embed_get_no_vectors_and_ids_can_be_reused() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_fixture(src.path());
    let db = home.path().join("hoard.db");
    let mut fake = Fake::boxed("fake/a", 64, false);
    let other = db.clone();
    // Another process runs `hoard remove s` while the batch is being embedded.
    fake.on_docs = Some(Box::new(move || {
        rusqlite::Connection::open(&other)
            .unwrap()
            .execute_batch("PRAGMA foreign_keys = ON; DELETE FROM source WHERE name = 's';")
            .unwrap();
    }));
    let mut svc = open(src.path(), &db).with_embedder(fake);
    assert_eq!(index(&mut svc).embedded, 0);
    assert_eq!(vectors(&db), 0, "no orphan vectors");
    // Re-added: its new chunks reuse the freed ids and still embed.
    let mut svc = open(src.path(), &db).with_embedder(Fake::boxed("fake/a", 64, false));
    let r = index(&mut svc);
    assert_eq!((r.changed, r.embedded), (2, 2));
    assert_eq!(vectors(&db), chunks(&svc));
}

#[test]
fn hanging_embed_server_falls_back_to_keyword_within_the_query_timeout() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_fixture(src.path());
    let db = home.path().join("hoard.db");
    index(&mut open(src.path(), &db).with_embedder(Fake::boxed("fake/a", 64, false)));
    // Accepts connections (into the backlog) and never answers.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let cfg = config::Embed {
        provider: "ollama".into(),
        model: Some("m".into()),
        url: Some(format!("http://{}", server.local_addr().unwrap())),
        api_key_env: None,
        batch: None,
    };
    let svc = open(src.path(), &db).with_embed_config(Some(cfg));
    let t = Instant::now();
    assert_eq!(paths(&svc, "zebra", Mode::Hybrid), ["zoo.txt"]);
    // 10 s timeout + up to ~2 s waiting on the shared slot while a parallel test's load is
    // refused (Windows retries a refused connect for ~2 s).
    assert!(t.elapsed() < Duration::from_secs(14), "{:?}", t.elapsed());
    // The failure is remembered: the next search does not wait again.
    let t = Instant::now();
    assert_eq!(paths(&svc, "zebra", Mode::Hybrid), ["zoo.txt"]);
    // Under the 10 s timeout; slack for parallel tests loading through the same shared slot.
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    drop(server);
}
