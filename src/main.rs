use clap::Parser;

fn main() {
    let cli = conch::cli::Cli::parse();
    let json = cli.json;
    if let Err(e) = conch::cmd::execute(cli) {
        let code = conch::error::exit_code(&e);
        eprintln!("conch: {e:#}");
        if json {
            println!("{}", conch::error::error_json(&e, code));
        }
        std::process::exit(code);
    }
}
