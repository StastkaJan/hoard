use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use hoard_core::eval;
use hoard_core::model::{Source, SourceKind};
use hoard_local::config::{self, Config};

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
    /// Score search against the eval set (Recall@5, MRR)
    Eval {
        #[arg(long, default_value = "eval/queries.yaml")]
        file: PathBuf,
    },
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
            println!("removed {name}");
            Ok(())
        }),
        Command::Sources => Config::load(&cfg_path).map(|cfg| print_sources(&cfg.sources)),
        Command::Eval { file } => run_eval(&file),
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

fn print_sources(sources: &[Source]) {
    if sources.is_empty() {
        println!("no sources (add one with `hoard add <path>`)");
        return;
    }
    let width = |f: fn(&Source) -> usize| sources.iter().map(f).max().unwrap_or(0).max(4);
    let (w, rw) = (width(|s| s.name.len()), width(|s| s.root.len()));
    println!("{:w$}  {:9}  {:rw$}  FLAGS", "NAME", "KIND", "ROOT");
    for s in sources {
        let flags: Vec<&str> = [
            (s.push, "push"),
            (s.writable, "writable"),
            (s.auto_approve, "auto-approve"),
        ]
        .into_iter()
        .filter_map(|(on, f)| on.then_some(f))
        .collect();
        let line = format!(
            "{:w$}  {:9}  {:rw$}  {}",
            s.name,
            s.kind.as_str(),
            s.root,
            flags.join(",")
        );
        println!("{}", line.trim_end());
    }
}

fn run_eval(file: &Path) -> Result<(), String> {
    let set = std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|text| eval::parse(&text))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    // search does not exist until plan step 1.5
    let s = eval::score(&set, 5, |_| Vec::new());
    println!(
        "Recall@5 {:.2}  MRR {:.2}  ({} queries)",
        s.recall, s.mrr, s.queries
    );
    if !s.missed.is_empty() {
        println!("missed: {}", s.missed.join(", "));
    }
    Ok(())
}
