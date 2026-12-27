//! Minimal HTTP/1.1 client, for loopback only: health check of the apps and Caddy's admin API. No
//! TLS, no redirects, capped response. The destination comes from [`LoopbackUrl`], which only
//! accepts `127.0.0.1`, `localhost` and `[::1]`: the outgoing host is never client data.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crate::error::CoreError;
use hephaestus_api::tr;

const URL_MAX: usize = 512;
const DEFAULT_PORT: u16 = 80;
const READ_CHUNK: usize = 4096;
const RESPONSE_CAP: usize = 64 * 1024;
const SCHEME: &str = "http://";

/// `http://` URL to the machine itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackUrl {
    addr: SocketAddr,
    host_header: String,
    path: String,
}

impl LoopbackUrl {
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let invalid = || {
            CoreError::invalid(tr(
                "the URL must be http://127.0.0.1, http://localhost or http://[::1]",
                "URL deve ser http://127.0.0.1, http://localhost ou http://[::1]",
            ))
        };
        if text.len() > URL_MAX || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(invalid());
        }
        let rest = text.strip_prefix(SCHEME).ok_or_else(invalid)?;
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        let (host, port) = split_authority(authority).ok_or_else(invalid)?;
        let ip = match host {
            "127.0.0.1" | "localhost" => Ipv4Addr::LOCALHOST.into(),
            "[::1]" => Ipv6Addr::LOCALHOST.into(),
            _ => return Err(invalid()),
        };
        Ok(Self {
            addr: SocketAddr::new(ip, port),
            host_header: authority.to_string(),
            path: path.to_string(),
        })
    }

    /// The URL as text, with the path (`/` when the original text did not have one).
    pub fn as_text(&self) -> String {
        format!("{SCHEME}{}{}", self.host_header, self.path)
    }

    /// The same origin with another path (`/config/...`).
    pub fn with_path(&self, path: &str) -> Self {
        Self {
            path: path.to_string(),
            ..self.clone()
        }
    }

    /// The same URL pointing to another port (an extra instance of the app).
    pub fn with_port(&self, port: u16) -> Self {
        let host = match self.host_header.rfind(':') {
            Some(index) if !self.host_header[index..].contains(']') => &self.host_header[..index],
            _ => self.host_header.as_str(),
        };
        let mut addr = self.addr;
        addr.set_port(port);
        Self {
            addr,
            host_header: format!("{host}:{port}"),
            path: self.path.clone(),
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

fn split_authority(authority: &str) -> Option<(&str, u16)> {
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = &authority[..=end];
        match &authority[end + 1..] {
            "" => (host, None),
            tail => (host, Some(tail.strip_prefix(':')?)),
        }
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = match port {
        Some(text) => text.parse().ok().filter(|port| *port != 0)?,
        None => DEFAULT_PORT,
    };
    Some((host, port))
}

#[derive(Debug)]
pub struct HttpReply {
    pub status: u16,
    pub body: Vec<u8>,
}

/// One request, with `timeout` applying to the connection and to the total time of the response.
pub fn exchange(
    url: &LoopbackUrl,
    method: &str,
    body: Option<&[u8]>,
    timeout: Duration,
) -> std::io::Result<HttpReply> {
    let deadline = Instant::now() + timeout;
    let mut stream = TcpStream::connect_timeout(&url.addr, timeout)?;
    stream.set_write_timeout(Some(timeout))?;
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: */*\r\n",
        url.path, url.host_header
    );
    if let Some(payload) = body {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if let Some(payload) = body {
        stream.write_all(payload)?;
    }
    let raw = read_capped(&mut stream, deadline)?;
    parse_reply(&raw)
}

fn read_capped(stream: &mut TcpStream, deadline: Instant) -> std::io::Result<Vec<u8>> {
    let timed_out = || {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            tr("timed out", tr("timed out", "tempo esgotado")),
        )
    };
    let mut raw = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK];
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(timed_out)?;
        stream.set_read_timeout(Some(remaining))?;
        let read = stream.read(&mut chunk)?;
        if read == 0 || raw.len() >= RESPONSE_CAP {
            return Ok(raw);
        }
        raw.extend_from_slice(&chunk[..read]);
    }
}

fn parse_reply(raw: &[u8]) -> std::io::Result<HttpReply> {
    let malformed = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            tr("invalid HTTP response", "resposta HTTP inválida"),
        )
    };
    let head_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(malformed)?;
    let head = std::str::from_utf8(&raw[..head_end]).map_err(|_| malformed())?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(malformed)?;
    Ok(HttpReply {
        status,
        body: raw[head_end + 4..].to_vec(),
    })
}

/// One GET attempt at the health URL. Behind a trait so it can be tested without network.
pub trait HealthProbe: Send + Sync {
    /// Returns the HTTP status, or the reason (without internal detail) for having no answer.
    fn get(&self, url: &LoopbackUrl, timeout: Duration) -> Result<u16, String>;
}

pub struct HttpProbe;

impl HealthProbe for HttpProbe {
    fn get(&self, url: &LoopbackUrl, timeout: Duration) -> Result<u16, String> {
        exchange(url, "GET", None, timeout)
            .map(|reply| reply.status)
            .map_err(|error| tr!("no answer ({})", "sem resposta ({})", error.kind()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn with_port_changes_only_the_port() {
        for (text, host) in [
            ("http://127.0.0.1:8080/saude", "127.0.0.1"),
            ("http://localhost/saude", "localhost"),
            ("http://[::1]:9/saude", "[::1]"),
        ] {
            let moved = LoopbackUrl::parse(text).unwrap().with_port(20001);
            assert_eq!(moved.addr.port(), 20001, "{text}");
            assert_eq!(moved.host_header, format!("{host}:20001"), "{text}");
            assert_eq!(moved.path(), "/saude", "{text}");
        }
    }

    #[test]
    fn only_loopback_hosts_parse() {
        for ok in [
            "http://127.0.0.1:8080/health",
            "http://localhost:9000",
            "http://[::1]:7000/x?y=1",
        ] {
            assert!(LoopbackUrl::parse(ok).is_ok(), "{ok}");
        }
        for bad in [
            "https://127.0.0.1/x",
            "http://example.com/health",
            "http://10.0.0.1:80/",
            "http://127.0.0.1.evil.com/",
            "http://user@127.0.0.1/",
            "http://127.0.0.1:0/",
            "http://127.0.0.1:99999/",
            "http://127.0.0.1/a b",
            "http://127.0.0.1/\r\nX: y",
            "127.0.0.1:80",
        ] {
            assert!(LoopbackUrl::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn port_and_path_defaults() {
        let url = LoopbackUrl::parse("http://localhost").unwrap();
        assert_eq!(url.addr().port(), 80);
        assert_eq!(url.path, "/");
    }

    #[test]
    fn reply_status_is_parsed() {
        let reply = parse_reply(b"HTTP/1.1 503 Service Unavailable\r\nA: b\r\n\r\nfalha").unwrap();
        assert_eq!(reply.status, 503);
        assert_eq!(reply.body, b"falha");
        assert!(parse_reply(b"lixo").is_err());
        assert!(parse_reply(b"HTTP/1.1 abc\r\n\r\n").is_err());
    }

    #[test]
    fn exchange_talks_to_a_local_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut seen = [0_u8; 512];
            let read = socket.read(&mut seen).unwrap();
            socket
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .unwrap();
            String::from_utf8_lossy(&seen[..read]).to_string()
        });
        let url = LoopbackUrl::parse(&format!("http://127.0.0.1:{port}/health")).unwrap();
        let reply = exchange(&url, "GET", None, Duration::from_secs(2)).unwrap();
        assert_eq!(reply.status, 204);
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /health HTTP/1.1\r\n"), "{request}");
    }

    #[test]
    fn closed_port_is_an_error_not_a_status() {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let url = LoopbackUrl::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        assert!(HttpProbe.get(&url, Duration::from_millis(500)).is_err());
    }
}
