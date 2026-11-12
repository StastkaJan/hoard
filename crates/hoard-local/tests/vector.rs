//! Step 2.1/2.2: vectors in the index (fake embedder), model change, cascade, failure, expand.

use std::fs;
use std::path::Path;

use hoard_core::model::{Source, SourceKind};
use hoard_core::ports::Embedder;
use hoard_local::compose::{IndexReport, Mode, SearchOpts, Services};
use hoard_local::config;

/// Deterministic bag-of-words vectors: each lowercase word adds 1 to bucket `hash % dim`.
struct Fake {
    id: String,
    dim: usize,
    fail: bool,
}

impl Fake {
    fn boxed(id: &str, dim: usize, fail: bool) -> Box<Self> {
        Box::new(Self {
            id: id.into(),
            dim,
            fail,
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
