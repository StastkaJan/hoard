use clap::Parser;

#[derive(Parser)]
#[command(name = "hoard", version, about)]
struct Cli {}

fn main() {
    Cli::parse();
}
