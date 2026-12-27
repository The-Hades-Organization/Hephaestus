//! `POST /mcp` (MCP over HTTP) through `tower::oneshot`: only an `mcp` token gets in, the actor in
//! the trail is `mcp:<name>`, and a destructive action without confirmation is refused and audited.
//! The harness is the one from `api.rs`, plus a panel token.

// The harness is copied from `api.rs`; not all of it is used here.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use hephaestus_api::ErrorCode;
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
use hephaestus_daemon::config::TokenConfig;
use hephaestus_daemon::router::{self, Limits};
use hephaestus_daemon::state::AppState;
use serde_json::{Value, json};
use tower::ServiceExt;

const BODY_CAP: usize = 1024;
const READ_CAP: usize = 1024 * 1024;
const PAGE_CAP: usize = 200;
const ROOT_UID: u32 = 0;
const STRANGER_UID: u32 = 4242;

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

/// Two routers over the same `Manager`: the socket one (identity by uid) and the HTTP one (Bearer).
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

fn fixed_clock() -> Clock {
    Arc::new(|| 1_700_000_000_000)
}

fn token(name: &str, kind: TokenKind, secret: &str) -> TokenConfig {
    TokenConfig {
        name: name.to_string(),
        kind,
        sha256: sha256_hex(secret),
        role: None,
    }
}

fn harness() -> Harness {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hph-api-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let passwd = dir.join("passwd");
    std::fs::write(
        &passwd,
        "root:x:0:0::/root:/bin/sh\nstranger:x:4242:4242::/h:/bin/sh\n",
    )
    .unwrap();
    let clock = fixed_clock();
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
        max_body_bytes: BODY_CAP,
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
        token("operador", TokenKind::Mcp, "segredo-operador"),
        token("leitor", TokenKind::Mcp, "segredo-leitor"),
        token("sem-papel", TokenKind::Mcp, "segredo-sem-papel"),
        token("painel", TokenKind::Panel, "segredo-painel"),
    ];
    let http = router::build(
        state,
        Authenticator::Http(Arc::new(TokenTable::from_config(&tokens))),
        limits,
    );
    Harness { unix, http, dir }
}

/// Who makes the call.
enum As<'a> {
    /// Unix socket, with the uid that the kernel would report.
    Uid(Option<u32>),
    /// HTTP with `Authorization: Bearer <secret>`.
    Bearer(&'a str),
    /// HTTP without credentials.
    Nobody,
}

struct Reply {
    status: StatusCode,
    body: Value,
}

impl Reply {
    fn code(&self) -> Option<&str> {
        self.body.get("code").and_then(Value::as_str)
    }
}

fn error_code(code: ErrorCode) -> String {
    serde_json::to_value(code)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

async fn call(
    h: &Harness,
    who: As<'_>,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
) -> Reply {
    let mut builder = Request::builder().method(method).uri(path);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let (router, builder) = match who {
        As::Uid(_) => (&h.unix, builder),
        As::Bearer(secret) => (
            &h.http,
            builder.header("authorization", format!("Bearer {secret}")),
        ),
        As::Nobody => (&h.http, builder),
    };
    let mut request = builder.body(Body::from(body.unwrap_or_default())).unwrap();
    if let As::Uid(uid) = who {
        request.extensions_mut().insert(ConnectInfo(PeerUid(uid)));
    }
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), READ_CAP).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    Reply { status, body }
}

fn root() -> As<'static> {
    As::Uid(Some(ROOT_UID))
}

async fn get(h: &Harness, who: As<'_>, path: &str) -> Reply {
    call(h, who, Method::GET, path, None).await
}

async fn post(h: &Harness, who: As<'_>, path: &str, body: &Value) -> Reply {
    call(
        h,
        who,
        Method::POST,
        path,
        Some(serde_json::to_vec(body).unwrap()),
    )
    .await
}

fn new_app(name: &str, port: u16) -> Value {
    json!({ "name": name, "port": port, "memory_max_mb": 64, "cpu_quota_percent": 50 })
}

async fn assign(h: &Harness, subject: &str, role: &str) {
    let reply = post(
        h,
        root(),
        "/v1/grants",
        &json!({ "op": "assign_role", "subject": subject, "role": role }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{:?}", reply.body);
}

/// Roles assigned to the tokens that most tests use.
async fn with_roles() -> Harness {
    let h = harness();
    assign(&h, "mcp:operador", "operator").await;
    assign(&h, "mcp:leitor", "reader").await;
    h
}

async fn create_app(h: &Harness, name: &str, port: u16) {
    let reply = post(h, root(), "/v1/apps", &new_app(name, port)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
}

/// JSON-RPC POST to `/mcp`. The streamable transport requires both `Accept` types and a local
/// `Host`.
async fn rpc(h: &Harness, secret: Option<&str>, message: &Value) -> Reply {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("host", "localhost");
    if let Some(secret) = secret {
        builder = builder.header("authorization", format!("Bearer {secret}"));
    }
    let request = builder
        .body(Body::from(serde_json::to_vec(message).unwrap()))
        .unwrap();
    let response = h.http.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), READ_CAP).await.unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Reply { status, body }
}

fn tool_call(id: u32, name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    })
}

async fn audit_entries(h: &Harness) -> Vec<Value> {
    let reply = get(h, root(), "/v1/audit").await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    reply.body["entries"].as_array().unwrap().clone()
}

#[tokio::test]
async fn invalid_bearer_is_unauthorized() {
    let h = with_roles().await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    assert_eq!(
        rpc(&h, Some("errado"), &list).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(rpc(&h, None, &list).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn panel_token_is_forbidden_on_mcp() {
    let h = with_roles().await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let reply = rpc(&h, Some("segredo-painel"), &list).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    assert_eq!(
        reply.code(),
        Some(error_code(ErrorCode::Forbidden).as_str())
    );
}

#[tokio::test]
async fn mcp_token_lists_the_tools() {
    let h = with_roles().await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let reply = rpc(&h, Some("segredo-leitor"), &list).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let names: Vec<_> = reply.body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"list_apps".to_string()), "{names:?}");
    assert!(names.contains(&"stop_app".to_string()), "{names:?}");
}

#[tokio::test]
async fn tool_call_is_audited_under_the_mcp_actor() {
    let h = with_roles().await;
    create_app(&h, "web", 9001).await;
    let reply = rpc(
        &h,
        Some("segredo-operador"),
        &tool_call(
            2,
            "stop_app",
            &json!({
                "app": "web",
                "confirm": "web",
            }),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_ne!(reply.body["result"]["isError"], true, "{:?}", reply.body);
    assert!(
        audit_entries(&h)
            .await
            .iter()
            .any(|e| e["actor"] == "mcp:operador" && e["operation"] == "app.stop"),
        "a parada aparece na trilha com o ator mcp"
    );
}

#[tokio::test]
async fn destructive_call_without_confirm_is_refused_and_audited() {
    let h = with_roles().await;
    create_app(&h, "web", 9002).await;
    let reply = rpc(
        &h,
        Some("segredo-operador"),
        &tool_call(3, "stop_app", &json!({ "app": "web" })),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["result"]["isError"], true, "{:?}", reply.body);
    let entries = audit_entries(&h).await;
    let refusal = entries
        .iter()
        .find(|e| e["actor"] == "mcp:operador" && e["operation"] == "app.stop")
        .expect("a recusa fica na trilha com a operação tentada");
    assert_eq!(refusal["result"], "invalid_request", "{refusal:?}");
    // No effect: the only stop entry is the refusal, no execution.
    let stops = entries
        .iter()
        .filter(|e| e["operation"] == "app.stop")
        .count();
    assert_eq!(stops, 1, "{entries:?}");
}

#[tokio::test]
async fn role_denial_still_applies_through_mcp() {
    let h = with_roles().await;
    create_app(&h, "web", 9003).await;
    let reply = rpc(
        &h,
        Some("segredo-leitor"),
        &tool_call(4, "start_app", &json!({ "app": "web" })),
    )
    .await;
    assert_eq!(reply.body["result"]["isError"], true, "{:?}", reply.body);
    assert!(
        audit_entries(&h)
            .await
            .iter()
            .any(|e| e["actor"] == "mcp:leitor" && e["outcome"] == "denied")
    );
}
