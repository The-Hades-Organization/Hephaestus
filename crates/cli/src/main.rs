//! CLI do Hephaestus: `daemon` sobe o serviço, `version` e `status` são locais.
//! A CLI completa é de outra unidade.

mod client;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use hephaestus_daemon::config::DEFAULT_CONFIG_PATH;

const DEFAULT_SOCKET: &str = "/run/hephaestus/api.sock";

#[derive(Parser)]
#[command(name = "hephaestus", about = "Gerencia apps Rust numa VPS pequena")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Sobe o daemon e só volta quando ele termina.
    Daemon {
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        config: PathBuf,
    },
    /// Mostra a versão da CLI.
    Version,
    /// Consulta o daemon pelo socket unix: saúde e identidade.
    Status {
        #[arg(long, default_value = DEFAULT_SOCKET)]
        socket: PathBuf,
    },
    /// Serve o MCP em stdin/stdout, falando com o daemon pelo socket unix.
    Mcp {
        #[arg(long, default_value = DEFAULT_SOCKET)]
        socket: PathBuf,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Daemon { config } => match hephaestus_daemon::run(&config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => fail(&error.to_string()),
        },
        Command::Version => {
            println!("hephaestus {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::Status { socket } => match client::status(&socket) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(message) => fail(&message),
        },
        Command::Mcp { socket } => match hephaestus_mcp::run_stdio(socket) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => fail(&message),
        },
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("erro: {message}");
    ExitCode::FAILURE
}
