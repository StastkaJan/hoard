use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use hoard_core::eval;

#[derive(Parser)]
#[command(name = "hoard", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Score search against the eval set (Recall@5, MRR)
    Eval {
        #[arg(long, default_value = "eval/queries.yaml")]
        file: PathBuf,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Eval { file } => run_eval(&file),
    }
}

fn run_eval(file: &PathBuf) -> ExitCode {
    let set = match std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|text| eval::parse(&text))
    {
        Ok(set) => set,
        Err(e) => {
            eprintln!("error: {}: {e}", file.display());
            return ExitCode::FAILURE;
        }
    };
    // search does not exist until plan step 1.5
    let s = eval::score(&set, 5, |_| Vec::new());
    println!(
        "Recall@5 {:.2}  MRR {:.2}  ({} queries)",
        s.recall, s.mrr, s.queries
    );
    if !s.missed.is_empty() {
        println!("missed: {}", s.missed.join(", "));
    }
    ExitCode::SUCCESS
}
