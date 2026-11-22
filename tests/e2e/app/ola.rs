//! App de teste do e2e: responde 200 com "<MENSAGEM> <versão>". Só a biblioteca padrão.
//! A versão e a espera antes de abrir a porta entram na compilação (`E2E_VERSAO`,
//! `E2E_ESPERA_SEGUNDOS`), para que cada release seja um binário diferente.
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
    if espera > 0 {
        eprintln!("ola {VERSAO} espera {espera}s antes de abrir a porta");
        std::thread::sleep(Duration::from_secs(espera));
    }
    let escuta = TcpListener::bind(format!("127.0.0.1:{porta}")).expect("bind");
    eprintln!("ola {VERSAO} ouvindo em {porta}");
    for conexao in escuta.incoming().flatten() {
        let mut conexao = conexao;
        let mut pedido = [0u8; 1024];
        if conexao.read(&mut pedido).is_err() {
            continue;
        }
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
