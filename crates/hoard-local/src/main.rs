use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::{Parser, Subcommand};
use hoard_core::eval;
use hoard_core::model::{Source, SourceKind};
use hoard_core::rank::FileHits;
use hoard_local::compose::{IndexReport, Mode, SearchOpts, Services};
use hoard_local::config::{self, Config};
use hoard_local::indexer;

#[derive(Parser)]
#[command(name = "hoard", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Register a folder as a source
    Add {
        path: PathBuf,
        /// code, knowledge or both
        #[arg(long, default_value = "code")]
        kind: SourceKind,
        /// Defaults to the folder name
        #[arg(long)]
        name: Option<String>,
        /// Send this source to the configured remote
        #[arg(long)]
        push: bool,
        #[arg(long)]
        writable: bool,
        #[arg(long)]
        auto_approve: bool,
    },
    /// Unregister a source
    Remove { name: String },
    /// List sources
    Sources,
    /// Index new and changed files of one source, or all
    Index {
        name: Option<String>,
        /// Then keep re-indexing changed files until interrupted
        #[arg(long)]
        watch: bool,
    },
    /// Search the index
    Search {
        query: String,
        /// Print the grouped hits as JSON
        #[arg(long)]
        json: bool,
        /// Maximum hits
        #[arg(short, default_value_t = 10)]
        k: usize,
        /// Only this source
        #[arg(long)]
        source: Option<String>,
        /// Do not exclude test files
        #[arg(long)]
        include_tests: bool,
        /// Also show each hit's neighbouring chunks and its file header
        #[arg(long)]
        expand: bool,
    },
    /// Serve MCP over stdio (for agents: `claude mcp add hoard -- hoard mcp`)
    Mcp,
    /// Serve MCP over HTTP and the JSON API on 127.0.0.1 (token in $HOARD_HOME/token)
    Serve {
        /// 0 picks a free port
        #[arg(long, default_value_t = 7777)]
        port: u16,
        /// Serve as a remote behind a TLS proxy: `[serve]` host and tokens, plus /sync/*
        #[arg(long)]
        public: bool,
        /// Listen address with --public
        #[arg(long, default_value = "0.0.0.0:7777", requires = "public")]
        bind: String,
    },
    /// Send push = true sources to the [remote]
    Push { name: Option<String> },
    /// Fetch proposals approved on the [remote] for `hoard review` here; ack decided ones
    Pull {
        /// Merge them at once (prints each diff) instead of holding them for review
        #[arg(long)]
        apply: bool,
    },
    /// Review agent proposals (default: list the open ones)
    Review {
        #[command(subcommand)]
        action: Option<Review>,
    },
    /// Score search against the eval set (Recall@5, MRR)
    Eval {
        #[arg(long, default_value = "eval/queries.yaml")]
        file: PathBuf,
        /// Candidate lists: bm25 (keyword + symbol), vector, or hybrid (all)
        #[arg(long, default_value = "hybrid", value_parser = ["bm25", "vector", "hybrid"])]
        mode: String,
    },
}

#[derive(Subcommand)]
enum Review {
    /// Open and conflicting proposals
    List,
    /// A proposal's diff against the default branch
    Show { id: String },
    /// Merge into the default branch and index it
    Approve { id: String },
    /// Delete the proposal branch
    Reject { id: String },
}

fn main() -> ExitCode {
    let cfg_path = config::hoard_home().join("config.toml");
    let result = match Cli::parse().command {
        Command::Add {
            path,
            kind,
            name,
            push,
            writable,
            auto_approve,
        } => add(&cfg_path, &path, name, kind, push, writable, auto_approve),
        Command::Remove { name } => Config::load(&cfg_path).and_then(|mut cfg| {
            cfg.remove(&name)?;
            cfg.save(&cfg_path)?;
            Services::local()?.forget(&name)?;
            println!("removed {name}");
            Ok(())
        }),
        Command::Sources => Services::local().and_then(|svc| print_sources(&svc)),
        Command::Index { name, watch } => index(name, watch),
        Command::Search {
            query,
            json,
            k,
            source,
            include_tests,
            expand,
        } => Services::local().and_then(|svc| {
            let opts = SearchOpts {
                sources: source.into_iter().collect(),
                kind: None,
                include_tests,
                expand,
                mode: Mode::Hybrid,
            };
            print_hits(&svc.search(&query, &opts, k)?, json)
        }),
        Command::Mcp => hoard_local::git::ensure_kb(&config::hoard_home())
            .and_then(|()| Services::local())
            .and_then(|svc| hoard_local::surfaces::mcp_stdio::run(&svc)),
        Command::Serve { port, public, bind } => hoard_local::git::ensure_kb(&config::hoard_home())
            .and_then(|()| match public {
                true => hoard_local::surfaces::http::serve_public(&bind),
                false => hoard_local::surfaces::http::serve(port),
            }),
        Command::Push { name } => Config::load(&cfg_path).and_then(|cfg| {
            hoard_local::remote::push(&mut Services::local()?, &cfg, name.as_deref())
        }),
        Command::Pull { apply } => Config::load(&cfg_path)
            .and_then(|cfg| hoard_local::remote::pull(&mut Services::local()?, &cfg, apply)),
        Command::Review { action } => Services::local().and_then(|svc| review(svc, action)),
        Command::Eval { file, mode } => run_eval(
            &file,
            match mode.as_str() {
                "bm25" => Mode::Bm25,
                "vector" => Mode::Vector,
                _ => Mode::Hybrid,
            },
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn add(
    cfg_path: &Path,
    path: &Path,
    name: Option<String>,
    kind: SourceKind,
    push: bool,
    writable: bool,
    auto_approve: bool,
) -> Result<(), String> {
    let mut cfg = Config::load(cfg_path)?;
    let (root, folder) = config::canonical_root(path)?;
    let name = name
        .or(folder)
        .ok_or_else(|| format!("{root}: no folder name, pass --name"))?;
    cfg.add(Source {
        name: name.clone(),
        root: root.clone(),
        kind,
        writable,
        auto_approve,
        push,
    })?;
    cfg.save(cfg_path)?;
    println!("added {name} ({root})");
    Ok(())
}

/// Index writes happen only in the holder of `index.lock`.
fn index(name: Option<String>, watch: bool) -> Result<(), String> {
    let _lock = indexer::try_lock()?.ok_or(indexer::HELD)?;
    let mut svc = Services::local()?;
    let indexed = print_reports(&svc.index(name.as_deref())?);
    if !watch {
        return indexed;
    }
    if let Err(e) = indexed {
        eprintln!("error: {e}");
    }
    indexer::watch(&mut svc, &Vec::from_iter(name))
}

/// Proposal text is agent-written: drop control characters (terminal escapes) except newline/tab.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

fn review(mut svc: Services, action: Option<Review>) -> Result<(), String> {
    match action.unwrap_or(Review::List) {
        Review::List => {
            let list = svc.proposals()?;
            if list.is_empty() {
                println!("no open proposals");
            }
            for p in list {
                let why = p.reason.lines().next().unwrap_or("");
                println!(
                    "{}  {:8}  [{}] {}  by {}: {}",
                    p.id,
                    p.status,
                    p.source,
                    clean(&p.path),
                    clean(&p.author),
                    clean(why)
                );
            }
        }
        Review::Show { id } => {
            let (p, diff) = svc.proposal_diff(&id)?;
            println!(
                "{} {} [{}] {} by {}\n{}\n",
                p.id,
                p.status,
                p.source,
                clean(&p.path),
                clean(&p.author),
                clean(&p.reason)
            );
            print!("{}", clean(&diff));
        }
        Review::Approve { id } => println!("{}", svc.approve(&id)?),
        Review::Reject { id } => {
            svc.reject(&id)?;
            println!("rejected {id}");
        }
    }
    Ok(())
}

fn print_sources(svc: &Services) -> Result<(), String> {
    let sources = svc.sources();
    if sources.is_empty() {
        println!("no sources (add one with `hoard add <path>`)");
        return Ok(());
    }
    let width = |f: fn(&Source) -> usize| sources.iter().map(f).max().unwrap_or(0).max(4);
    let (w, rw) = (width(|s| s.name.len()), width(|s| s.root.len()));
    println!(
        "{:w$}  {:9}  {:rw$}  {:>6}  {:>7}  FLAGS",
        "NAME", "KIND", "ROOT", "FILES", "CHUNKS"
    );
    for s in sources {
        let (files, chunks) = match svc.counts(&s.name)? {
            Some((f, c)) => (f.to_string(), c.to_string()),
            None => ("-".into(), "-".into()),
        };
        let flags: Vec<&str> = [
            (s.push, "push"),
            (s.writable, "writable"),
            (s.auto_approve, "auto-approve"),
        ]
        .into_iter()
        .filter_map(|(on, f)| on.then_some(f))
        .collect();
        let line = format!(
            "{:w$}  {:9}  {:rw$}  {files:>6}  {chunks:>7}  {}",
            s.name,
            s.kind.as_str(),
            s.root,
            flags.join(",")
        );
        println!("{}", line.trim_end());
    }
    Ok(())
}

fn print_report(r: &IndexReport) {
    println!(
        "{}: scanned {}, changed {}, deleted {}, skipped {}, embedded {} in {:.2}s",
        r.source,
        r.scanned,
        r.changed,
        r.deleted,
        r.skipped,
        r.embedded,
        r.elapsed.as_secs_f64()
    );
}

/// Prints every report and every error; `Err` if any source failed.
fn print_reports(results: &[Result<IndexReport, String>]) -> Result<(), String> {
    let mut failed = 0;
    for r in results {
        match r {
            Ok(r) => print_report(r),
            Err(e) => {
                eprintln!("error: {e}");
                failed += 1;
            }
        }
    }
    match failed {
        0 => Ok(()),
        n => Err(format!("{n} source(s) failed to index")),
    }
}

fn print_hits(files: &[FileHits], json: bool) -> Result<(), String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(files).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if files.is_empty() {
        println!("no results");
    }
    for f in files {
        println!("{}: {}", f.source, f.path);
        for h in &f.hits {
            println!(
                "  {}  {}  {:.4}",
                h.loc,
                h.symbol.as_deref().unwrap_or("-"),
                h.score
            );
            for line in h.snippet.lines().take(2) {
                println!("      {line}");
            }
        }
    }
    Ok(())
}

/// Indexes the eval sources into `$HOARD_HOME/eval.db` (never the user's index) and scores
/// the ranked file paths of each query, searched within its own source, with the
/// `[embed]` provider of `$HOARD_HOME/config.toml` (none for `--mode bm25`).
fn run_eval(file: &Path, mode: Mode) -> Result<(), String> {
    let set = std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|text| eval::parse(&text))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let home = std::env::home_dir().unwrap_or_default();
    let sources = set
        .sources
        .iter()
        .map(|s| Source {
            name: s.name.clone(),
            root: match s.root.strip_prefix("~/") {
                Some(rest) => home.join(rest).to_string_lossy().into_owned(),
                None => s.root.clone(),
            },
            kind: s.kind,
            writable: false,
            auto_approve: false,
            push: false,
        })
        .collect();
    // bm25 scores keyword search only, so it never loads (or downloads) a model.
    let embed = match mode {
        Mode::Bm25 => None,
        _ => Some(Config::load(&config::hoard_home().join("config.toml"))?.embed_in_effect()),
    };
    let mut svc =
        Services::open(sources, &config::hoard_home().join("eval.db"))?.with_embed_config(embed);
    let results = svc.index(None)?;
    // Score what did index; report the failures at the end.
    let indexed = print_reports(&results);
    let index_secs: f64 = results
        .iter()
        .flatten()
        .map(|r| r.elapsed.as_secs_f64())
        .sum();
    let mut failed = None;
    let mut times = Vec::new();
    let s = eval::score(&set, 5, |q| {
        let opts = SearchOpts {
            sources: vec![q.source.clone()],
            mode,
            ..SearchOpts::default()
        };
        let t0 = Instant::now();
        let found = svc.search(&q.query, &opts, 10);
        times.push(t0.elapsed());
        match found {
            Ok(files) => files.into_iter().map(|f| f.path).collect(),
            Err(e) => {
                failed.get_or_insert(e);
                Vec::new()
            }
        }
    });
    if let Some(e) = failed {
        return Err(e);
    }
    times.sort();
    // The first search may load a model; the median ignores it.
    let median_ms = times.get(times.len() / 2).map_or(0, |t| t.as_millis());
    println!(
        "Recall@5 {:.2}  MRR {:.2}  ({} queries, index {:.2}s, search median {median_ms} ms)",
        s.recall, s.mrr, s.queries, index_secs
    );
    if !s.missed.is_empty() {
        println!("missed: {}", s.missed.join(", "));
    }
    indexed
}
