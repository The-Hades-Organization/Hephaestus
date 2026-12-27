//! Minimal HTTP client over the daemon's unix socket, with timeouts and a read cap.
//!
//! It speaks HTTP/1.1 with `Connection: close`, understands `Content-Length` and `chunked` (the
//! logs SSE) and never reads more than [`MAX_RESPONSE`] of a body.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::CliError;
use hephaestus_api::tr;

const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Whoever follows logs gets a sign of life from the server every 15 s; with nothing in 60 s, it is down.
const FOLLOW_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// A deploy answers only after the migration, its check and the health check. With the default limits
/// the migration steps alone can take 300 s.
const DEPLOY_TIMEOUT: Duration = Duration::from_secs(600);
/// Log read without `follow`: the daemon accepts up to 120 s in `[logs] read_timeout_secs` plus 5 s of slack
/// on the request; the client waits a little longer than that, so that the error comes from the daemon.
const LOGS_TIMEOUT: Duration = Duration::from_secs(130);
const JSON_TYPE: &str = "application/json";
const TEXT_TYPE: &str = "text/plain; charset=utf-8";
const MAX_RESPONSE: u64 = 8 * 1024 * 1024;
const MAX_HEAD_LINE: u64 = 8 * 1024;
const MAX_HEADERS: usize = 64;

pub struct Client {
    socket: PathBuf,
    /// With a peer, the JSON calls go to its daemon; the rest (upload, live logs) does not.
    peer: Option<hephaestus_peer::PeerClient>,
}

struct Head {
    status: u16,
    content_length: Option<u64>,
    chunked: bool,
}

impl Client {
    pub fn new(socket: &Path) -> Self {
        Self {
            socket: socket.to_path_buf(),
            peer: None,
        }
    }

    pub fn for_peer(peer: hephaestus_peer::PeerClient) -> Self {
        Self {
            socket: PathBuf::new(),
            peer: Some(peer),
        }
    }

    /// JSON call through the peer. `None` when the client talks over the local socket.
    fn via_peer<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Option<Result<T, CliError>> {
        let peer = self.peer.as_ref()?;
        let empty = serde_json::json!({});
        let body = body.unwrap_or(&empty);
        let result = match method {
            "GET" => peer.get(path),
            "DELETE" => peer.delete(path),
            "POST" => peer.post(path, body),
            "PUT" => peer.put(path, body),
            _ => {
                return Some(Err(CliError::Usage(tr!(
                    "method {method} is not supported",
                    "método {method} não suportado"
                ))));
            }
        };
        Some(result.map_err(CliError::from))
    }

    fn peer_json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Option<Result<T, CliError>> {
        self.peer.as_ref()?;
        let value = match serde_json::to_value(body) {
            Ok(value) => value,
            Err(error) => {
                return Some(Err(CliError::Protocol(tr!(
                    "could not build the body: {error}",
                    "não consegui montar o corpo: {error}"
                ))));
            }
        };
        self.via_peer(method, path, Some(&value))
    }

    fn peer_unsupported(&self) -> Result<(), CliError> {
        if self.peer.is_some() {
            return Err(CliError::Usage(
                tr(
                    "this operation only works on the local host (without --host)",
                    "esta operação só funciona no host local (sem --host)",
                )
                .to_string(),
            ));
        }
        Ok(())
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, CliError> {
        if let Some(result) = self.via_peer("GET", path, None) {
            return result;
        }
        decode(&self.send("GET", path, None)?)
    }

    /// GET with the deadline of log reads, which may scan a large journal.
    pub fn get_logs<T: DeserializeOwned>(&self, path: &str) -> Result<T, CliError> {
        self.peer_unsupported()?;
        self.send_slow("GET", path, None, LOGS_TIMEOUT)
    }

    /// DELETE without a body.
    pub fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, CliError> {
        if let Some(result) = self.via_peer("DELETE", path, None) {
            return result;
        }
        decode(&self.send("DELETE", path, None)?)
    }

    /// POST without a body, with the long deadline of operations that depend on a database dump or restore.
    pub fn post_slow<T: DeserializeOwned>(&self, path: &str) -> Result<T, CliError> {
        if let Some(result) = self.via_peer("POST", path, None) {
            return result;
        }
        self.send_slow("POST", path, None, DEPLOY_TIMEOUT)
    }

    /// Like [`Client::send_json`], with the long deadline of operations that wait for the app's health.
    pub fn send_json_slow<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, CliError> {
        if let Some(result) = self.peer_json(method, path, body) {
            return result;
        }
        let bytes = serde_json::to_vec(body).map_err(|error| {
            CliError::Protocol(tr!(
                "could not build the body: {error}",
                "não consegui montar o corpo: {error}"
            ))
        })?;
        self.send_slow(method, path, Some(&bytes), DEPLOY_TIMEOUT)
    }

    fn send_slow<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<T, CliError> {
        let mut stream = self.connect(timeout)?;
        write_request(&mut stream, method, path, body)?;
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader)?;
        let reply = read_body(&head, &mut reader)?;
        if (200..300).contains(&head.status) {
            decode(&reply)
        } else {
            Err(CliError::from_reply(head.status, &reply))
        }
    }

    pub fn send_json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, CliError> {
        if let Some(result) = self.peer_json(method, path, body) {
            return result;
        }
        let bytes = serde_json::to_vec(body).map_err(|error| {
            CliError::Protocol(tr!(
                "could not build the body: {error}",
                "não consegui montar o corpo: {error}"
            ))
        })?;
        decode(&self.send(method, path, Some(&bytes))?)
    }

    /// POST of a text (the `hephaestus.toml`) that the daemon reads whole; only on the local host.
    pub fn post_text<T: DeserializeOwned>(&self, path: &str, text: &str) -> Result<T, CliError> {
        self.peer_unsupported()?;
        let mut stream = self.connect(DEPLOY_TIMEOUT)?;
        write_request_typed(&mut stream, "POST", path, Some(text.as_bytes()), TEXT_TYPE)?;
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader)?;
        let reply = read_body(&head, &mut reader)?;
        if (200..300).contains(&head.status) {
            decode(&reply)
        } else {
            Err(CliError::from_reply(head.status, &reply))
        }
    }

    /// Like [`Client::send_json`], for answers without a body (204).
    pub fn send_json_empty(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<(), CliError> {
        if let Some(result) = self.peer_json::<serde_json::Value>(method, path, body) {
            return result.map(|_| ());
        }
        let bytes = serde_json::to_vec(body).map_err(|error| {
            CliError::Protocol(tr!(
                "could not build the body: {error}",
                "não consegui montar o corpo: {error}"
            ))
        })?;
        self.send(method, path, Some(&bytes)).map(|_| ())
    }

    /// Streamed POST of a file, with its own headers, without loading it into memory.
    pub fn upload<T: DeserializeOwned>(
        &self,
        path: &str,
        headers: &[(&str, &str)],
        file: &mut impl Read,
        length: u64,
    ) -> Result<T, CliError> {
        self.peer_unsupported()?;
        let mut stream = self.connect(DEPLOY_TIMEOUT)?;
        let mut head = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/octet-stream\r\nContent-Length: {length}\r\n"
        );
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes()).map_err(io)?;
        let sent = std::io::copy(&mut file.take(length), &mut stream).map_err(io)?;
        if sent != length {
            return Err(CliError::Usage(
                tr(
                    "the file changed while it was being sent; try again",
                    "o arquivo mudou durante o envio; tente de novo",
                )
                .to_string(),
            ));
        }
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader)?;
        let bytes = read_body(&head, &mut reader)?;
        if (200..300).contains(&head.status) {
            decode(&bytes)
        } else {
            Err(CliError::from_reply(head.status, &bytes))
        }
    }

    fn connect(&self, timeout: Duration) -> Result<UnixStream, CliError> {
        let stream = UnixStream::connect(&self.socket).map_err(|error| {
            CliError::Unreachable(tr!(
                "could not reach the daemon at {}: {error}. Is it running? (`hephaestus daemon`)",
                "não consegui falar com o daemon em {}: {error}. Ele está de pé? (`hephaestus \
                 daemon`)",
                self.socket.display()
            ))
        })?;
        stream.set_read_timeout(Some(timeout)).map_err(io)?;
        stream.set_write_timeout(Some(IO_TIMEOUT)).map_err(io)?;
        Ok(stream)
    }

    fn send(&self, method: &str, path: &str, body: Option<&[u8]>) -> Result<Vec<u8>, CliError> {
        let mut stream = self.connect(IO_TIMEOUT)?;
        write_request(&mut stream, method, path, body)?;
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader)?;
        let bytes = read_body(&head, &mut reader)?;
        if (200..300).contains(&head.status) {
            Ok(bytes)
        } else {
            Err(CliError::from_reply(head.status, &bytes))
        }
    }

    /// Opens an SSE stream and hands the `data:` of each event to `on_event`, until the server
    /// closes, `on_event` returns `false` or the stream stays silent past the deadline.
    pub fn stream_events(
        &self,
        path: &str,
        mut on_event: impl FnMut(&str) -> bool,
    ) -> Result<(), CliError> {
        self.peer_unsupported()?;
        let mut stream = self.connect(FOLLOW_IDLE_TIMEOUT)?;
        write_request(&mut stream, "GET", path, None)?;
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader)?;
        if !(200..300).contains(&head.status) {
            let bytes = read_body(&head, &mut reader)?;
            return Err(CliError::from_reply(head.status, &bytes));
        }
        let body: Box<dyn Read> = if head.chunked {
            Box::new(Chunked::new(reader))
        } else {
            Box::new(reader)
        };
        for line in BufReader::new(body).lines() {
            let line = line.map_err(io)?;
            if let Some(data) = line.strip_prefix("data:")
                && !on_event(data.trim_start())
            {
                break;
            }
        }
        Ok(())
    }
}

fn write_request(
    stream: &mut UnixStream,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
) -> Result<(), CliError> {
    write_request_typed(stream, method, path, body, JSON_TYPE)
}

fn write_request_typed(
    stream: &mut UnixStream,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    content_type: &str,
) -> Result<(), CliError> {
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(body) = body {
        head.push_str(&format!(
            "Content-Type: {content_type}\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).map_err(io)?;
    if let Some(body) = body {
        stream.write_all(body).map_err(io)?;
    }
    Ok(())
}

fn read_line_capped(reader: &mut impl BufRead) -> Result<String, CliError> {
    let mut line = String::new();
    let read = reader
        .take(MAX_HEAD_LINE)
        .read_line(&mut line)
        .map_err(io)?;
    if read == 0 {
        return Err(CliError::Protocol(
            tr(
                "the daemon closed the connection without answering",
                "o daemon fechou a conexão sem responder",
            )
            .to_string(),
        ));
    }
    Ok(line.trim_end().to_string())
}

fn read_head(reader: &mut impl BufRead) -> Result<Head, CliError> {
    let status_line = read_line_capped(reader)?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| {
            CliError::Protocol(tr("invalid status line", "linha de status inválida").to_string())
        })?;
    let mut head = Head {
        status,
        content_length: None,
        chunked: false,
    };
    for _ in 0..MAX_HEADERS {
        let line = read_line_capped(reader)?;
        if line.is_empty() {
            return Ok(head);
        }
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => head.content_length = value.parse().ok(),
                "transfer-encoding" => head.chunked = value.eq_ignore_ascii_case("chunked"),
                _ => {}
            }
        }
    }
    Err(CliError::Protocol(
        tr(
            "too many headers in the response",
            "cabeçalhos demais na resposta",
        )
        .to_string(),
    ))
}

fn read_body(head: &Head, reader: &mut impl BufRead) -> Result<Vec<u8>, CliError> {
    let mut bytes = Vec::new();
    if head.chunked {
        Chunked::new(reader)
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
    } else if let Some(length) = head.content_length {
        reader
            .take(length.min(MAX_RESPONSE + 1))
            .read_to_end(&mut bytes)
    } else {
        reader.take(MAX_RESPONSE + 1).read_to_end(&mut bytes)
    }
    .map_err(io)?;
    if bytes.len() as u64 > MAX_RESPONSE {
        return Err(CliError::Protocol(
            tr(
                "the daemon's response is over the limit",
                "resposta do daemon acima do teto",
            )
            .to_string(),
        ));
    }
    Ok(bytes)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CliError> {
    serde_json::from_slice(bytes).map_err(|error| {
        CliError::Protocol(tr!(
            "unexpected body from the daemon: {error}",
            "corpo inesperado do daemon: {error}"
        ))
    })
}

fn io(error: std::io::Error) -> CliError {
    match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => CliError::Unreachable(
            tr(
                "the daemon did not answer in time",
                "o daemon não respondeu a tempo",
            )
            .to_string(),
        ),
        _ => CliError::Unreachable(tr!(
            "I/O failure with the daemon: {error}",
            "falha de I/O com o daemon: {error}"
        )),
    }
}

/// Decodes `Transfer-Encoding: chunked`.
struct Chunked<R> {
    inner: R,
    left_in_chunk: u64,
    done: bool,
}

impl<R: BufRead> Chunked<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            left_in_chunk: 0,
            done: false,
        }
    }

    fn next_chunk_size(&mut self) -> std::io::Result<u64> {
        let mut line = String::new();
        self.inner
            .by_ref()
            .take(MAX_HEAD_LINE)
            .read_line(&mut line)?;
        let size_text = line.trim().split(';').next().unwrap_or("");
        u64::from_str_radix(size_text, 16).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                tr("invalid chunk size", "tamanho de chunk inválido"),
            )
        })
    }
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.left_in_chunk == 0 {
            let size = self.next_chunk_size()?;
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.left_in_chunk = size;
        }
        let want = usize::try_from(self.left_in_chunk)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let read = self.inner.read(&mut buf[..want])?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        self.left_in_chunk -= read as u64;
        if self.left_in_chunk == 0 {
            let mut crlf = [0_u8; 2];
            self.inner.read_exact(&mut crlf)?;
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    fn temp_socket() -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        std::env::temp_dir().join(format!(
            "hph-cli-{}-{}.sock",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// Pretend daemon: reads the request, returns `reply` and closes. Returns the request it read.
    fn fake_daemon(reply: &'static [u8]) -> (PathBuf, std::thread::JoinHandle<String>) {
        let path = temp_socket();
        let listener = UnixListener::bind(&path).unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut buf = [0_u8; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                seen.extend_from_slice(&buf[..n]);
                if let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&seen[..end]).to_string();
                    let length: usize = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    if seen.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            stream.write_all(reply).unwrap();
            String::from_utf8_lossy(&seen).to_string()
        });
        (path, handle)
    }

    #[test]
    fn logs_reads_get_a_longer_deadline_than_ordinary_calls() {
        assert!(LOGS_TIMEOUT > IO_TIMEOUT);
        let (path, daemon) =
            fake_daemon(b"HTTP/1.1 200 OK\r\ncontent-length: 15\r\n\r\n{\"status\":\"ok\"}");
        let value: serde_json::Value = Client::new(&path).get_logs("/v1/apps/x/logs").unwrap();
        assert_eq!(value["status"], "ok");
        assert!(daemon.join().unwrap().starts_with("GET /v1/apps/x/logs "));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn get_decodes_a_content_length_body() {
        let (path, daemon) =
            fake_daemon(b"HTTP/1.1 200 OK\r\ncontent-length: 15\r\n\r\n{\"status\":\"ok\"}");
        let value: serde_json::Value = Client::new(&path).get("/v1/health").unwrap();
        assert_eq!(value["status"], "ok");
        assert!(
            daemon
                .join()
                .unwrap()
                .starts_with("GET /v1/health HTTP/1.1")
        );
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn server_error_keeps_the_stable_code_and_message() {
        let (path, daemon) = fake_daemon(
            b"HTTP/1.1 404 Not Found\r\ncontent-length: 48\r\n\r\n{\"code\":\"not_found\",\"message\":\"n\xc3\xa3o encontrado\"}",
        );
        let error = Client::new(&path)
            .get::<serde_json::Value>("/v1/apps/x")
            .unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert_eq!(error.message(), "não encontrado");
        daemon.join().unwrap();
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn send_json_posts_the_body_with_its_length() {
        let (path, daemon) = fake_daemon(b"HTTP/1.1 204 No Content\r\n\r\n");
        Client::new(&path)
            .send_json_empty("POST", "/v1/grants", &serde_json::json!({"a": 1}))
            .unwrap();
        let request = daemon.join().unwrap();
        assert!(request.contains("Content-Length: 7"), "{request}");
        assert!(request.ends_with("{\"a\":1}"), "{request}");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn missing_socket_is_unreachable_with_a_hint() {
        let error = Client::new(Path::new("/nao/existe.sock"))
            .get::<serde_json::Value>("/v1/health")
            .unwrap_err();
        assert!(matches!(error, CliError::Unreachable(_)));
        assert!(error.message().contains("hephaestus daemon"));
    }

    #[test]
    fn stream_events_decodes_chunked_sse_and_stops_when_asked() {
        let (path, daemon) = fake_daemon(
            b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n\
              f\r\ndata: {\"n\":1}\n\n\r\n\
              f\r\ndata: {\"n\":2}\n\n\r\n\
              0\r\n\r\n",
        );
        let mut seen = Vec::new();
        Client::new(&path)
            .stream_events("/v1/apps/x/logs?follow=true", |data| {
                seen.push(data.to_string());
                true
            })
            .unwrap();
        assert_eq!(seen, ["{\"n\":1}", "{\"n\":2}"]);
        daemon.join().unwrap();
        std::fs::remove_file(&path).ok();
        let (path, daemon) = fake_daemon(
            b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nf\r\ndata: {\"n\":1}\n\n\r\nf\r\ndata: {\"n\":2}\n\n\r\n0\r\n\r\n",
        );
        let mut count = 0;
        Client::new(&path)
            .stream_events("/x", |_| {
                count += 1;
                false
            })
            .unwrap();
        assert_eq!(count, 1);
        daemon.join().unwrap();
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn stream_events_reports_an_error_status_instead_of_streaming() {
        let (path, daemon) = fake_daemon(
            b"HTTP/1.1 403 Forbidden\r\ncontent-length: 46\r\n\r\n{\"code\":\"forbidden\",\"message\":\"acesso negado\"}",
        );
        let error = Client::new(&path)
            .stream_events("/x", |_| true)
            .unwrap_err();
        assert_eq!(error.code(), "forbidden");
        daemon.join().unwrap();
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn chunked_reader_rejects_a_bad_size_and_a_truncated_chunk() {
        let mut bad = Chunked::new(Cursor::new(b"zz\r\nabc\r\n".to_vec()));
        assert!(bad.read(&mut [0; 8]).is_err());
        let mut short = Chunked::new(Cursor::new(b"5\r\nab".to_vec()));
        let mut out = Vec::new();
        assert!(short.read_to_end(&mut out).is_err());
    }

    #[test]
    fn head_without_a_valid_status_is_a_protocol_error() {
        let error = read_head(&mut Cursor::new(b"lixo\r\n\r\n".to_vec()))
            .err()
            .unwrap();
        assert!(matches!(error, CliError::Protocol(_)));
        let error = read_head(&mut Cursor::new(Vec::new())).err().unwrap();
        assert!(matches!(error, CliError::Protocol(_)));
    }
}
