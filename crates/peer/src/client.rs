//! The client of a peer: JSON GET and POST/PUT/DELETE at `{url}/peer{path}`.
//!
//! Rules: no redirects, explicit global timeout, read cap, the token only in the `Authorization`
//! header and never in an error, log or `Debug`.

use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::Instant;

use hephaestus_api::tr;
use hephaestus_api::{DaemonStatus, ErrorBody};
use serde::Serialize;
use serde::de::DeserializeOwned;
use ureq::Agent;
use ureq::tls::{Certificate, RootCerts, TlsConfig, parse_pem};

use crate::config::PeerConfig;
use crate::error::PeerError;
use crate::{ORIGIN_USER_HEADER, PEER_PREFIX};

/// Cap of the response body read from a peer.
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
/// Cap of the token file and of the certificate file.
const MAX_SECRET_FILE: u64 = 64 * 1024;
const USER_AGENT: &str = concat!("hephaestus-peer/", env!("CARGO_PKG_VERSION"));

/// Token in memory: no `Debug`, no `Display`.
struct Secret(String);

/// State of a peer for the Fleet and for `peers status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeerStatus {
    pub name: String,
    pub reachable: bool,
    /// Time of the probe call, in milliseconds (also when it failed).
    pub latency_ms: u64,
    pub version: Option<String>,
    /// Short error, without secrets, when not reachable.
    pub error: Option<String>,
}

pub struct PeerClient {
    name: String,
    base: String,
    token: Secret,
    origin_user: String,
    agent: Agent,
}

impl std::fmt::Debug for PeerClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerClient")
            .field("name", &self.name)
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl PeerClient {
    /// Reads the token and the pinned certificate, and builds the agent. `origin_user` is the user
    /// of the panel (or of the CLI) who acts; it goes in the origin header for the peer's trail.
    pub fn new(config: &PeerConfig, origin_user: &str) -> Result<Self, PeerError> {
        config.validate()?;
        let token = read_token(&config.token_file, &config.name)?;
        let mut builder = Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(config.timeout()))
            .user_agent(USER_AGENT);
        if let Some(ca_file) = &config.ca_file {
            builder = builder.tls_config(pinned_tls(ca_file, &config.name)?);
        }
        Ok(Self {
            name: config.name.clone(),
            base: config.url.trim_end_matches('/').to_string(),
            token: Secret(token),
            origin_user: origin_user.to_string(),
            agent: builder.build().into(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// `path` starts with `/v1/...`; the call goes to `/peer/v1/...`.
    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, PeerError> {
        let request = self.agent.get(self.url(path)?);
        let response = self.decorate(request).call().map_err(transport)?;
        finish(response)
    }

    pub fn post<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, PeerError> {
        self.send_json(self.agent.post(self.url(path)?), body)
    }

    pub fn put<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, PeerError> {
        self.send_json(self.agent.put(self.url(path)?), body)
    }

    pub fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, PeerError> {
        let request = self.agent.delete(self.url(path)?);
        let response = self.decorate(request).call().map_err(transport)?;
        finish(response)
    }

    /// Probes the peer through the daemon state. Never returns `Err`: the error becomes the state
    /// column.
    pub fn probe(&self) -> PeerStatus {
        let started = Instant::now();
        let result: Result<DaemonStatus, PeerError> = self.get("/v1/daemon");
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match result {
            Ok(status) => PeerStatus {
                name: self.name.clone(),
                reachable: true,
                latency_ms,
                version: Some(status.version),
                error: None,
            },
            Err(error) => PeerStatus {
                name: self.name.clone(),
                reachable: false,
                latency_ms,
                version: None,
                error: Some(error.short()),
            },
        }
    }

    fn url(&self, path: &str) -> Result<String, PeerError> {
        if !path.starts_with("/v1/") {
            return Err(PeerError::Protocol(
                tr("path outside /v1", "caminho fora de /v1").into(),
            ));
        }
        Ok(format!("{}{PEER_PREFIX}{path}", self.base))
    }

    fn decorate<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        request
            .header("Authorization", format!("Bearer {}", self.token.0))
            .header(ORIGIN_USER_HEADER, &self.origin_user)
            .header("Accept", "application/json")
    }

    fn send_json<B: Serialize, T: DeserializeOwned>(
        &self,
        request: ureq::RequestBuilder<ureq::typestate::WithBody>,
        body: &B,
    ) -> Result<T, PeerError> {
        let bytes = serde_json::to_vec(body).map_err(|error| {
            PeerError::Protocol(tr!("invalid body: {error}", "corpo inválido: {error}"))
        })?;
        let response = self
            .decorate(request)
            .header("Content-Type", "application/json")
            .send(&bytes[..])
            .map_err(transport)?;
        finish(response)
    }
}

fn finish<T: DeserializeOwned>(response: ureq::http::Response<ureq::Body>) -> Result<T, PeerError> {
    let status = response.status().as_u16();
    let mut raw = Vec::new();
    response
        .into_body()
        .into_with_config()
        .limit(MAX_RESPONSE_BYTES)
        .reader()
        .read_to_end(&mut raw)
        .map_err(|error| {
            PeerError::Protocol(tr!(
                "reading the response: {error}",
                "leitura da resposta: {error}"
            ))
        })?;
    if (200..300).contains(&status) {
        // An empty body (204) becomes `null` for types such as `()`.
        let raw = if raw.is_empty() {
            b"null".to_vec()
        } else {
            raw
        };
        return serde_json::from_slice(&raw).map_err(|error| {
            PeerError::Protocol(tr!("unexpected JSON: {error}", "JSON inesperado: {error}"))
        });
    }
    Err(match serde_json::from_slice::<ErrorBody>(&raw) {
        Ok(body) => PeerError::Api {
            status,
            code: Some(body.code),
            message: body.message,
        },
        Err(_) => PeerError::Api {
            status,
            code: None,
            message: tr!("the peer answered {status}", "o par respondeu {status}"),
        },
    })
}

/// Classifies the transport error without carrying the URL or headers.
fn transport(error: ureq::Error) -> PeerError {
    match error {
        ureq::Error::Timeout(_) => PeerError::Timeout,
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => PeerError::Unreachable(
            tr(
                "TLS failure (the peer's certificate does not match)",
                "falha TLS (certificado do par não confere)",
            )
            .into(),
        ),
        ureq::Error::Io(_) | ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => {
            PeerError::Unreachable(
                tr(
                    "connection refused or host not found",
                    "conexão recusada ou host não encontrado",
                )
                .into(),
            )
        }
        ureq::Error::BodyExceedsLimit(_) => {
            PeerError::Protocol(tr("response over the limit", "resposta acima do teto").into())
        }
        _ => PeerError::Unreachable(tr("network failure", "falha de rede").into()),
    }
}

fn read_token(path: &Path, peer: &str) -> Result<String, PeerError> {
    let bad = |why: &str| PeerError::Config(format!("{peer}: token_file {why}"));
    let meta =
        std::fs::metadata(path).map_err(|_| bad(tr("could not be read", "não pôde ser lido")))?;
    if !meta.is_file() || meta.len() > MAX_SECRET_FILE {
        return Err(bad(tr("is not a small file", "não é um arquivo pequeno")));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(bad(tr("must have mode 0600", "precisa ter modo 0600")));
    }
    // The uid comes from the syscall, not from `/proc`: without `/proc` the check still holds
    // (fails closed, not open).
    let own = rustix::process::geteuid().as_raw();
    if meta.uid() != own && meta.uid() != 0 {
        return Err(bad(tr(
            "must belong to the process owner or to root",
            "precisa ser do dono do processo ou do root",
        )));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|_| bad(tr("could not be read", "não pôde ser lido")))?;
    let token = text.trim();
    if token.is_empty() || token.contains(['\n', '\r', ' ']) {
        return Err(bad(tr("is empty or malformed", "está vazio ou malformado")));
    }
    Ok(token.to_string())
}

fn pinned_tls(path: &Path, peer: &str) -> Result<TlsConfig, PeerError> {
    let bad = |why: &str| PeerError::Config(format!("{peer}: ca_file {why}"));
    let meta =
        std::fs::metadata(path).map_err(|_| bad(tr("could not be read", "não pôde ser lido")))?;
    if !meta.is_file() || meta.len() > MAX_SECRET_FILE {
        return Err(bad(tr("is not a small file", "não é um arquivo pequeno")));
    }
    let pem = std::fs::read(path).map_err(|_| bad(tr("could not be read", "não pôde ser lido")))?;
    let mut certs: Vec<Certificate<'static>> = Vec::new();
    for item in parse_pem(&pem) {
        if let Ok(ureq::tls::PemItem::Certificate(cert)) = item {
            certs.push(cert);
        }
    }
    if certs.is_empty() {
        return Err(bad(tr("has no PEM certificate", "não tem certificado PEM")));
    }
    Ok(TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&certs))
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// Fake peer: serves one connection, returns `status`/`body` and hands over the request it
    /// read.
    fn fake_peer(status: &str, body: &str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let reply = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            stream.write_all(reply.as_bytes()).unwrap();
            head
        });
        (url, handle)
    }

    fn config(dir: &Path, url: &str, mode: u32) -> PeerConfig {
        let token_file = dir.join("peer.token");
        std::fs::write(&token_file, "segredo-do-par\n").unwrap();
        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(mode)).unwrap();
        PeerConfig {
            name: "b".into(),
            url: url.into(),
            token_file,
            timeout_secs: 2,
            ca_file: None,
        }
    }

    fn tmp(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hephaestus-peer-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn probe_reports_version_and_sends_credentials() {
        let body = r#"{"version":"9.9.9","pid":1,"started_at":"2026-01-01T00:00:00Z","uptime_secs":5,"peak_warning":false,"range":"1h","step_secs":60,"points":[]}"#;
        let (url, handle) = fake_peer("200 OK", body);
        let dir = tmp("ok");
        let client = PeerClient::new(&config(&dir, &url, 0o600), "ana").unwrap();
        let status = client.probe();
        assert!(status.reachable, "{status:?}");
        assert_eq!(status.version.as_deref(), Some("9.9.9"));
        let head = handle.join().unwrap().to_lowercase();
        assert!(head.starts_with("get /peer/v1/daemon "), "{head}");
        assert!(head.contains("authorization: bearer segredo-do-par"));
        assert!(head.contains("x-hephaestus-origin-user: ana"));
    }

    #[test]
    fn api_error_keeps_the_stable_code() {
        let (url, handle) = fake_peer(
            "403 Forbidden",
            r#"{"code":"forbidden","message":"sem permissão"}"#,
        );
        let dir = tmp("forbidden");
        let client = PeerClient::new(&config(&dir, &url, 0o600), "ana").unwrap();
        let error = client.get::<DaemonStatus>("/v1/daemon").unwrap_err();
        handle.join().unwrap();
        assert!(error.is_forbidden(), "{error:?}");
    }

    #[test]
    fn answers_of_a_newer_peer_are_still_read() {
        let (url, handle) = fake_peer(
            "409 Conflict",
            r#"{"code":"from_the_future","message":"wait for the other deploy","extra":1}"#,
        );
        let dir = tmp("newer");
        let client = PeerClient::new(&config(&dir, &url, 0o600), "ana").unwrap();
        let error = client.get::<DaemonStatus>("/v1/daemon").unwrap_err();
        handle.join().unwrap();
        assert!(
            matches!(&error, PeerError::Api { status: 409, message, .. }
                if message == "wait for the other deploy"),
            "{error:?}"
        );
        let (url, handle) = fake_peer(
            "200 OK",
            r#"{"events":[{"id":1,"app":"shop","kind":"from_the_future","at":"2026-01-01T00:00:00Z"}]}"#,
        );
        let client = PeerClient::new(&config(&dir, &url, 0o600), "ana").unwrap();
        let page = client
            .get::<hephaestus_api::EventPage>("/v1/events")
            .unwrap();
        handle.join().unwrap();
        assert_eq!(page.events[0].kind, hephaestus_api::EventKind::Unknown);
    }

    #[test]
    fn redirects_are_not_followed() {
        let (url, handle) = fake_peer("302 Found", "{}");
        let dir = tmp("redirect");
        let client = PeerClient::new(&config(&dir, &url, 0o600), "ana").unwrap();
        let error = client.get::<DaemonStatus>("/v1/daemon").unwrap_err();
        handle.join().unwrap();
        assert!(
            matches!(error, PeerError::Api { status: 302, .. }),
            "{error:?}"
        );
    }

    #[test]
    fn unreachable_peer_becomes_a_short_status_without_the_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let dir = tmp("down");
        let client = PeerClient::new(&config(&dir, &url, 0o600), "ana").unwrap();
        let status = client.probe();
        assert!(!status.reachable);
        let error = status.error.unwrap();
        assert!(
            !error.contains("segredo-do-par") && error.len() <= 80,
            "{error}"
        );
    }

    #[test]
    fn token_file_must_be_private() {
        let dir = tmp("mode");
        let error = PeerClient::new(&config(&dir, "http://127.0.0.1:1", 0o644), "ana").unwrap_err();
        assert!(matches!(error, PeerError::Config(_)), "{error:?}");
    }

    #[test]
    fn path_outside_v1_is_refused() {
        let dir = tmp("path");
        let client = PeerClient::new(&config(&dir, "http://127.0.0.1:1", 0o600), "ana").unwrap();
        assert!(client.get::<DaemonStatus>("/admin").is_err());
    }
}
