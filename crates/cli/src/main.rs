//! CLI do Hephaestus: `daemon` sobe o serviço e o resto fala com ele pelo socket unix.

mod cli;
mod client;
mod commands;
mod dotenv;
mod error;
mod render;
mod trail;

use std::process::ExitCode;

use clap::Parser;
use cli::{Cli, Command};
use error::CliError;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match &cli.command {
        Command::Daemon { config } => match hephaestus_daemon::run(config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("erro: {error}");
                ExitCode::FAILURE
            }
        },
        Command::Version => {
            println!("hephaestus {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::Mcp => {
            let peers = match commands::mcp_peers(&cli) {
                Ok(peers) => peers,
                Err(error) => {
                    eprintln!("erro: {error}");
                    return ExitCode::FAILURE;
                }
            };
            match hephaestus_mcp::run_stdio(cli.socket.clone(), peers) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => {
                    eprintln!("erro: {message}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => match commands::run(&cli, &mut std::io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                if error != CliError::PlanDiffers {
                    report(&error, cli.json);
                }
                ExitCode::from(error.exit_code())
            }
        },
    }
}

/// Erro em stderr: texto humano, ou com `--json` um objeto com o código estável.
fn report(error: &CliError, json: bool) {
    if json {
        let body = serde_json::json!({
            "error": {
                "code": error.code(),
                "message": error.message(),
                "exit_code": error.exit_code(),
            }
        });
        eprintln!("{body}");
    } else {
        eprintln!("erro: {}", error.message());
    }
}
