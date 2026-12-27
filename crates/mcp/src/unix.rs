//! Gateway of the stdio transport: speaks HTTP/1.1 with the daemon over the unix socket. The actor
//! is the socket's (`cli:<OS user>`), decided by the daemon from the uid of the process.

use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::gateway::{ApiReply, ApiRequest, Gateway};
use hephaestus_api::tr;

const IO_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE: u64 = 1024 * 1024;

pub struct UnixGateway {
    socket: PathBuf,
}

impl UnixGateway {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    async fn exchange(&self, request: &ApiRequest) -> Result<Vec<u8>, String> {
        let mut stream = UnixStream::connect(&self.socket).await.map_err(|error| {
            tr!(
                "could not reach the daemon at {}: {error}",
                "não consegui falar com o daemon em {}: {error}",
                self.socket.display()
            )
        })?;
        let body = request.wire_body();
        let head = format!(
            "{} {} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n",
            request.method,
            request.path,
            request.content_type(),
            body.as_ref().map_or(0, String::len),
        );
        stream.write_all(head.as_bytes()).await.map_err(|error| {
            tr!(
                "could not write to the daemon: {error}",
                "falha ao escrever no daemon: {error}"
            )
        })?;
        if let Some(body) = &body {
            stream.write_all(body.as_bytes()).await.map_err(|error| {
                tr!(
                    "could not write to the daemon: {error}",
                    "falha ao escrever no daemon: {error}"
                )
            })?;
        }
        let mut raw = Vec::new();
        stream
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut raw)
            .await
            .map_err(|error| {
                tr!(
                    "could not read from the daemon: {error}",
                    "falha ao ler do daemon: {error}"
                )
            })?;
        if raw.len() as u64 > MAX_RESPONSE {
            return Err(tr(
                "the daemon's response is over the limit",
                "resposta do daemon acima do teto",
            )
            .to_string());
        }
        Ok(raw)
    }
}

impl Gateway for UnixGateway {
    async fn call(
        &self,
        _origin: Option<&http::request::Parts>,
        request: ApiRequest,
    ) -> Result<ApiReply, String> {
        let raw = tokio::time::timeout(
            request.timeout().unwrap_or(IO_TIMEOUT),
            self.exchange(&request),
        )
        .await
        .map_err(|_| {
            tr(
                "the daemon did not answer in time",
                "o daemon não respondeu a tempo",
            )
            .to_string()
        })??;
        parse_response(&raw)
    }
}

pub(crate) fn parse_response(raw: &[u8]) -> Result<ApiReply, String> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| tr("malformed HTTP response", "resposta HTTP malformada").to_string())?;
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| tr("invalid status line", "linha de status inválida").to_string())?;
    let body = body.trim();
    let body = if body.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_str(body).map_err(|_| {
            tr(
                "the response body is not JSON",
                "corpo da resposta não é JSON",
            )
            .to_string()
        })?
    };
    Ok(ApiReply { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_and_json_body() {
        let reply = parse_response(b"HTTP/1.1 200 OK\r\nx: y\r\n\r\n{\"a\":1}").unwrap();
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body["a"], 1);
    }

    #[test]
    fn empty_body_is_null_and_garbage_is_an_error() {
        let reply = parse_response(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        assert!(reply.body.is_null());
        assert!(parse_response(b"lixo").is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\n\r\nnao json").is_err());
    }
}
