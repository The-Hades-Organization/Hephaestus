//! Cliente HTTP mínimo sobre o socket unix do daemon, com timeouts e teto de leitura.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE: u64 = 256 * 1024;

pub fn status(socket: &Path) -> Result<String, String> {
    let health = get(socket, "/v1/health")?;
    let whoami = get(socket, "/v1/whoami")?;
    let version = health["version"].as_str().unwrap_or("?");
    let actor = whoami["actor"].as_str().unwrap_or("?");
    let roles = whoami["roles"]
        .as_array()
        .map(|roles| {
            roles
                .iter()
                .filter_map(|role| role.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    Ok(format!(
        "daemon: {} (versão {version})\nator: {actor}\npapéis: {roles}",
        health["status"].as_str().unwrap_or("?")
    ))
}

fn get(socket: &Path, path: &str) -> Result<serde_json::Value, String> {
    let mut stream = UnixStream::connect(socket).map_err(|error| {
        format!(
            "não consegui falar com o daemon em {}: {error}. Ele está de pé? (`hephaestus daemon`)",
            socket.display()
        )
    })?;
    stream.set_read_timeout(Some(TIMEOUT)).map_err(io)?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(io)?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).map_err(io)?;
    let mut raw = Vec::new();
    stream
        .take(MAX_RESPONSE + 1)
        .read_to_end(&mut raw)
        .map_err(io)?;
    if raw.len() as u64 > MAX_RESPONSE {
        return Err("resposta do daemon acima do teto".to_string());
    }
    parse(&raw, path)
}

fn parse(raw: &[u8], path: &str) -> Result<serde_json::Value, String> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "resposta HTTP malformada".to_string())?;
    let code: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| "linha de status inválida".to_string())?;
    if code != 200 {
        return Err(format!("{path} respondeu {code}: {}", body.trim()));
    }
    serde_json::from_str(body.trim()).map_err(|error| format!("corpo inválido em {path}: {error}"))
}

fn io(error: std::io::Error) -> String {
    format!("falha de I/O com o daemon: {error}")
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_ok_and_rejects_errors() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"status\":\"ok\"}";
        assert_eq!(parse(ok, "/v1/health").unwrap()["status"], "ok");
        let denied = b"HTTP/1.1 401 Unauthorized\r\n\r\n{\"code\":\"unauthenticated\"}";
        assert!(parse(denied, "/v1/whoami").unwrap_err().contains("401"));
        assert!(parse(b"lixo", "/x").is_err());
    }
}
