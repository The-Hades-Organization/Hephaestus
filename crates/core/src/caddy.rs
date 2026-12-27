//! Domain routes in Caddy through its admin API (loopback). Each app has one route with `@id`
//! `hephaestus-<app>`: attaching a domain replaces the route in place (`PATCH` on the `@id`; it is
//! appended only if it does not exist), detaching deletes it. Caddy takes care of TLS; the target
//! HTTP server (`srv0` by default) must exist in its config.

use std::time::Duration;

use serde_json::json;

use crate::app::{AppName, Domain};
use crate::deploy::http::{LoopbackUrl, exchange};
use crate::error::CoreError;
use crate::headers::{ResponseHeader, caddy_handlers};
use hephaestus_api::tr;

const ROUTE_ID_PREFIX: &str = "hephaestus-";
const LOCAL_UPSTREAM_HOST: &str = "127.0.0.1";
const STATUS_OK: u16 = 200;
const STATUS_MISSING: u16 = 404;
const ACTIVE_INTERVAL: &str = "10s";
const ACTIVE_TIMEOUT: &str = "2s";
/// Without this Caddy does not try another instance when the chosen one refuses the connection.
const RETRY_TRY_DURATION: &str = "5s";
const RETRY_TRY_INTERVAL: &str = "250ms";
/// Passive check: an instance that fails `max_fails` times within `fail_duration` leaves the rotation
/// until the window passes. 502, 503 and 504 count as a failure.
const PASSIVE_FAIL_DURATION: &str = "30s";
const PASSIVE_MAX_FAILS: u32 = 3;
const PASSIVE_UNHEALTHY_STATUS: [u16; 3] = [502, 503, 504];

/// Load balancing policy between the instances (Caddy's `selection_policy`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LbPolicy {
    #[default]
    RoundRobin,
    LeastConn,
    Random,
    IpHash,
    First,
}

impl LbPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RoundRobin => "round_robin",
            Self::LeastConn => "least_conn",
            Self::Random => "random",
            Self::IpHash => "ip_hash",
            Self::First => "first",
        }
    }

    pub fn parse(text: &str) -> Result<Self, CoreError> {
        match text {
            "round_robin" => Ok(Self::RoundRobin),
            "least_conn" => Ok(Self::LeastConn),
            "random" => Ok(Self::Random),
            "ip_hash" => Ok(Self::IpHash),
            "first" => Ok(Self::First),
            _ => Err(CoreError::invalid(tr(
                "lb_policy: round_robin, least_conn, random, ip_hash or first",
                "lb_policy: round_robin, least_conn, random, ip_hash ou first",
            ))),
        }
    }
}

/// Where the route of an app sends traffic: one port per healthy instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstreams {
    pub ports: Vec<u16>,
    pub policy: LbPolicy,
    /// Path of the active health check (the one in the app's `health_url`); without it only the
    /// passive one applies.
    pub health_uri: Option<String>,
}

impl Upstreams {
    /// Route to a single instance, without load balancing.
    pub fn single(port: u16) -> Self {
        Self {
            ports: vec![port],
            policy: LbPolicy::default(),
            health_uri: None,
        }
    }
}

/// Contract with Caddy. Behind a trait so it can be tested without Caddy.
pub trait CaddyAdmin: Send + Sync {
    /// Idempotent: leaves a single route `domains → upstreams` for the app (the first host is the
    /// primary, the others are aliases). Replaces the route in place: the domain is never without a
    /// route. `headers` are the response headers per host, applied before the `reverse_proxy`.
    fn set_route(
        &self,
        app: &AppName,
        domains: &[Domain],
        upstreams: &Upstreams,
        headers: &[ResponseHeader],
    ) -> Result<(), CoreError>;
    /// Idempotent: having no route is not an error.
    fn remove_route(&self, app: &AppName) -> Result<(), CoreError>;
}

pub fn route_id(app: &AppName) -> String {
    format!("{ROUTE_ID_PREFIX}{app}")
}

pub fn route_json(
    app: &AppName,
    domains: &[Domain],
    upstreams: &Upstreams,
    headers: &[ResponseHeader],
) -> serde_json::Value {
    let dials: Vec<_> = upstreams
        .ports
        .iter()
        .map(|port| json!({ "dial": format!("{LOCAL_UPSTREAM_HOST}:{port}") }))
        .collect();
    let mut proxy = json!({ "handler": "reverse_proxy", "upstreams": dials });
    if upstreams.ports.len() > 1 {
        proxy["load_balancing"] = json!({
            "selection_policy": { "policy": upstreams.policy.as_str() },
            "try_duration": RETRY_TRY_DURATION,
            "try_interval": RETRY_TRY_INTERVAL,
        });
        proxy["health_checks"] = json!({
            "passive": {
                "fail_duration": PASSIVE_FAIL_DURATION,
                "max_fails": PASSIVE_MAX_FAILS,
                "unhealthy_status": PASSIVE_UNHEALTHY_STATUS,
            }
        });
    }
    if let (Some(uri), true) = (&upstreams.health_uri, upstreams.ports.len() > 1) {
        proxy["health_checks"]["active"] = json!({
            "uri": uri.replace('{', "%7B").replace('}', "%7D"),
            "interval": ACTIVE_INTERVAL,
            "timeout": ACTIVE_TIMEOUT,
        });
    }
    let mut handlers = caddy_handlers(headers);
    handlers.push(proxy);
    json!({
        "@id": route_id(app),
        "match": [{ "host": domains.iter().map(Domain::as_str).collect::<Vec<_>>() }],
        "handle": handlers,
        "terminal": true,
    })
}

pub struct HttpCaddy {
    admin: LoopbackUrl,
    server: String,
    timeout: Duration,
}

impl HttpCaddy {
    /// `server` is the name of the HTTP server in Caddy: letters, digits, `_` and `-`.
    pub fn new(admin: LoopbackUrl, server: &str, timeout: Duration) -> Result<Self, CoreError> {
        let ok = !server.is_empty()
            && server
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        if !ok {
            return Err(CoreError::invalid(tr(
                "Caddy server name: letters, digits, _ and -",
                "nome do servidor do Caddy: letras, dígitos, _ e -",
            )));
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
                CoreError::Unavailable(tr!(
                    "Caddy admin API: {}",
                    "API admin do Caddy: {}",
                    error.kind()
                ))
            })
    }

    fn delete_by_id(&self, app: &AppName) -> Result<(), CoreError> {
        match self.call("DELETE", &format!("/id/{}", route_id(app)), None)? {
            STATUS_OK | STATUS_MISSING => Ok(()),
            status => Err(CoreError::Unavailable(tr!(
                "the Caddy admin API refused to delete the route (status {status})",
                "API admin do Caddy recusou apagar a rota (status {status})"
            ))),
        }
    }
}

impl CaddyAdmin for HttpCaddy {
    fn set_route(
        &self,
        app: &AppName,
        domains: &[Domain],
        upstreams: &Upstreams,
        headers: &[ResponseHeader],
    ) -> Result<(), CoreError> {
        let body = serde_json::to_vec(&route_json(app, domains, upstreams, headers))?;
        // PATCH on the `@id` replaces the existing route in place; it is appended only if it does
        // not exist.
        let by_id = format!("/id/{}", route_id(app));
        let status = match self.call("PATCH", &by_id, Some(&body))? {
            STATUS_MISSING => {
                let path = format!("/config/apps/http/servers/{}/routes", self.server);
                self.call("POST", &path, Some(&body))?
            }
            status => status,
        };
        match status {
            STATUS_OK => Ok(()),
            status => Err(CoreError::Unavailable(tr!(
                "the Caddy admin API refused the route (status {status})",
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
        let route = route_json(&app, &[domain], &Upstreams::single(8080), &[]);
        assert_eq!(route["@id"], "hephaestus-loja");
        assert_eq!(route["match"][0]["host"][0], "loja.example.com");
        assert_eq!(route["handle"][0]["handler"], "reverse_proxy");
        assert_eq!(route["handle"][0]["upstreams"][0]["dial"], "127.0.0.1:8080");
    }

    #[test]
    fn route_matches_the_primary_and_every_alias() {
        let (app, domain) = names();
        let alias = Domain::parse("www.example.com").unwrap();
        let route = route_json(&app, &[domain, alias], &Upstreams::single(8080), &[]);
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

    /// Reads the whole request: headers up to the blank line and the body by Content-Length.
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

    /// Fake Caddy: answers each request with the next status of the queue and returns what it saw.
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
    fn set_route_patches_in_place_and_appends_only_when_missing() {
        let (port, server) = fake_caddy(vec![404, 200]);
        let admin = LoopbackUrl::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let caddy = HttpCaddy::new(admin, "srv0", Duration::from_secs(2)).unwrap();
        let (app, domain) = names();
        caddy
            .set_route(&app, &[domain], &Upstreams::single(8080), &[])
            .unwrap();
        let seen = server.join().unwrap();
        assert!(
            seen[0].starts_with("PATCH /id/hephaestus-loja HTTP/1.1"),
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
    fn several_instances_get_lb_policy_and_both_health_checks() {
        let (app, domain) = names();
        let upstreams = Upstreams {
            ports: vec![8080, 20_000],
            policy: LbPolicy::LeastConn,
            health_uri: Some("/saude".into()),
        };
        let route = route_json(&app, &[domain], &upstreams, &[]);
        let proxy = &route["handle"][0];
        assert_eq!(proxy["upstreams"][1]["dial"], "127.0.0.1:20000");
        assert_eq!(
            proxy["load_balancing"]["selection_policy"]["policy"],
            "least_conn"
        );
        assert_eq!(proxy["health_checks"]["active"]["uri"], "/saude");
        assert_eq!(proxy["health_checks"]["passive"]["max_fails"], 3);
    }

    #[test]
    fn braces_in_the_health_path_are_percent_encoded() {
        let (app, domain) = names();
        let upstreams = Upstreams {
            ports: vec![8080, 20_000],
            policy: LbPolicy::default(),
            health_uri: Some("/a/{b}?c={d}".into()),
        };
        let route = route_json(&app, &[domain], &upstreams, &[]);
        let uri = &route["handle"][0]["health_checks"]["active"]["uri"];
        assert_eq!(uri, "/a/%7Bb%7D?c=%7Bd%7D");
    }

    #[test]
    fn several_instances_retry_another_upstream_when_one_refuses() {
        let (app, domain) = names();
        let upstreams = Upstreams {
            ports: vec![8080, 20_000],
            policy: LbPolicy::default(),
            health_uri: None,
        };
        let route = route_json(&app, &[domain], &upstreams, &[]);
        let balancing = &route["handle"][0]["load_balancing"];
        assert_eq!(balancing["try_duration"], RETRY_TRY_DURATION);
        assert_eq!(balancing["try_interval"], RETRY_TRY_INTERVAL);
    }

    #[test]
    fn a_single_instance_route_has_no_balancing_block() {
        let (app, domain) = names();
        let route = route_json(&app, &[domain], &Upstreams::single(8080), &[]);
        assert!(route["handle"][0].get("load_balancing").is_none());
        assert!(route["handle"][0].get("health_checks").is_none());
    }

    #[test]
    fn headers_go_before_the_proxy_and_the_proxy_stays_last() {
        let (app, domain) = names();
        let rule = ResponseHeader::parse(domain.clone(), "Access-Control-Allow-Origin", Some("*"))
            .unwrap();
        let route = route_json(&app, &[domain], &Upstreams::single(8080), &[rule]);
        let handle = route["handle"].as_array().unwrap();
        assert_eq!(handle.len(), 2);
        assert_eq!(handle[0]["handler"], "subroute");
        assert_eq!(
            handle[0]["routes"][0]["handle"][0]["response"]["set"]["access-control-allow-origin"]
                [0],
            "*"
        );
        assert_eq!(handle[1]["handler"], "reverse_proxy");
        assert_eq!(route["terminal"], true);
    }

    #[test]
    fn unknown_lb_policy_is_refused() {
        assert_eq!(LbPolicy::parse("least_conn").unwrap(), LbPolicy::LeastConn);
        assert!(LbPolicy::parse("sticky").is_err());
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
