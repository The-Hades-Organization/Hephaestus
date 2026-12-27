//! Cliente HTTPS da fonte de releases do GitHub (a implementação real de `ReleaseSource`).
//!
//! Regras de saída: só os hosts da lista, redirecionamento seguido à mão (o token vai só ao host da
//! API, nunca ao de armazenamento), timeout em toda chamada, teto de bytes no download e nenhum
//! segredo em mensagem de erro ou log.

use std::io::{Read, Write};
use std::time::Duration;

use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use hephaestus_core::CoreError;
use hephaestus_core::deploy::github::{
    ALLOWED_HOSTS, GithubSource, LATEST, ReleaseSource, RemoteAsset, RemoteRelease,
};
use serde::Deserialize;
use ureq::Agent;

pub const DEFAULT_API_BASE: &str = "https://api.github.com";
/// Teto da resposta JSON da API (uma página de releases com muitos assets cabe folgado).
const JSON_MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;
const USER_AGENT: &str = concat!("hephaestus/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub api: Duration,
    pub download: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            api: Duration::from_secs(15),
            download: Duration::from_secs(300),
        }
    }
}

pub struct HttpsReleaseSource {
    api_agent: Agent,
    download_agent: Agent,
    base: String,
    /// Hosts para onde um redirecionamento pode ir.
    allowed: Vec<String>,
    /// Só os testes aceitam `http`.
    plain_http: bool,
}

fn agent(timeout: Duration) -> Agent {
    Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .user_agent(USER_AGENT)
        .build()
        .into()
}

impl HttpsReleaseSource {
    pub fn new(timeouts: Timeouts) -> Self {
        Self {
            api_agent: agent(timeouts.api),
            download_agent: agent(timeouts.download),
            base: DEFAULT_API_BASE.to_string(),
            allowed: ALLOWED_HOSTS.iter().map(ToString::to_string).collect(),
            plain_http: false,
        }
    }

    /// Aponta para um servidor falso local, só em teste.
    #[cfg(test)]
    fn for_test(base: &str, timeouts: Timeouts) -> Self {
        let mut source = Self::new(timeouts);
        source.base = base.to_string();
        source.allowed = vec!["127.0.0.1".to_string()];
        source.plain_http = true;
        source
    }

    fn base_host(&self) -> String {
        host_of(&self.base).unwrap_or_default()
    }

    fn scheme_ok(&self, url: &str) -> bool {
        url.starts_with("https://") || (self.plain_http && url.starts_with("http://"))
    }

    /// GET que segue redirecionamentos só para hosts permitidos. O token acompanha apenas pedidos
    /// ao host da API. Devolve a resposta final já com status 2xx.
    fn get(
        &self,
        agent: &Agent,
        source: &GithubSource,
        url: &str,
        accept: &str,
    ) -> Result<ureq::http::Response<ureq::Body>, CoreError> {
        let api_host = self.base_host();
        let mut url = url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            let host = host_of(&url)
                .ok_or_else(|| upstream(tr("invalid address", "endereço inválido")))?;
            if !self.scheme_ok(&url) || !self.allowed.contains(&host) {
                return Err(upstream(tr(
                    "download host not allowed",
                    "host de download não permitido",
                )));
            }
            let mut request = agent.get(&url).header("Accept", accept);
            if host == api_host {
                request = request.header("X-GitHub-Api-Version", "2022-11-28");
                if let Some(token) = &source.token {
                    request = request.header("Authorization", format!("Bearer {}", token.expose()));
                }
            }
            let response = request.call().map_err(|error| {
                // O texto do erro de transporte não carrega cabeçalhos; ainda assim só a classe sai.
                tracing::warn!(error = %error, "network failure talking to the release source");
                upstream(tr(
                    "network failure with the release source",
                    "falha de rede com a fonte de releases",
                ))
            })?;
            let status = response.status().as_u16();
            match status {
                200..=299 => return Ok(response),
                301 | 302 | 303 | 307 | 308 => {
                    let location = response
                        .headers()
                        .get("location")
                        .and_then(|value| value.to_str().ok())
                        .ok_or_else(|| {
                            upstream(tr(
                                "redirect without a destination",
                                "redirecionamento sem destino",
                            ))
                        })?;
                    url = location.to_string();
                }
                404 => {
                    return Err(CoreError::source(
                        ErrorCode::ReleaseNotFound,
                        tr(
                            "release or repository not found",
                            "release ou repositório não encontrado",
                        ),
                    ));
                }
                401 | 403 => {
                    return Err(upstream(tr(
                        "the source refused the credential",
                        "a fonte recusou a credencial",
                    )));
                }
                429 => {
                    return Err(upstream(tr(
                        "request limit of the source reached",
                        "limite de requisições da fonte atingido",
                    )));
                }
                _ => {
                    return Err(upstream(tr!(
                        "the source answered {status}",
                        "a fonte respondeu {status}"
                    )));
                }
            }
        }
        Err(upstream(tr(
            "too many redirects",
            "redirecionamentos demais",
        )))
    }

    fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        source: &GithubSource,
        path: &str,
    ) -> Result<T, CoreError> {
        let url = format!("{}{path}", self.base);
        let response = self.get(&self.api_agent, source, &url, "application/vnd.github+json")?;
        let mut body = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(JSON_MAX_BYTES + 1)
            .read_to_end(&mut body)
            .map_err(|_| {
                upstream(tr(
                    "response from the source interrupted",
                    "resposta da fonte interrompida",
                ))
            })?;
        if body.len() as u64 > JSON_MAX_BYTES {
            return Err(upstream(tr(
                "response from the source too large",
                "resposta da fonte grande demais",
            )));
        }
        serde_json::from_slice(&body).map_err(|_| {
            upstream(tr(
                "malformed response from the source",
                "resposta da fonte malformada",
            ))
        })
    }
}

fn upstream(message: impl Into<String>) -> CoreError {
    CoreError::source(ErrorCode::UpstreamUnavailable, message)
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }
    let host = authority.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    size: u64,
    url: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

impl ApiRelease {
    fn into_remote(self) -> RemoteRelease {
        RemoteRelease {
            tag: self.tag_name,
            published_at: self.published_at,
            prerelease: self.prerelease,
            assets: self
                .assets
                .into_iter()
                .map(|asset| RemoteAsset {
                    name: asset.name,
                    size: asset.size,
                    url: asset.url,
                })
                .collect(),
        }
    }
}

impl ReleaseSource for HttpsReleaseSource {
    fn list(&self, source: &GithubSource, limit: usize) -> Result<Vec<RemoteRelease>, CoreError> {
        let path = format!("/repos/{}/releases?per_page={limit}", source.repo);
        let releases: Vec<ApiRelease> = self.get_json(source, &path)?;
        Ok(releases
            .into_iter()
            .filter(|release| !release.draft)
            .take(limit)
            .map(ApiRelease::into_remote)
            .collect())
    }

    fn resolve(&self, source: &GithubSource, tag: &str) -> Result<RemoteRelease, CoreError> {
        let path = if tag == LATEST {
            format!("/repos/{}/releases/latest", source.repo)
        } else {
            format!("/repos/{}/releases/tags/{tag}", source.repo)
        };
        let release: ApiRelease = self.get_json(source, &path)?;
        if release.draft {
            return Err(CoreError::source(
                ErrorCode::ReleaseNotFound,
                tr("the release is still a draft", "release ainda é rascunho"),
            ));
        }
        Ok(release.into_remote())
    }

    fn download(
        &self,
        source: &GithubSource,
        asset: &RemoteAsset,
        max_bytes: u64,
        sink: &mut dyn Write,
    ) -> Result<(), CoreError> {
        let response = self.get(
            &self.download_agent,
            source,
            &asset.url,
            "application/octet-stream",
        )?;
        let mut reader = response.into_body().into_reader();
        let mut buffer = [0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            let read = reader
                .read(&mut buffer)
                .map_err(|_| upstream(tr("download interrupted", "download interrompido")))?;
            if read == 0 {
                return Ok(());
            }
            total += read as u64;
            if total > max_bytes {
                return Err(CoreError::source(
                    ErrorCode::PayloadTooLarge,
                    tr(
                        "asset larger than the release limit",
                        "asset maior que o teto de release",
                    ),
                ));
            }
            sink.write_all(&buffer[..read]).map_err(|error| {
                CoreError::Internal(tr!(
                    "writing the download: {error}",
                    "gravação do download: {error}"
                ))
            })?;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use hephaestus_core::deploy::github::Secret;

    use super::*;

    /// Caminho, cabeçalho `Authorization` (se veio) de cada pedido recebido.
    type Seen = Vec<(String, Option<String>)>;
    /// Caminho, status, cabeçalhos e corpo da resposta.
    type Route = (&'static str, u16, Vec<(&'static str, String)>, Vec<u8>);

    /// Servidor falso: responde por caminho e guarda o cabeçalho `Authorization` de cada pedido.
    struct Fake {
        port: u16,
        auth_seen: Arc<Mutex<Seen>>,
    }

    fn serve(routes: Vec<Route>) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let auth_seen = Arc::new(Mutex::new(Vec::new()));
        let seen = auth_seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                let mut auth = None;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("authorization:")
                    {
                        auth = Some(value.trim().to_string());
                    }
                }
                seen.lock().unwrap().push((path.clone(), auth));
                let found = routes.iter().find(|(p, ..)| *p == path);
                let (status, headers, body) = match found {
                    Some((_, status, headers, body)) => (*status, headers.clone(), body.clone()),
                    None => (404, Vec::new(), Vec::new()),
                };
                let mut head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (key, value) in headers {
                    head.push_str(&format!("{key}: {value}\r\n"));
                }
                head.push_str("\r\n");
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        Fake { port, auth_seen }
    }

    fn github(token: bool) -> GithubSource {
        let mut source = GithubSource::new("acme/loja", "loja-{tag}-{arch}", None).unwrap();
        if token {
            source.token = Some(Secret::new("tok-secreto".to_string()));
        }
        source
    }

    fn client(fake: &Fake) -> HttpsReleaseSource {
        HttpsReleaseSource::for_test(
            &format!("http://127.0.0.1:{}", fake.port),
            Timeouts {
                api: Duration::from_secs(5),
                download: Duration::from_secs(5),
            },
        )
    }

    fn release_json() -> Vec<u8> {
        br#"{"tag_name":"v1.0.0","published_at":"2026-11-01T10:00:00Z","prerelease":false,
"draft":false,"assets":[{"name":"loja-v1.0.0-x86_64","size":4,
"url":"http://127.0.0.1:1/asset"}]}"#
            .to_vec()
    }

    #[test]
    fn resolves_a_release_and_sends_the_token_to_the_api() {
        let fake = serve(vec![(
            "/repos/acme/loja/releases/latest",
            200,
            vec![("Content-Type", "application/json".to_string())],
            release_json(),
        )]);
        let release = client(&fake).resolve(&github(true), LATEST).unwrap();
        assert_eq!(release.tag, "v1.0.0");
        assert_eq!(release.assets[0].name, "loja-v1.0.0-x86_64");
        let seen = fake.auth_seen.lock().unwrap();
        assert_eq!(seen[0].1.as_deref(), Some("bearer tok-secreto"));
    }

    #[test]
    fn a_missing_release_is_not_found_and_a_server_error_is_upstream() {
        let fake = serve(vec![(
            "/repos/acme/loja/releases/tags/v2.0.0",
            500,
            vec![],
            vec![],
        )]);
        let client = client(&fake);
        let missing = client.resolve(&github(false), "v9.9.9").unwrap_err();
        assert_eq!(missing.code(), ErrorCode::ReleaseNotFound);
        let broken = client.resolve(&github(false), "v2.0.0").unwrap_err();
        assert_eq!(broken.code(), ErrorCode::UpstreamUnavailable);
    }

    #[test]
    fn the_download_stops_at_the_ceiling() {
        let fake = serve(vec![("/asset", 200, vec![], vec![7u8; 100])]);
        let asset = RemoteAsset {
            name: "x".into(),
            size: 100,
            url: format!("http://127.0.0.1:{}/asset", fake.port),
        };
        let mut sink = Vec::new();
        client(&fake)
            .download(&github(false), &asset, 100, &mut sink)
            .unwrap();
        assert_eq!(sink.len(), 100);
        let mut sink = Vec::new();
        let error = client(&fake)
            .download(&github(false), &asset, 99, &mut sink)
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::PayloadTooLarge);
    }

    #[test]
    fn a_redirect_to_a_foreign_host_is_refused() {
        let fake = serve(vec![(
            "/asset",
            302,
            vec![("Location", "https://evil.example.com/x".to_string())],
            vec![],
        )]);
        let asset = RemoteAsset {
            name: "x".into(),
            size: 1,
            url: format!("http://127.0.0.1:{}/asset", fake.port),
        };
        let error = client(&fake)
            .download(&github(true), &asset, 10, &mut Vec::new())
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::UpstreamUnavailable);
    }

    #[test]
    fn plain_http_is_refused_outside_tests() {
        let source = HttpsReleaseSource::new(Timeouts::default());
        assert!(!source.scheme_ok("http://api.github.com/x"));
        assert!(source.scheme_ok("https://api.github.com/x"));
    }

    #[test]
    fn hosts_are_read_without_userinfo_tricks() {
        assert_eq!(
            host_of("https://api.github.com/a").as_deref(),
            Some("api.github.com")
        );
        assert_eq!(
            host_of("https://api.github.com:443/a").as_deref(),
            Some("api.github.com")
        );
        assert_eq!(host_of("https://api.github.com@evil.com/a"), None);
    }
}
