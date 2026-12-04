use clap::Parser;

fn main() {
    let cli = agent_orchestration::cli::Cli::parse();
    if let Err(e) = agent_orchestration::cmd::execute(cli) {
        eprintln!("orch: {e:#}");
        std::process::exit(agent_orchestration::error::exit_code(&e));
    }
}
