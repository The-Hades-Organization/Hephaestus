//! The peer route (`/peer/v1`): peer token, role coming from the token, actor in the trail, body
//! cap and rate limit. No network: `tower::oneshot` over an in-memory `Manager`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use hephaestus_core::app::LinuxUser;
use hephaestus_core::host::UserProvisioner;
use hephaestus_core::layout::AppsRoot;
use hephaestus_core::manager::{Manager, ManagerDeps};
use hephaestus_core::store::Db;
use hephaestus_core::systemd::{ResourceUsage, ServiceManager, UnitStatus};
use hephaestus_core::{Clock, CoreError};
use hephaestus_daemon::auth::{
    Authenticator, PeerUid, TokenKind, TokenTable, UnixAuth, sha256_hex,
};
use hephaestus_daemon::config::{PeerRoleConfig, TokenConfig};
use hephaestus_daemon::peer::PeerTable;
use hephaestus_daemon::router::{self, Limits};
use hephaestus_daemon::state::AppState;
use serde_json::{Value, json};
use tower::ServiceExt;

const READ_CAP: usize = 1024 * 1024;
const PEER_BODY_CAP: usize = 1024;
const ROOT_UID: u32 = 0;

#[derive(Default)]
struct FakeServices {
    active: Mutex<HashMap<String, bool>>,
}

impl ServiceManager for FakeServices {
    fn install_unit(&self, _unit: &str, _contents: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn start(&self, unit: &str) -> Result<(), CoreError> {
        self.active.lock().unwrap().insert(unit.to_string(), true);
        Ok(())
    }
    fn stop(&self, unit: &str) -> Result<(), CoreError> {
        self.active.lock().unwrap().insert(unit.to_string(), false);
        Ok(())
    }
    fn restart(&self, unit: &str) -> Result<(), CoreError> {
        self.start(unit)
    }
    fn status(&self, unit: &str) -> Result<UnitStatus, CoreError> {
        let active = self.active.lock().unwrap().get(unit).copied() == Some(true);
        Ok(UnitStatus {
            load_state: "loaded".into(),
            active_state: if active { "active" } else { "inactive" }.into(),
            sub_state: String::new(),
        })
    }
    fn usage(&self, _unit: &str) -> ResourceUsage {
        ResourceUsage::default()
    }
}

struct FakeUsers;

impl UserProvisioner for FakeUsers {
    fn ensure_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
        Ok(())
    }
}

fn token(name: &str, kind: TokenKind, secret: &str, role: Option<PeerRoleConfig>) -> TokenConfig {
    TokenConfig {
        name: name.to_string(),
        kind,
        sha256: sha256_hex(secret),
        role,
    }
}

struct Harness {
    unix: Router,
    http: Router,
    dir: PathBuf,
}

impl Drop for Harness {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn harness(rate: u32, with_peers: bool) -> Harness {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hph-peer-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let passwd = dir.join("passwd");
    std::fs::write(&passwd, "root:x:0:0::/root:/bin/sh\n").unwrap();
    let clock: Clock = Arc::new(|| 1_700_000_000_000);
    let manager = Manager::new(ManagerDeps {
        db: Db::open_in_memory(&clock).unwrap(),
        clock,
        apps_root: AppsRoot::open(&dir.join("apps")).unwrap(),
        services: Arc::new(FakeServices::default()),
        users: Arc::new(FakeUsers),
        reserved_ports: vec![8787],
    })
    .unwrap();
    let state = AppState::new(manager);
    let limits = Limits {
        request_timeout: Duration::from_secs(5),
        deploy_request_timeout: Duration::from_secs(5),
        max_body_bytes: 1024 * 1024,
    };
    let unix = router::build(
        state.clone(),
        Authenticator::Unix(Arc::new(UnixAuth {
            allowed_uids: vec![ROOT_UID],
            passwd_file: passwd,
        })),
        limits,
    );
    let tokens = [
        token("par-leitor", TokenKind::Peer, "segredo-leitor", None),
        token(
            "par-operador",
            TokenKind::Peer,
            "segredo-operador",
            Some(PeerRoleConfig::Operator),
        ),
        token("ci", TokenKind::Mcp, "segredo-mcp", None),
    ];
    let peers = with_peers.then(|| router::PeerRoute {
        tokens: Arc::new(PeerTable::from_config(&tokens)),
        rate_per_minute: rate,
        max_body_bytes: PEER_BODY_CAP,
    });
    let http = router::build_with_peers(
        state,
        Authenticator::Http(Arc::new(TokenTable::from_config(&tokens))),
        limits,
        peers,
    );
    Harness { unix, http, dir }
}

struct Reply {
    status: StatusCode,
    body: Value,
    retry_after: Option<String>,
}

async fn send(router: &Router, request: Request<Body>) -> Reply {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = to_bytes(response.into_body(), READ_CAP).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Reply {
        status,
        body,
        retry_after,
    }
}

/// Peer call: token and origin user (`None` omits the header).
async fn peer(
    h: &Harness,
    method: Method,
    path: &str,
    secret: &str,
    user: Option<&str>,
    body: Vec<u8>,
) -> Reply {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {secret}"));
    if let Some(user) = user {
        builder = builder.header("x-hephaestus-origin-user", user);
    }
    send(&h.http, builder.body(Body::from(body)).unwrap()).await
}

async fn root_call(h: &Harness, method: Method, path: &str, body: Option<Value>) -> Reply {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(
            body.map(|b| serde_json::to_vec(&b).unwrap())
                .unwrap_or_default(),
        ))
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(PeerUid(Some(ROOT_UID))));
    send(&h.unix, request).await
}

async fn create_app(h: &Harness) {
    let reply = root_call(
        h,
        Method::POST,
        "/v1/apps",
        Some(json!({"name":"loja","port":9101,"memory_max_mb":64,"cpu_quota_percent":50})),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
}

#[tokio::test]
async fn reader_peer_reads_apps_through_the_peer_route() {
    let h = harness(100, true);
    create_app(&h).await;
    let reply = peer(
        &h,
        Method::GET,
        "/peer/v1/apps",
        "segredo-leitor",
        Some("alice"),
        vec![],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["apps"][0]["name"], "loja");
}

#[tokio::test]
async fn the_peer_route_refuses_what_it_does_not_know_and_takes_an_empty_object() {
    let h = harness(100, true);
    create_app(&h).await;
    for (method, path, body) in [
        (Method::GET, "/peer/v1/apps?made_up=1", ""),
        (Method::GET, "/peer/v1/daemon?made_up=1", ""),
        (
            Method::POST,
            "/peer/v1/apps/loja/restart",
            r#"{"made_up":1}"#,
        ),
        (Method::POST, "/peer/v1/apps/loja/scale", r#"{"made_up":1}"#),
    ] {
        let reply = peer(
            &h,
            method,
            path,
            "segredo-operador",
            Some("alice"),
            body.into(),
        )
        .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
        let message = reply.body["message"].as_str().unwrap();
        assert!(message.contains("`made_up`"), "{path}: {message}");
    }
    let path = "/peer/v1/apps/loja/restart";
    let empty = b"{}".to_vec();
    let reply = peer(
        &h,
        Method::POST,
        path,
        "segredo-operador",
        Some("alice"),
        empty,
    )
    .await;
    assert_ne!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
}

#[tokio::test]
async fn reader_peer_cannot_act_but_operator_peer_can_and_the_trail_names_origin() {
    let h = harness(100, true);
    create_app(&h).await;
    let denied = peer(
        &h,
        Method::POST,
        "/peer/v1/apps/loja/stop",
        "segredo-leitor",
        Some("alice"),
        vec![],
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(denied.body["code"], "forbidden");
    let done = peer(
        &h,
        Method::POST,
        "/peer/v1/apps/loja/stop",
        "segredo-operador",
        Some("alice"),
        vec![],
    )
    .await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    let trail = root_call(&h, Method::GET, "/v1/audit", None).await;
    let text = trail.body.to_string();
    assert!(text.contains("peer:par-operador/alice"), "{text}");
}

#[tokio::test]
async fn peer_is_never_admin_even_asking_for_grants() {
    let h = harness(100, true);
    let reply = peer(
        &h,
        Method::GET,
        "/peer/v1/grants",
        "segredo-operador",
        Some("alice"),
        vec![],
    )
    .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn missing_or_malformed_origin_user_is_unauthorized() {
    let h = harness(100, true);
    for user in [None, Some(""), Some("a/b"), Some("a b")] {
        let reply = peer(
            &h,
            Method::GET,
            "/peer/v1/apps",
            "segredo-leitor",
            user,
            vec![],
        )
        .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{user:?}");
    }
}

#[tokio::test]
async fn panel_and_mcp_tokens_do_not_open_the_peer_route_and_peer_tokens_do_not_open_v1() {
    let h = harness(100, true);
    let mcp = peer(
        &h,
        Method::GET,
        "/peer/v1/apps",
        "segredo-mcp",
        Some("x"),
        vec![],
    )
    .await;
    assert_eq!(mcp.status, StatusCode::UNAUTHORIZED);
    let v1 = peer(
        &h,
        Method::GET,
        "/v1/apps",
        "segredo-leitor",
        Some("x"),
        vec![],
    )
    .await;
    assert_eq!(v1.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_peer_tokens_the_route_does_not_exist() {
    let h = harness(100, false);
    let reply = peer(
        &h,
        Method::GET,
        "/peer/v1/apps",
        "segredo-leitor",
        Some("x"),
        vec![],
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn peer_route_rate_limits_with_retry_after() {
    let h = harness(2, true);
    for _ in 0..2 {
        let ok = peer(
            &h,
            Method::GET,
            "/peer/v1/apps",
            "segredo-leitor",
            Some("x"),
            vec![],
        )
        .await;
        assert_eq!(ok.status, StatusCode::OK);
    }
    let limited = peer(
        &h,
        Method::GET,
        "/peer/v1/apps",
        "segredo-leitor",
        Some("x"),
        vec![],
    )
    .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.body["code"], "rate_limited");
    assert!(limited.retry_after.is_some());
}

#[tokio::test]
async fn peer_route_caps_the_request_body() {
    let h = harness(100, true);
    let big = vec![b'a'; PEER_BODY_CAP + 1];
    let reply = peer(
        &h,
        Method::POST,
        "/peer/v1/apps",
        "segredo-operador",
        Some("x"),
        big,
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        reply.body
    );
}

#[tokio::test]
async fn unauthenticated_requests_do_not_spend_the_peer_rate_budget() {
    let h = harness(2, true);
    for _ in 0..5 {
        let denied = peer(
            &h,
            Method::GET,
            "/peer/v1/apps",
            "token-errado",
            Some("x"),
            vec![],
        )
        .await;
        assert_eq!(denied.status, StatusCode::UNAUTHORIZED);
    }
    let ok = peer(
        &h,
        Method::GET,
        "/peer/v1/apps",
        "segredo-leitor",
        Some("x"),
        vec![],
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK);
}

#[tokio::test]
async fn origin_user_as_sent_by_the_cli_is_accepted() {
    let h = harness(100, true);
    let ok = peer(
        &h,
        Method::GET,
        "/peer/v1/apps",
        "segredo-leitor",
        Some("cli-alice_x.y"),
        vec![],
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK);
}

fn from_ip(secret: &str, forwarded: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(Method::GET)
        .uri("/peer/v1/apps")
        .header("authorization", format!("Bearer {secret}"))
        .header("x-hephaestus-origin-user", "x");
    if let Some(forwarded) = forwarded {
        builder = builder.header("x-forwarded-for", forwarded);
    }
    let mut request = builder.body(Body::empty()).unwrap();
    request.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:40000".parse::<std::net::SocketAddr>().unwrap(),
    ));
    request
}

#[tokio::test]
async fn wrong_tokens_in_a_row_end_in_429_per_client_ip() {
    let h = harness(1000, true);
    let attacker = Some("203.0.113.9");
    for _ in 0..20 {
        let denied = send(&h.http, from_ip("token-errado", attacker)).await;
        assert_eq!(denied.status, StatusCode::UNAUTHORIZED);
    }
    let blocked = send(&h.http, from_ip("token-errado", attacker)).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(blocked.body["code"], "rate_limited");
    assert!(blocked.retry_after.is_some());
    // Not even the right token gets through from a blocked IP...
    let still = send(&h.http, from_ip("segredo-leitor", attacker)).await;
    assert_eq!(still.status, StatusCode::TOO_MANY_REQUESTS);
    // ...but another source IP (another peer) goes on as normal.
    let other = send(&h.http, from_ip("segredo-leitor", Some("198.51.100.4"))).await;
    assert_eq!(other.status, StatusCode::OK);
}

#[tokio::test]
async fn missing_token_counts_as_a_failed_attempt() {
    let h = harness(1000, true);
    let mut request = from_ip("x", Some("203.0.113.50"));
    request.headers_mut().remove("authorization");
    assert_eq!(
        send(&h.http, request).await.status,
        StatusCode::UNAUTHORIZED
    );
    for _ in 0..19 {
        let mut request = from_ip("x", Some("203.0.113.50"));
        request.headers_mut().remove("authorization");
        send(&h.http, request).await;
    }
    assert_eq!(
        send(&h.http, from_ip("x", Some("203.0.113.50")))
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );
}
