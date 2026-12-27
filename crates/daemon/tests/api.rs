//! The whole API through `tower::oneshot`: authentication, Strig's authorization on each route,
//! hidden 404, body and page caps, verification of the trail and grants. No network, no systemd:
//! the `Manager` runs over in-memory SQLite with a fake supervisor.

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

async fn delete(h: &Harness, who: As<'_>, path: &str, body: &Value) -> Reply {
    call(
        h,
        who,
        Method::DELETE,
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

#[tokio::test]
async fn health_answers_without_credentials() {
    let h = harness();
    let reply = get(&h, As::Nobody, "/v1/health").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["status"], "ok");
}

#[tokio::test]
async fn every_route_except_health_refuses_a_request_without_identity() {
    let h = harness();
    let routes = [
        (Method::GET, "/v1/apps"),
        (Method::POST, "/v1/apps"),
        (Method::GET, "/v1/apps/loja"),
        (Method::POST, "/v1/apps/loja/start"),
        (Method::GET, "/v1/audit"),
        (Method::GET, "/v1/audit/verify"),
        (Method::GET, "/v1/grants"),
        (Method::POST, "/v1/grants"),
        (Method::GET, "/v1/whoami"),
        (Method::GET, "/v1/metrics/summary"),
        (Method::GET, "/v1/daemon"),
        (Method::GET, "/v1/apps/loja/availability"),
        (Method::GET, "/v1/availability/summary"),
        (Method::POST, "/v1/declarative/plan"),
        (Method::POST, "/v1/declarative/apply"),
        (Method::GET, "/v1/apps/loja/export"),
    ];
    for (method, path) in routes {
        let reply = call(&h, As::Nobody, method.clone(), path, None).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert_eq!(
            reply.code(),
            Some(error_code(ErrorCode::Unauthorized).as_str()),
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn unknown_token_and_malformed_header_are_unauthorized() {
    let h = harness();
    assert_eq!(
        get(&h, As::Bearer("outro-segredo"), "/v1/whoami")
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&h, As::Bearer(""), "/v1/whoami").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn socket_peer_not_in_the_allowed_uids_is_unauthorized() {
    let h = harness();
    assert_eq!(
        get(&h, As::Uid(Some(STRANGER_UID)), "/v1/whoami")
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&h, As::Uid(None), "/v1/whoami").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn local_root_is_admin_from_bootstrap() {
    let h = harness();
    let reply = get(&h, root(), "/v1/whoami").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["actor"], "cli:root");
    assert_eq!(reply.body["interface"], "cli");
    assert_eq!(reply.body["roles"], json!(["admin"]));
}

#[tokio::test]
async fn token_without_a_role_is_authenticated_but_denied_everywhere() {
    let h = harness();
    let who = || As::Bearer("segredo-sem-papel");
    assert_eq!(get(&h, who(), "/v1/whoami").await.body["roles"], json!([]));
    assert_eq!(get(&h, who(), "/v1/apps").await.body["apps"], json!([]));
    assert_eq!(
        get(&h, who(), "/v1/audit").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&h, who(), "/v1/audit/verify").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&h, who(), "/v1/grants").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&h, who(), "/v1/apps", &new_app("loja", 9001))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn daemon_status_needs_system_read_and_rejects_a_bad_range() {
    let h = harness();
    let ok = get(&h, root(), "/v1/daemon?range=24h").await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    assert_eq!(ok.body["range"], "24h");
    assert_eq!(ok.body["version"], env!("CARGO_PKG_VERSION"));
    assert!(ok.body["pid"].as_u64().unwrap() > 0);
    assert_eq!(
        get(&h, root(), "/v1/daemon?range=30d").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(&h, As::Bearer("segredo-sem-papel"), "/v1/daemon")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn app_the_caller_cannot_read_looks_nonexistent() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    let hidden = get(&h, As::Bearer("segredo-sem-papel"), "/v1/apps/loja").await;
    let absent = get(&h, As::Bearer("segredo-sem-papel"), "/v1/apps/nao-existe").await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    assert_eq!(
        hidden.body, absent.body,
        "a resposta não pode distinguir app negado de app inexistente"
    );
}

#[tokio::test]
async fn metrics_summary_lists_only_the_apps_the_caller_can_read() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    create_app(&h, "blog", 9002).await;
    let all = get(&h, root(), "/v1/metrics/summary").await;
    assert_eq!(all.status, StatusCode::OK);
    assert_eq!(all.body["step_secs"], 2880);
    let names: Vec<&str> = all.body["apps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|series| series["app"].as_str())
        .collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"loja") && names.contains(&"blog"));

    let none = get(&h, As::Bearer("segredo-sem-papel"), "/v1/metrics/summary").await;
    assert_eq!(none.status, StatusCode::OK);
    assert!(none.body["apps"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn availability_of_a_new_app_is_unknown_and_a_hidden_app_is_not_found() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    let report = get(&h, root(), "/v1/apps/loja/availability?range=7d").await;
    assert_eq!(report.status, StatusCode::OK, "{:?}", report.body);
    assert_eq!(report.body["app"], "loja");
    assert_eq!(report.body["range"], "7d");
    assert_eq!(report.body["state"], "unknown");
    assert!(report.body["incidents"].as_array().unwrap().is_empty());

    let bad = get(&h, root(), "/v1/apps/loja/availability?range=1y").await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{:?}", bad.body);

    let who = As::Bearer("segredo-sem-papel");
    let hidden = get(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/apps/loja/availability",
    )
    .await;
    let missing = get(&h, who, "/v1/apps/nao-existe/availability").await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    assert_eq!(hidden.status, missing.status);
    assert_eq!(hidden.body, missing.body);
}

#[tokio::test]
async fn availability_summary_lists_only_the_apps_the_caller_can_read() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    create_app(&h, "blog", 9002).await;
    let all = get(&h, root(), "/v1/availability/summary").await;
    assert_eq!(all.status, StatusCode::OK);
    assert_eq!(all.body["apps"].as_array().unwrap().len(), 2);
    let none = get(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/availability/summary",
    )
    .await;
    assert_eq!(none.status, StatusCode::OK);
    assert!(none.body["apps"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn control_on_a_hidden_app_looks_nonexistent_too() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    let reply = post(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/apps/loja/start",
        &json!({}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_removes_the_app_only_with_a_matching_confirm() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    let refused = delete(&h, root(), "/v1/apps/loja", &json!({ "confirm": "outra" })).await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    assert_eq!(
        get(&h, root(), "/v1/apps/loja").await.status,
        StatusCode::OK
    );
    let removed = delete(&h, root(), "/v1/apps/loja", &json!({ "confirm": "loja" })).await;
    assert_eq!(removed.status, StatusCode::OK, "{:?}", removed.body);
    assert_eq!(removed.body["name"], "loja");
    assert_eq!(removed.body["database_dropped"], false);
    assert_eq!(
        get(&h, root(), "/v1/apps/loja").await.status,
        StatusCode::NOT_FOUND
    );
    let again = delete(&h, root(), "/v1/apps/loja", &json!({ "confirm": "loja" })).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_needs_app_manage_and_hides_apps_out_of_reach() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let body = json!({ "confirm": "loja" });
    let operator = delete(&h, As::Bearer("segredo-operador"), "/v1/apps/loja", &body).await;
    assert_eq!(operator.status, StatusCode::FORBIDDEN);
    let stranger = delete(&h, As::Bearer("segredo-sem-papel"), "/v1/apps/loja", &body).await;
    assert_eq!(stranger.status, StatusCode::NOT_FOUND);
    assert_eq!(
        get(&h, root(), "/v1/apps/loja").await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn reader_sees_the_app_but_cannot_control_it() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    assert_eq!(
        get(&h, As::Bearer("segredo-leitor"), "/v1/apps/loja")
            .await
            .status,
        StatusCode::OK
    );
    let listed = get(&h, As::Bearer("segredo-leitor"), "/v1/apps").await;
    assert_eq!(listed.body["apps"].as_array().unwrap().len(), 1);
    let denied = post(
        &h,
        As::Bearer("segredo-leitor"),
        "/v1/apps/loja/start",
        &json!({}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(
        denied.code(),
        Some(error_code(ErrorCode::Forbidden).as_str())
    );
}

#[tokio::test]
async fn reader_lists_the_headers_but_cannot_change_them() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let reader = || As::Bearer("segredo-leitor");
    let listed = get(&h, reader(), "/v1/apps/loja/headers").await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    assert_eq!(listed.body["headers"], json!([]));
    let body = json!({ "host": "a.exemplo.com", "name": "Cache-Control", "value": "no-store" });
    let put = call(
        &h,
        reader(),
        Method::PUT,
        "/v1/apps/loja/headers",
        Some(serde_json::to_vec(&body).unwrap()),
    )
    .await;
    assert_eq!(put.status, StatusCode::FORBIDDEN);
    assert_eq!(put.code(), Some(error_code(ErrorCode::Forbidden).as_str()));
    let removed = delete(
        &h,
        reader(),
        "/v1/apps/loja/headers/a.exemplo.com/Cache-Control",
        &json!({}),
    )
    .await;
    assert_eq!(removed.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn given_the_limits_route_when_called_then_only_the_admin_changes_them() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let body = json!({ "memory_max_mb": 96 });
    for secret in ["segredo-leitor", "segredo-operador"] {
        let denied = put(&h, As::Bearer(secret), "/v1/apps/loja/limits", &body).await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN, "{secret}");
        assert_eq!(
            denied.code(),
            Some(error_code(ErrorCode::Forbidden).as_str())
        );
    }
    let done = put(&h, root(), "/v1/apps/loja/limits", &body).await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body["memory_max_mb"], 96);
    assert_eq!(done.body["cpu_quota_percent"], 50);
}

#[tokio::test]
async fn given_the_limits_route_when_the_body_has_no_limit_then_it_is_a_bad_request() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let empty = put(&h, root(), "/v1/apps/loja/limits", &json!({})).await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST, "{:?}", empty.body);
    let hidden = put(
        &h,
        root(),
        "/v1/apps/nada/limits",
        &json!({ "memory_max_mb": 96 }),
    )
    .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn given_the_deploy_options_route_when_called_then_reads_need_read_and_writes_need_deploy() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let read = get(
        &h,
        As::Bearer("segredo-leitor"),
        "/v1/apps/loja/deploy-options",
    )
    .await;
    assert_eq!(read.status, StatusCode::OK, "{:?}", read.body);
    assert_eq!(read.body["health_url"]["value"], Value::Null);
    let body = json!({ "drain_secs": 12 });
    let denied = put(
        &h,
        As::Bearer("segredo-leitor"),
        "/v1/apps/loja/deploy-options",
        &body,
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let done = put(
        &h,
        As::Bearer("segredo-operador"),
        "/v1/apps/loja/deploy-options",
        &body,
    )
    .await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body["drain_secs"]["value"], 12);
    assert_eq!(done.body["drain_secs"]["source"], "chosen");
    let cleared = put(
        &h,
        As::Bearer("segredo-operador"),
        "/v1/apps/loja/deploy-options",
        &json!({ "clear": ["drain_secs"] }),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK, "{:?}", cleared.body);
    assert_eq!(cleared.body["drain_secs"]["source"], "default");
}

#[tokio::test]
async fn given_the_deploy_options_route_when_the_health_url_is_not_loopback_then_it_is_refused() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let refused = put(
        &h,
        root(),
        "/v1/apps/loja/deploy-options",
        &json!({ "health_url": "http://exemplo.com/saude" }),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    let hidden = get(&h, root(), "/v1/apps/nada/deploy-options").await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn headers_of_an_unknown_app_look_nonexistent() {
    let h = with_roles().await;
    let hidden = get(&h, As::Bearer("segredo-operador"), "/v1/apps/nada/headers").await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn operator_controls_apps_but_cannot_create_apps_or_touch_grants() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let who = || As::Bearer("segredo-operador");
    let started = post(&h, who(), "/v1/apps/loja/start", &json!({})).await;
    assert_eq!(started.status, StatusCode::OK, "{:?}", started.body);
    assert_eq!(started.body["desired_state"], "running");
    assert_eq!(started.body["observed_state"], "running");
    assert_eq!(
        post(&h, who(), "/v1/apps", &new_app("outra", 9002))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&h, who(), "/v1/grants").await.status,
        StatusCode::FORBIDDEN
    );
    let change = json!({ "op": "assign_role", "subject": "mcp:sem-papel", "role": "admin" });
    assert_eq!(
        post(&h, who(), "/v1/grants", &change).await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn admin_runs_the_full_lifecycle() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    for (action, desired, observed) in [
        ("start", "running", "running"),
        ("restart", "running", "running"),
        ("stop", "stopped", "stopped"),
    ] {
        let reply = post(&h, root(), &format!("/v1/apps/loja/{action}"), &json!({})).await;
        assert_eq!(reply.status, StatusCode::OK, "{action}: {:?}", reply.body);
        assert_eq!(reply.body["desired_state"], desired, "{action}");
        assert_eq!(reply.body["observed_state"], observed, "{action}");
    }
}

#[tokio::test]
async fn unknown_action_is_not_found_and_wrong_method_is_rejected() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    assert_eq!(
        post(&h, root(), "/v1/apps/loja/explode", &json!({}))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&h, root(), "/v1/apps/loja/start").await.status,
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        get(&h, root(), "/v1/nao-existe").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn creating_the_same_app_twice_conflicts() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    let reply = post(&h, root(), "/v1/apps", &new_app("loja", 9002)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(reply.code(), Some(error_code(ErrorCode::Conflict).as_str()));
}

#[tokio::test]
async fn invalid_app_input_is_a_bad_request_with_a_stable_code() {
    let h = harness();
    let bad_name = post(&h, root(), "/v1/apps", &new_app("../etc", 9001)).await;
    assert_eq!(bad_name.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_name.code(),
        Some(error_code(ErrorCode::InvalidRequest).as_str())
    );
    let daemon_port = post(&h, root(), "/v1/apps", &new_app("loja", 8787)).await;
    assert_eq!(daemon_port.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn malformed_json_is_a_bad_request() {
    let h = harness();
    let reply = call(
        &h,
        root(),
        Method::POST,
        "/v1/apps",
        Some(b"{nao e json".to_vec()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply.code(),
        Some(error_code(ErrorCode::InvalidRequest).as_str())
    );
}

#[tokio::test]
async fn body_over_the_cap_is_refused_with_413() {
    let h = harness();
    let padding = "x".repeat(BODY_CAP + 1);
    let body = json!({ "name": "loja", "port": 9001, "memory_max_mb": 64, "cpu_quota_percent": 50, "domain": padding });
    let reply = post(&h, root(), "/v1/apps", &body).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        reply.code(),
        Some(error_code(ErrorCode::PayloadTooLarge).as_str())
    );
}

#[tokio::test]
async fn audit_page_cap_is_enforced_at_both_ends() {
    let h = harness();
    let at_cap = get(&h, root(), &format!("/v1/audit?limit={PAGE_CAP}")).await;
    assert_eq!(at_cap.status, StatusCode::OK);
    for bad in [PAGE_CAP + 1, 0] {
        let reply = get(&h, root(), &format!("/v1/audit?limit={bad}")).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "limit={bad}");
    }
    assert_eq!(
        get(&h, root(), "/v1/audit?limit=abc").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(&h, root(), "/v1/audit?ordem=id").await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn audit_pages_walk_the_trail_newest_first_without_overlap() {
    let h = harness();
    create_app(&h, "loja", 9001).await;
    post(&h, root(), "/v1/apps/loja/start", &json!({})).await;
    let first = get(&h, root(), "/v1/audit?limit=2").await;
    assert_eq!(first.status, StatusCode::OK);
    let entries = first.body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries[0]["id"].as_i64() > entries[1]["id"].as_i64());
    let next = first.body["next_before_id"]
        .as_i64()
        .expect("há mais registros");
    let second = get(&h, root(), &format!("/v1/audit?limit=200&before_id={next}")).await;
    let seen: Vec<i64> = entries.iter().map(|e| e["id"].as_i64().unwrap()).collect();
    for entry in second.body["entries"].as_array().unwrap() {
        assert!(!seen.contains(&entry["id"].as_i64().unwrap()));
    }
}

#[tokio::test]
async fn mutations_and_denials_land_in_the_same_trail_with_the_operation_exposed() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let denied = post(
        &h,
        As::Bearer("segredo-leitor"),
        "/v1/apps/loja/stop",
        &json!({}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let trail = get(&h, root(), "/v1/audit?limit=200").await;
    let entries = trail.body["entries"].as_array().unwrap();
    let created = entries
        .iter()
        .find(|e| e["operation"] == "app.create")
        .expect("app.create auditado");
    assert_eq!(created["actor"], "cli:root");
    assert_eq!(created["result"], "ok");
    assert!(
        created["request_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert!(
        entries
            .iter()
            .any(|e| e["actor"] == "mcp:leitor" && e["outcome"] == "denied"),
        "a decisão negada fica na trilha"
    );
}

#[tokio::test]
async fn verify_reports_an_intact_chain_to_the_admin_only() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let report = get(&h, root(), "/v1/audit/verify").await;
    assert_eq!(report.status, StatusCode::OK);
    assert_eq!(report.body["ok"], true);
    assert!(report.body["checked"].as_u64().unwrap() >= 1);
    assert_eq!(
        get(&h, As::Bearer("segredo-operador"), "/v1/audit/verify")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&h, As::Bearer("segredo-leitor"), "/v1/audit/verify")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&h, As::Bearer("segredo-leitor"), "/v1/audit")
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn admin_lists_grants_and_the_assignments_it_made() {
    let h = with_roles().await;
    let reply = get(&h, root(), "/v1/grants").await;
    assert_eq!(reply.status, StatusCode::OK);
    let assignments = reply.body["assignments"].as_array().unwrap();
    assert!(
        assignments
            .iter()
            .any(|a| a["subject"] == "mcp:operador" && a["role"] == "operator")
    );
    assert!(
        assignments
            .iter()
            .any(|a| a["subject"] == "cli:root" && a["role"] == "admin")
    );
}

#[tokio::test]
async fn the_last_admin_cannot_be_revoked_even_by_themselves() {
    let h = harness();
    let revoke = json!({ "op": "revoke_role", "subject": "cli:root", "role": "admin" });
    let reply = post(&h, root(), "/v1/grants", &revoke).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(
        reply.code(),
        Some(error_code(ErrorCode::GrantRejected).as_str())
    );
    assert_eq!(get(&h, root(), "/v1/grants").await.status, StatusCode::OK);
}

#[tokio::test]
async fn role_assignment_takes_effect_on_the_next_request() {
    let h = harness();
    assert_eq!(
        get(&h, As::Bearer("segredo-leitor"), "/v1/audit")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assign(&h, "mcp:leitor", "admin").await;
    assert_eq!(
        get(&h, As::Bearer("segredo-leitor"), "/v1/audit")
            .await
            .status,
        StatusCode::OK
    );
    let revoke = json!({ "op": "revoke_role", "subject": "mcp:leitor", "role": "admin" });
    assert_eq!(
        post(&h, root(), "/v1/grants", &revoke).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(&h, As::Bearer("segredo-leitor"), "/v1/audit")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn request_id_header_is_set_and_never_taken_from_the_client() {
    let h = harness();
    let request = Request::builder()
        .uri("/v1/health")
        .header("x-request-id", "forjado")
        .body(Body::empty())
        .unwrap();
    let response = h.http.clone().oneshot(request).await.unwrap();
    let id = response
        .headers()
        .get("x-request-id")
        .unwrap()
        .to_str()
        .unwrap();
    assert_ne!(id, "forjado");
}

#[tokio::test]
async fn scale_up_lists_the_new_instances_and_reducing_needs_the_confirmation() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let operator = || As::Bearer("segredo-operador");

    let up = post(
        &h,
        operator(),
        "/v1/apps/loja/scale",
        &json!({ "instances": 3 }),
    )
    .await;
    assert_eq!(up.status, StatusCode::OK, "{:?}", up.body);
    let instances = up.body["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 3);
    assert_eq!(instances[0]["port"], 9001);

    let unconfirmed = post(
        &h,
        operator(),
        "/v1/apps/loja/scale",
        &json!({ "instances": 1 }),
    )
    .await;
    assert_eq!(unconfirmed.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        unconfirmed.body["code"],
        error_code(ErrorCode::InvalidRequest)
    );

    let down = post(
        &h,
        operator(),
        "/v1/apps/loja/scale",
        &json!({ "instances": 1, "confirm": "loja" }),
    )
    .await;
    assert_eq!(down.status, StatusCode::OK, "{:?}", down.body);
    assert_eq!(down.body["instances"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn scale_above_the_ceiling_is_refused_and_zero_is_invalid() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    for count in [0, 9] {
        let reply = post(
            &h,
            root(),
            "/v1/apps/loja/scale",
            &json!({ "instances": count }),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{count}: {:?}",
            reply.body
        );
    }
}

#[tokio::test]
async fn scale_is_denied_to_the_reader_and_hidden_from_the_unprivileged() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let body = json!({ "instances": 2 });
    let reader = post(
        &h,
        As::Bearer("segredo-leitor"),
        "/v1/apps/loja/scale",
        &body,
    )
    .await;
    assert_eq!(reader.status, StatusCode::FORBIDDEN);
    let hidden = post(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/apps/loja/scale",
        &body,
    )
    .await;
    let absent = post(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/apps/nada/scale",
        &body,
    )
    .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    assert_eq!(hidden.body, absent.body);
}

async fn put(h: &Harness, who: As<'_>, path: &str, body: &Value) -> Reply {
    call(
        h,
        who,
        Method::PUT,
        path,
        Some(serde_json::to_vec(body).unwrap()),
    )
    .await
}

#[tokio::test]
async fn deploy_strategy_defaults_then_follows_the_choice_and_clears() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let operator = || As::Bearer("segredo-operador");
    let first = get(&h, operator(), "/v1/apps/loja/deploy-strategy").await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);
    assert_eq!(first.body["strategy"], "restart");
    assert_eq!(first.body["source"], "default");
    let chosen = put(
        &h,
        operator(),
        "/v1/apps/loja/deploy-strategy",
        &json!({ "strategy": "blue_green" }),
    )
    .await;
    assert_eq!(chosen.status, StatusCode::OK, "{:?}", chosen.body);
    assert_eq!(chosen.body["strategy"], "blue_green");
    assert_eq!(chosen.body["source"], "chosen");
    let read = get(&h, operator(), "/v1/apps/loja/deploy-strategy").await;
    assert_eq!(read.body["strategy"], "blue_green");
    let cleared = put(
        &h,
        operator(),
        "/v1/apps/loja/deploy-strategy",
        &json!({ "strategy": null }),
    )
    .await;
    assert_eq!(cleared.body["source"], "default");
}

#[tokio::test]
async fn deploy_strategy_is_readable_by_the_reader_but_only_changed_by_deployers() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let reader = || As::Bearer("segredo-leitor");
    let read = get(&h, reader(), "/v1/apps/loja/deploy-strategy").await;
    assert_eq!(read.status, StatusCode::OK, "{:?}", read.body);
    let denied = put(
        &h,
        reader(),
        "/v1/apps/loja/deploy-strategy",
        &json!({ "strategy": "restart" }),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(
        denied.code(),
        Some(error_code(ErrorCode::Forbidden).as_str())
    );
}

#[tokio::test]
async fn deploy_strategy_hides_unreachable_apps_and_rejects_an_unknown_value() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let hidden = get(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/apps/loja/deploy-strategy",
    )
    .await;
    let absent = get(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/apps/nada/deploy-strategy",
    )
    .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    assert_eq!(hidden.body, absent.body);
    let invalid = put(
        &h,
        As::Bearer("segredo-operador"),
        "/v1/apps/loja/deploy-strategy",
        &json!({ "strategy": "canario" }),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
}

const DIARIO_TOML: &str = "version = 1\n[app]\nname = \"diario\"\nport = 9010\n\
    memory_max_mb = 64\ncpu_quota_percent = 50\n";

async fn send_toml(h: &Harness, who: As<'_>, path: &str, toml: &str) -> Reply {
    call(h, who, Method::POST, path, Some(toml.as_bytes().to_vec())).await
}

#[tokio::test]
async fn plan_of_a_new_app_lists_the_creation_and_changes_nothing() {
    let h = harness();
    let plan = send_toml(&h, root(), "/v1/declarative/plan", DIARIO_TOML).await;
    assert_eq!(plan.status, StatusCode::OK, "{:?}", plan.body);
    assert_eq!(plan.body["app"], "diario");
    assert_eq!(plan.body["app_exists"], false);
    assert_eq!(
        get(&h, root(), "/v1/apps/diario").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn apply_creates_the_app_and_the_export_plans_back_as_unchanged() {
    let h = harness();
    let applied = send_toml(&h, root(), "/v1/declarative/apply", DIARIO_TOML).await;
    assert_eq!(applied.status, StatusCode::OK, "{:?}", applied.body);
    assert_eq!(applied.body["complete"], true);
    let export = get(&h, root(), "/v1/apps/diario/export").await;
    assert_eq!(export.status, StatusCode::OK, "{:?}", export.body);
    let toml = export.body["toml"].as_str().unwrap().to_string();
    let plan = send_toml(&h, root(), "/v1/declarative/plan", &toml).await;
    assert_eq!(plan.body["pending"], 0, "{:?}", plan.body);
    assert_eq!(plan.body["app_exists"], true);
}

#[tokio::test]
async fn a_malformed_file_is_refused_with_the_invalid_code_and_the_position() {
    let h = harness();
    let bad = "version = 1\n[app]\nname = \"diario\"\nport = \"x\"\n";
    let reply = send_toml(&h, root(), "/v1/declarative/plan", bad).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_eq!(
        reply.code(),
        Some(error_code(ErrorCode::InvalidRequest).as_str())
    );
    assert!(reply.body.to_string().contains("line"), "{:?}", reply.body);
}

#[tokio::test]
async fn operator_cannot_create_an_app_through_the_declarative_apply() {
    let h = with_roles().await;
    let operator = As::Bearer("segredo-operador");
    let reply = send_toml(&h, operator, "/v1/declarative/apply", DIARIO_TOML).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    assert_eq!(
        get(&h, root(), "/v1/apps/diario").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn reader_plans_and_exports_an_existing_app_but_cannot_apply_changes() {
    let h = with_roles().await;
    create_app(&h, "loja", 9001).await;
    let reader = || As::Bearer("segredo-leitor");
    let export = get(&h, reader(), "/v1/apps/loja/export").await;
    assert_eq!(export.status, StatusCode::OK, "{:?}", export.body);
    let more = "version = 1\n[app]\nname = \"loja\"\ninstances = 2\n";
    let plan = send_toml(&h, reader(), "/v1/declarative/plan", more).await;
    assert_eq!(plan.status, StatusCode::OK, "{:?}", plan.body);
    assert_eq!(plan.body["pending"], 1);
    let applied = send_toml(&h, reader(), "/v1/declarative/apply", more).await;
    assert_eq!(applied.body["complete"], false, "{:?}", applied.body);
    assert_eq!(
        get(&h, root(), "/v1/apps/loja").await.body["instances"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
}

#[tokio::test]
async fn export_of_an_unknown_app_looks_nonexistent() {
    let h = with_roles().await;
    let hidden = get(&h, As::Bearer("segredo-leitor"), "/v1/apps/nada/export").await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
}
