use clap::Parser as _;

fn main() -> std::process::ExitCode {
    let cli = banzi::cli::Cli::parse();
    match banzi::cli::run(cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("banzi: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
