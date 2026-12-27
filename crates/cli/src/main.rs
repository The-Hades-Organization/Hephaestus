//! Hephaestus CLI: `daemon` starts the service and the rest talks to it over the unix socket.

mod cli;
mod client;
mod commands;
mod dotenv;
mod error;
mod help;
mod render;
mod trail;

use std::process::ExitCode;

use clap::FromArgMatches;
use cli::{Cli, Command};
use error::CliError;
use hephaestus_api::{set_lang, tr};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let variable = std::env::var(help::LANG_VARIABLE).ok();
    let lang = help::chosen_lang(&args, variable.as_deref());
    set_lang(lang);
    let matches = help::command(lang).get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    if let Some(lang) = cli.lang {
        set_lang(lang);
    }
    match &cli.command {
        Command::Daemon { config } => match hephaestus_daemon::run(config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{}", tr!("error: {error}", "erro: {error}"));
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
                    eprintln!("{}", tr!("error: {error}", "erro: {error}"));
                    return ExitCode::FAILURE;
                }
            };
            match hephaestus_mcp::run_stdio(cli.socket.clone(), peers) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => {
                    eprintln!("{}", tr!("error: {message}", "erro: {message}"));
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

/// Error on stderr: human text, or with `--json` an object with the stable code.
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
        eprintln!("{}", tr!("error: {}", "erro: {}", error.message()));
    }
}
