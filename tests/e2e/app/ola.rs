//! Test app of the e2e: answers 200 with "<MENSAGEM> <version>" and logs the path. Standard library only.
//! The version, the wait before the port opens and the exit at startup are compiled in (`E2E_VERSAO`,
//! `E2E_ESPERA_SEGUNDOS`, `E2E_BROKEN`), so that each release is a different binary.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

const VERSAO: &str = match option_env!("E2E_VERSAO") {
    Some(versao) => versao,
    None => "dev",
};

fn main() {
    let porta = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let mensagem = std::env::var("MENSAGEM").unwrap_or_else(|_| "ola".into());
    let espera: u64 = option_env!("E2E_ESPERA_SEGUNDOS")
        .and_then(|texto| texto.parse().ok())
        .unwrap_or(0);
    if option_env!("E2E_BROKEN").is_some() {
        eprintln!("ola {VERSAO} exits at startup");
        std::process::exit(3);
    }
    if espera > 0 {
        eprintln!("ola {VERSAO} espera {espera}s antes de abrir a porta");
        std::thread::sleep(Duration::from_secs(espera));
    }
    let escuta = TcpListener::bind(format!("127.0.0.1:{porta}")).expect("bind");
    eprintln!("ola {VERSAO} ouvindo em {porta}");
    for conexao in escuta.incoming().flatten() {
        let mut conexao = conexao;
        let mut pedido = [0u8; 1024];
        let Ok(lidos) = conexao.read(&mut pedido) else {
            continue;
        };
        let texto = String::from_utf8_lossy(&pedido[..lidos]);
        let caminho = texto.split_whitespace().nth(1).unwrap_or("-");
        eprintln!("ola {VERSAO} {caminho}");
        let corpo = format!("{mensagem} {VERSAO}\n");
        let resposta = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}",
            corpo.len()
        );
        if conexao.write_all(resposta.as_bytes()).is_err() {
            eprintln!("cliente saiu antes da resposta");
        }
    }
}
