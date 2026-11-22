//! Rotas de domínio no Caddy pela API admin dele (loopback). Cada app tem uma rota com `@id`
//! `hephaestus-<app>`: ligar um domínio troca a rota inteira (apaga e acrescenta), desligar a apaga.
//! O Caddy cuida do TLS; o servidor HTTP alvo (`srv0` por padrão) precisa existir na config dele.

use std::time::Duration;

use serde_json::json;

use crate::app::{AppName, Domain};
use crate::deploy::http::{LoopbackUrl, exchange};
use crate::error::CoreError;

const ROUTE_ID_PREFIX: &str = "hephaestus-";
const LOCAL_UPSTREAM_HOST: &str = "127.0.0.1";
const STATUS_OK: u16 = 200;
const STATUS_MISSING: u16 = 404;

/// Contrato com o Caddy. Atrás de trait para testar sem ele.
pub trait CaddyAdmin: Send + Sync {
    /// Idempotente: deixa uma única rota `domains → 127.0.0.1:port` para o app (o primeiro host é
    /// o principal, os demais são aliases).
    fn set_route(&self, app: &AppName, domains: &[Domain], port: u16) -> Result<(), CoreError>;
    /// Idempotente: sem rota, não é erro.
    fn remove_route(&self, app: &AppName) -> Result<(), CoreError>;
}

pub fn route_id(app: &AppName) -> String {
    format!("{ROUTE_ID_PREFIX}{app}")
}

pub fn route_json(app: &AppName, domains: &[Domain], port: u16) -> serde_json::Value {
    json!({
        "@id": route_id(app),
        "match": [{ "host": domains.iter().map(Domain::as_str).collect::<Vec<_>>() }],
        "handle": [{
            "handler": "reverse_proxy",
            "upstreams": [{ "dial": format!("{LOCAL_UPSTREAM_HOST}:{port}") }],
        }],
        "terminal": true,
    })
}

pub struct HttpCaddy {
    admin: LoopbackUrl,
    server: String,
    timeout: Duration,
}

impl HttpCaddy {
    /// `server` é o nome do servidor HTTP no Caddy: letras, dígitos, `_` e `-`.
    pub fn new(admin: LoopbackUrl, server: &str, timeout: Duration) -> Result<Self, CoreError> {
        let ok = !server.is_empty()
            && server
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        if !ok {
            return Err(CoreError::invalid(
                "nome do servidor do Caddy: letras, dígitos, _ e -",
            ));
        }
        Ok(Self {
            admin,
            server: server.to_string(),
            timeout,
        })
    }

    fn call(&self, method: &str, path: &str, body: Option<&[u8]>) -> Result<u16, CoreError> {
        exchange(&self.admin.with_path(path), method, body, self.timeout)
            .map(|reply| reply.status)
            .map_err(|error| {
                CoreError::Unavailable(format!("API admin do Caddy: {}", error.kind()))
            })
    }

    fn delete_by_id(&self, app: &AppName) -> Result<(), CoreError> {
        match self.call("DELETE", &format!("/id/{}", route_id(app)), None)? {
            STATUS_OK | STATUS_MISSING => Ok(()),
            status => Err(CoreError::Unavailable(format!(
                "API admin do Caddy recusou apagar a rota (status {status})"
            ))),
        }
    }
}

impl CaddyAdmin for HttpCaddy {
    fn set_route(&self, app: &AppName, domains: &[Domain], port: u16) -> Result<(), CoreError> {
        self.delete_by_id(app)?;
        let body = serde_json::to_vec(&route_json(app, domains, port))?;
        let path = format!("/config/apps/http/servers/{}/routes", self.server);
        match self.call("POST", &path, Some(&body))? {
            STATUS_OK => Ok(()),
            status => Err(CoreError::Unavailable(format!(
                "API admin do Caddy recusou a rota (status {status})"
            ))),
        }
    }

    fn remove_route(&self, app: &AppName) -> Result<(), CoreError> {
        self.delete_by_id(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn names() -> (AppName, Domain) {
        (
            AppName::parse("loja").unwrap(),
            Domain::parse("loja.example.com").unwrap(),
        )
    }

    #[test]
    fn route_proxies_the_host_to_the_app_port() {
        let (app, domain) = names();
        let route = route_json(&app, &[domain], 8080);
        assert_eq!(route["@id"], "hephaestus-loja");
        assert_eq!(route["match"][0]["host"][0], "loja.example.com");
        assert_eq!(route["handle"][0]["handler"], "reverse_proxy");
        assert_eq!(route["handle"][0]["upstreams"][0]["dial"], "127.0.0.1:8080");
    }

    #[test]
    fn route_matches_the_primary_and_every_alias() {
        let (app, domain) = names();
        let alias = Domain::parse("www.example.com").unwrap();
        let route = route_json(&app, &[domain, alias], 8080);
        assert_eq!(route["match"][0]["host"][0], "loja.example.com");
        assert_eq!(route["match"][0]["host"][1], "www.example.com");
    }

    #[test]
    fn server_name_is_validated() {
        let admin = LoopbackUrl::parse("http://127.0.0.1:2019").unwrap();
        for bad in ["", "a/b", "a b", "../x"] {
            assert!(HttpCaddy::new(admin.clone(), bad, Duration::from_secs(1)).is_err());
        }
        assert!(HttpCaddy::new(admin, "srv0", Duration::from_secs(1)).is_ok());
    }

    /// Lê a requisição inteira: cabeçalhos até a linha em branco e o corpo pelo Content-Length.
    fn read_request(socket: &mut std::net::TcpStream) -> String {
        let mut data = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            let read = socket.read(&mut chunk).unwrap();
            if read == 0 {
                break;
            }
            data.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&data);
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if data.len() >= end + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&data).to_string()
    }

    /// Caddy de mentira: responde a cada requisição com o status da fila e devolve o que viu.
    fn fake_caddy(statuses: Vec<u16>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for status in statuses {
                let (mut socket, _) = listener.accept().unwrap();
                seen.push(read_request(&mut socket));
                write!(socket, "HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n").unwrap();
            }
            seen
        });
        (port, handle)
    }

    #[test]
    fn set_route_replaces_then_appends() {
        let (port, server) = fake_caddy(vec![404, 200]);
        let admin = LoopbackUrl::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let caddy = HttpCaddy::new(admin, "srv0", Duration::from_secs(2)).unwrap();
        let (app, domain) = names();
        caddy.set_route(&app, &[domain], 8080).unwrap();
        let seen = server.join().unwrap();
        assert!(
            seen[0].starts_with("DELETE /id/hephaestus-loja HTTP/1.1"),
            "{}",
            seen[0]
        );
        assert!(
            seen[1].starts_with("POST /config/apps/http/servers/srv0/routes HTTP/1.1"),
            "{}",
            seen[1]
        );
        assert!(seen[1].contains("127.0.0.1:8080"));
    }

    #[test]
    fn caddy_refusal_is_unavailable() {
        let (port, server) = fake_caddy(vec![500]);
        let admin = LoopbackUrl::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let caddy = HttpCaddy::new(admin, "srv0", Duration::from_secs(2)).unwrap();
        let (app, _) = names();
        let error = caddy.remove_route(&app).unwrap_err();
        assert!(matches!(error, CoreError::Unavailable(_)), "{error:?}");
        server.join().unwrap();
    }
}
