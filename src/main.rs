use clap::Parser;

fn main() {
    let cli = conch::cli::Cli::parse();
    if let Err(e) = conch::cmd::execute(cli) {
        eprintln!("conch: {e:#}");
        std::process::exit(conch::error::exit_code(&e));
    }
}
