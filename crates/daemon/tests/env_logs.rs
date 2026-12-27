//! Env and log routes through the whole API (`tower::oneshot`): redaction, atomic 0600 writes, preservation
//! of keys, Strig permissions, audit with names only, line limit and the follow stream that ends when the
//! client leaves. No systemd or journald: the supervisor and the log source are fakes.

use std::collections::VecDeque;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use hephaestus_api::{ENV_REDACTED, ErrorCode, LogLine};
use hephaestus_core::app::LinuxUser;
use hephaestus_core::env_history::{EnvHistory, EnvHistoryKey};
use hephaestus_core::host::UserProvisioner;
use hephaestus_core::layout::AppsRoot;
use hephaestus_core::logs::{LogQuery, LogSource, LogStream, Next};
use hephaestus_core::manager::{Manager, ManagerDeps};
use hephaestus_core::store::Db;
use hephaestus_core::systemd::{ResourceUsage, ServiceManager, UnitStatus};
use hephaestus_core::{Clock, CoreError};
use hephaestus_daemon::auth::{
    Authenticator, PeerUid, TokenKind, TokenTable, UnixAuth, sha256_hex,
};
use hephaestus_daemon::config::TokenConfig;
use hephaestus_daemon::router::{self, Limits};
use hephaestus_daemon::routes::logs::MAX_FOLLOWERS_PER_CALLER;
use hephaestus_daemon::state::AppState;
use serde_json::{Value, json};
use tower::ServiceExt;

const READ_CAP: usize = 1024 * 1024;
const ROOT_UID: u32 = 0;
const SECRET_VALUE: &str = "valor-que-nunca-sai-pela-api";

#[derive(Default)]
struct FakeServices {
    restarts: AtomicUsize,
}

impl ServiceManager for FakeServices {
    fn install_unit(&self, _unit: &str, _contents: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn start(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn stop(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn restart(&self, _unit: &str) -> Result<(), CoreError> {
        self.restarts.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn status(&self, _unit: &str) -> Result<UnitStatus, CoreError> {
        Ok(UnitStatus {
            load_state: "loaded".into(),
            active_state: "inactive".into(),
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

/// Fake log source: returns the agreed lines and counts how many streams are still open.
struct FakeLogs {
    lines: Vec<LogLine>,
    open_streams: Arc<AtomicUsize>,
    units: Mutex<Vec<String>>,
}

struct FakeStream {
    pending: VecDeque<LogLine>,
    follow: bool,
    open_streams: Arc<AtomicUsize>,
}

impl LogSource for FakeLogs {
    fn open(
        &self,
        unit: &str,
        query: &LogQuery,
        _now_ms: i64,
    ) -> Result<Box<dyn LogStream>, CoreError> {
        self.units.lock().unwrap().push(unit.to_string());
        self.open_streams.fetch_add(1, Ordering::AcqRel);
        let skip = self.lines.len().saturating_sub(query.lines);
        let mut tail: VecDeque<LogLine> = self.lines.iter().skip(skip).cloned().collect();
        if !query.follow {
            // Like journalctl with `--reverse`: a read without follow comes from newest to oldest.
            tail = tail.into_iter().rev().collect();
        }
        Ok(Box::new(FakeStream {
            pending: tail,
            follow: query.follow,
            open_streams: Arc::clone(&self.open_streams),
        }))
    }
}

impl LogStream for FakeStream {
    fn next(&mut self, wait: Duration) -> Result<Next, CoreError> {
        if let Some(line) = self.pending.pop_front() {
            return Ok(Next::Line(line));
        }
        if self.follow {
            std::thread::sleep(wait.min(Duration::from_millis(10)));
            Ok(Next::Idle)
        } else {
            Ok(Next::End)
        }
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        self.open_streams.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Harness {
    unix: Router,
    http: Router,
    dir: PathBuf,
    services: Arc<FakeServices>,
    logs: Arc<FakeLogs>,
    manager: Arc<Manager>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn token(name: &str, secret: &str) -> TokenConfig {
    TokenConfig {
        name: name.to_string(),
        kind: TokenKind::Mcp,
        sha256: sha256_hex(secret),
        role: None,
    }
}

const DEFAULT_RETENTION: u32 = 50;

fn harness() -> Harness {
    harness_with_retention(DEFAULT_RETENTION)
}

fn harness_with_retention(retention: u32) -> Harness {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hph-envlogs-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let passwd = dir.join("passwd");
    std::fs::write(&passwd, "root:x:0:0::/root:/bin/sh\n").unwrap();
    let clock: Clock = Arc::new(|| 1_700_000_000_000);
    let services = Arc::new(FakeServices::default());
    let logs = Arc::new(FakeLogs {
        lines: (1..=5)
            .map(|n| LogLine {
                at: format!("2023-11-14T22:13:2{n}Z"),
                message: format!("linha {n}"),
            })
            .collect(),
        open_streams: Arc::new(AtomicUsize::new(0)),
        units: Mutex::new(Vec::new()),
    });
    let manager = Manager::new(ManagerDeps {
        db: Db::open_in_memory(&clock).unwrap(),
        clock,
        apps_root: AppsRoot::open(&dir.join("apps")).unwrap(),
        services: services.clone(),
        users: Arc::new(FakeUsers),
        reserved_ports: vec![8787],
    })
    .unwrap()
    .with_log_source(logs.clone())
    .with_env_history(Arc::new(
        EnvHistory::new(
            EnvHistoryKey::load_or_create(&dir.join("history.key")).unwrap(),
            retention,
        )
        .unwrap(),
    ));
    let state = AppState::new(manager);
    let manager = state.manager();
    let limits = Limits {
        request_timeout: Duration::from_secs(5),
        deploy_request_timeout: Duration::from_secs(5),
        max_body_bytes: 16 * 1024,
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
        token("operador", "segredo-operador"),
        token("leitor", "segredo-leitor"),
        token("sem-papel", "segredo-sem-papel"),
    ];
    let http = router::build(
        state,
        Authenticator::Http(Arc::new(TokenTable::from_config(&tokens))),
        limits,
    );
    Harness {
        unix,
        http,
        dir,
        services,
        logs,
        manager,
    }
}

enum As<'a> {
    Root,
    Bearer(&'a str),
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

fn request(who: &As<'_>, method: Method, path: &str, body: Option<&Value>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if let As::Bearer(secret) = who {
        builder = builder.header("authorization", format!("Bearer {secret}"));
    }
    let bytes = match body {
        Some(body) => {
            builder = builder.header("content-type", "application/json");
            serde_json::to_vec(body).unwrap()
        }
        None => Vec::new(),
    };
    let mut request = builder.body(Body::from(bytes)).unwrap();
    if matches!(who, As::Root) {
        request
            .extensions_mut()
            .insert(ConnectInfo(PeerUid(Some(ROOT_UID))));
    }
    request
}

fn router_for<'a>(h: &'a Harness, who: &As<'_>) -> &'a Router {
    match who {
        As::Root => &h.unix,
        As::Bearer(_) => &h.http,
    }
}

async fn call(h: &Harness, who: As<'_>, method: Method, path: &str, body: Option<Value>) -> Reply {
    let response = router_for(h, &who)
        .clone()
        .oneshot(request(&who, method, path, body.as_ref()))
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), READ_CAP).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    Reply { status, body }
}

async fn get(h: &Harness, who: As<'_>, path: &str) -> Reply {
    call(h, who, Method::GET, path, None).await
}

async fn put_env(h: &Harness, who: As<'_>, app: &str, change: Value) -> Reply {
    call(
        h,
        who,
        Method::PUT,
        &format!("/v1/apps/{app}/env"),
        Some(change),
    )
    .await
}

async fn assign(h: &Harness, subject: &str, role: &str) {
    let reply = call(
        h,
        As::Root,
        Method::POST,
        "/v1/grants",
        Some(json!({ "op": "assign_role", "subject": subject, "role": role })),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{:?}", reply.body);
}

/// Harness with the app `loja` created and the token roles assigned.
async fn with_app() -> Harness {
    let h = harness();
    assign(&h, "mcp:operador", "operator").await;
    assign(&h, "mcp:leitor", "reader").await;
    let created = call(
        &h,
        As::Root,
        Method::POST,
        "/v1/apps",
        Some(json!({ "name": "loja", "port": 9100, "memory_max_mb": 64, "cpu_quota_percent": 50 })),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    h
}

fn env_file(h: &Harness) -> PathBuf {
    h.dir.join("apps/loja/env")
}

fn var_names(reply: &Reply) -> Vec<String> {
    reply.body["vars"]
        .as_array()
        .unwrap()
        .iter()
        .map(|var| var["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn env_get_lists_names_with_redacted_values_in_alphabetical_order() {
    let h = with_app().await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "ZETA": SECRET_VALUE, "ALFA": "1" } }),
    )
    .await;
    let reply = get(&h, As::Root, "/v1/apps/loja/env").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(var_names(&reply), ["ALFA", "ZETA"]);
    assert!(
        reply.body["vars"]
            .as_array()
            .unwrap()
            .iter()
            .all(|var| var["value"] == ENV_REDACTED)
    );
    assert!(!reply.body.to_string().contains(SECRET_VALUE));
}

#[tokio::test]
async fn env_put_replies_without_values_and_writes_the_file_with_mode_0600() {
    let h = with_app().await;
    let reply = put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "API_KEY": SECRET_VALUE } }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert!(!reply.body.to_string().contains(SECRET_VALUE));
    let path = env_file(&h);
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains(SECRET_VALUE)
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[tokio::test]
async fn env_put_leaves_no_temporary_file_behind() {
    let h = with_app().await;
    for n in 0..3 {
        put_env(
            &h,
            As::Root,
            "loja",
            json!({ "set": { "K": n.to_string() } }),
        )
        .await;
    }
    let leftovers: Vec<String> = std::fs::read_dir(h.dir.join("apps/loja"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.contains("tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn env_put_keeps_keys_it_was_not_asked_to_touch_including_database_url() {
    let h = with_app().await;
    let path = env_file(&h);
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("DATABASE_URL=postgres://app@localhost/loja\n");
    std::fs::write(&path, text).unwrap();

    let reply = put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "NOVA": "1" }, "unset": [] }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(var_names(&reply), ["DATABASE_URL", "NOVA"]);
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("DATABASE_URL=postgres://app@localhost/loja"),
        "{after}"
    );

    let reply = put_env(&h, As::Root, "loja", json!({ "unset": ["NOVA"] })).await;
    assert_eq!(var_names(&reply), ["DATABASE_URL"]);
}

#[tokio::test]
async fn env_put_overwrites_an_existing_key_without_duplicating_it() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "2" } })).await;
    let text = std::fs::read_to_string(env_file(&h)).unwrap();
    assert_eq!(text.matches("A=").count(), 1, "{text}");
    assert!(text.contains("A=2"));
}

#[tokio::test]
async fn env_put_rejects_an_invalid_key_and_changes_nothing() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "OK": "1" } })).await;
    let before = std::fs::read_to_string(env_file(&h)).unwrap();
    for bad in ["1ABC", "A-B", "A B", "", "A=B", "A\nB"] {
        let reply = put_env(
            &h,
            As::Root,
            "loja",
            json!({ "set": { "OK": "2", bad: "x" } }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{bad:?}");
        assert_eq!(
            reply.code(),
            Some(error_code(ErrorCode::InvalidRequest).as_str()),
            "{bad:?}"
        );
    }
    assert_eq!(std::fs::read_to_string(env_file(&h)).unwrap(), before);
}

#[tokio::test]
async fn env_put_rejects_a_value_with_a_line_break() {
    let h = with_app().await;
    let reply = put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "A": "linha1\nB=injetada" } }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    let text = std::fs::read_to_string(env_file(&h)).unwrap();
    assert!(!text.contains("injetada"), "{text}");
}

#[tokio::test]
async fn env_put_restarts_the_app_only_when_asked() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    assert_eq!(h.services.restarts.load(Ordering::Relaxed), 0);
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "A": "2" }, "restart": true }),
    )
    .await;
    assert_eq!(h.services.restarts.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn env_is_denied_to_operator_and_reader_and_to_unknown_apps_for_everyone() {
    let h = with_app().await;
    for secret in ["segredo-operador", "segredo-leitor"] {
        let reply = get(&h, As::Bearer(secret), "/v1/apps/loja/env").await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{secret}");
        let reply = put_env(
            &h,
            As::Bearer(secret),
            "loja",
            json!({ "set": { "A": "1" } }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{secret}");
    }
    assert!(
        !std::fs::read_to_string(env_file(&h))
            .unwrap()
            .contains("A=")
    );
    // Without any role the app does not even appear: 404, the same as an app that does not exist.
    let hidden = get(&h, As::Bearer("segredo-sem-papel"), "/v1/apps/loja/env").await;
    let missing = get(&h, As::Root, "/v1/apps/nao-existe/env").await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(hidden.body, missing.body);
}

#[tokio::test]
async fn env_audit_records_only_key_names_never_values() {
    let h = with_app().await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "API_KEY": SECRET_VALUE }, "unset": ["VELHA"] }),
    )
    .await;
    let trail = get(&h, As::Root, "/v1/audit?limit=50").await;
    assert_eq!(trail.status, StatusCode::OK);
    let entry = trail.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["operation"] == "app.env.set")
        .expect("registro de app.env.set");
    assert_eq!(entry["params"]["set"], json!(["API_KEY"]));
    assert_eq!(entry["params"]["unset"], json!(["VELHA"]));
    assert!(!trail.body.to_string().contains(SECRET_VALUE));
}

#[tokio::test]
async fn logs_return_the_tail_oldest_first_from_the_apps_unit() {
    let h = with_app().await;
    let reply = get(
        &h,
        As::Bearer("segredo-operador"),
        "/v1/apps/loja/logs?lines=3",
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let messages: Vec<&str> = reply.body["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .collect();
    assert_eq!(messages, ["linha 3", "linha 4", "linha 5"]);
    assert!(
        h.logs
            .units
            .lock()
            .unwrap()
            .iter()
            .all(|unit| unit.contains("loja"))
    );
}

#[tokio::test]
async fn logs_refuse_a_line_count_outside_one_to_the_cap() {
    let h = with_app().await;
    for lines in ["0", "1001", "99999999999"] {
        let reply = get(&h, As::Root, &format!("/v1/apps/loja/logs?lines={lines}")).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "lines={lines}");
    }
    assert_eq!(
        get(&h, As::Root, "/v1/apps/loja/logs?lines=1000")
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        get(&h, As::Root, "/v1/apps/loja/logs?lines=1").await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn logs_refuse_a_bad_since_and_unknown_parameters() {
    let h = with_app().await;
    for query in ["since=ontem", "since=", "lines=abc", "tail=5"] {
        let reply = get(&h, As::Root, &format!("/v1/apps/loja/logs?{query}")).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{query}");
    }
    assert_eq!(
        get(&h, As::Root, "/v1/apps/loja/logs?since=10m")
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn logs_need_app_logs_and_hide_apps_the_caller_cannot_read() {
    let h = with_app().await;
    let reader = get(&h, As::Bearer("segredo-leitor"), "/v1/apps/loja/logs").await;
    assert_eq!(reader.status, StatusCode::FORBIDDEN);
    let stranger = get(&h, As::Bearer("segredo-sem-papel"), "/v1/apps/loja/logs").await;
    let missing = get(&h, As::Root, "/v1/apps/nao-existe/logs").await;
    assert_eq!(stranger.status, StatusCode::NOT_FOUND);
    assert_eq!(stranger.body, missing.body);
}

/// The follower limit is global to the process; the follow tests must not compete for the slots.
static FOLLOW_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn follow_streams_sse_ends_when_the_client_leaves_and_caps_concurrent_followers() {
    let _serial = FOLLOW_SERIAL.lock().await;
    let h = with_app().await;
    let follow = |who: As<'static>| {
        let router = router_for(&h, &who).clone();
        let req = request(
            &who,
            Method::GET,
            "/v1/apps/loja/logs?follow=true&lines=2",
            None,
        );
        async move { router.oneshot(req).await.unwrap() }
    };

    // The previous test may have just released slots, and its stream closes asynchronously: the opening loop
    // waits for the slots to return instead of treating the 409 as a failure.
    let mut open = Vec::new();
    for _ in 0..MAX_FOLLOWERS_PER_CALLER {
        let response = loop {
            let response = follow(As::Root).await;
            if response.status() != StatusCode::CONFLICT {
                break response;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(response.status(), StatusCode::OK);
        open.push(response);
    }
    let refused = follow(As::Root).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);

    // The first client leaves: its stream closes on its own and the slot returns.
    let before = h.logs.open_streams.load(Ordering::Acquire);
    assert_eq!(before, MAX_FOLLOWERS_PER_CALLER);
    drop(open.remove(0));
    wait_until(|| h.logs.open_streams.load(Ordering::Acquire) < before).await;

    let again = loop {
        let response = follow(As::Root).await;
        if response.status() == StatusCode::OK {
            break response;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    open.push(again);

    open.clear();
    wait_until(|| h.logs.open_streams.load(Ordering::Acquire) == 0).await;
}

#[tokio::test]
async fn follow_sends_the_initial_lines_as_sse_events() {
    let _serial = FOLLOW_SERIAL.lock().await;
    let h = with_app().await;
    let response = router_for(&h, &As::Root)
        .clone()
        .oneshot(request(
            &As::Root,
            Method::GET,
            "/v1/apps/loja/logs?follow=true&lines=2",
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .headers()
            .get("content-type")
            .is_some_and(|value| value.to_str().unwrap().starts_with("text/event-stream"))
    );
    let mut body = response.into_body().into_data_stream();
    let mut text = String::new();
    while text.matches("data:").count() < 2 {
        let frame = tokio::time::timeout(Duration::from_secs(5), next_chunk(&mut body))
            .await
            .expect("evento a tempo")
            .expect("corpo não acabou");
        text.push_str(&String::from_utf8_lossy(&frame));
    }
    assert!(
        text.contains("linha 4") && text.contains("linha 5"),
        "{text}"
    );
}

async fn next_chunk(
    stream: &mut (impl futures_core::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin),
) -> Option<axum::body::Bytes> {
    std::future::poll_fn(|cx| std::pin::Pin::new(&mut *stream).poll_next(cx))
        .await
        .and_then(Result::ok)
}

/// Waits up to 5 s for the condition, looking every 10 ms (the stream closes on a blocking thread).
async fn wait_until(condition: impl Fn() -> bool) {
    for _ in 0..500 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("a condição não ficou verdadeira em 5 s");
}

// ---- env version history ----

const OTHER_VALUE: &str = "outro-valor-que-nunca-sai";

async fn versions(h: &Harness) -> Vec<Value> {
    let reply = get(h, As::Root, "/v1/apps/loja/env/history").await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    reply.body["versions"].as_array().unwrap().clone()
}

fn names(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect()
}

async fn rollback(h: &Harness, who: As<'_>, version: u32, confirm: &str, restart: bool) -> Reply {
    call(
        h,
        who,
        Method::POST,
        "/v1/apps/loja/env/rollback",
        Some(json!({ "version": version, "confirm": confirm, "restart": restart })),
    )
    .await
}

#[tokio::test]
async fn history_starts_with_the_baseline_and_lists_only_names() {
    let h = with_app().await;
    h.manager.seed_env_history().unwrap();
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "API_KEY": SECRET_VALUE } }),
    )
    .await;
    let reply = get(&h, As::Root, "/v1/apps/loja/env/history").await;
    assert!(!reply.body.to_string().contains(SECRET_VALUE));
    let list = versions(&h).await;
    let origins: Vec<&str> = list.iter().map(|v| v["origin"].as_str().unwrap()).collect();
    assert_eq!(origins, ["set", "baseline"]);
    assert_eq!(list[0]["version"], 2);
    assert_eq!(names(&list[0]["added"]), ["API_KEY"]);
    assert_eq!(list[0]["interface"], "cli");
}

#[tokio::test]
async fn history_marks_a_name_changed_only_when_its_value_differs() {
    let h = with_app().await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "A": "1", "B": "2" } }),
    )
    .await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "A": "1", "B": OTHER_VALUE } }),
    )
    .await;
    let list = versions(&h).await;
    assert_eq!(names(&list[0]["changed"]), ["B"]);
    assert!(names(&list[0]["added"]).is_empty());
}

#[tokio::test]
async fn history_does_not_create_a_version_for_a_no_op_change() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    let before = versions(&h).await.len();
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    assert_eq!(versions(&h).await.len(), before);
}

#[tokio::test]
async fn history_records_unset_and_import_origins() {
    let h = with_app().await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "A": "1" }, "import": true }),
    )
    .await;
    put_env(&h, As::Root, "loja", json!({ "unset": ["A"] })).await;
    let list = versions(&h).await;
    assert_eq!(list[0]["origin"], "unset");
    assert_eq!(names(&list[0]["removed"]), ["A"]);
    assert_eq!(list[1]["origin"], "import");
}

#[tokio::test]
async fn diff_defaults_the_target_to_the_latest_and_never_shows_values() {
    let h = with_app().await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "A": SECRET_VALUE } }),
    )
    .await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "A": OTHER_VALUE, "B": "2" } }),
    )
    .await;
    let latest = versions(&h).await[0]["version"].as_u64().unwrap();
    let reply = get(
        &h,
        As::Root,
        &format!("/v1/apps/loja/env/diff?from={}", latest - 1),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["to"], latest);
    assert_eq!(names(&reply.body["added"]), ["B"]);
    assert_eq!(names(&reply.body["changed"]), ["A"]);
    let text = reply.body.to_string();
    assert!(!text.contains(SECRET_VALUE) && !text.contains(OTHER_VALUE));
}

#[tokio::test]
async fn diff_of_an_unknown_version_is_not_found() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    let reply = get(&h, As::Root, "/v1/apps/loja/env/diff?from=999").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rollback_restores_the_file_and_appends_a_new_version() {
    let h = with_app().await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "API_KEY": SECRET_VALUE } }),
    )
    .await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "API_KEY": OTHER_VALUE } }),
    )
    .await;
    let before = versions(&h).await;
    let target = before[1]["version"].as_u64().unwrap() as u32;
    let reply = rollback(&h, As::Root, target, "loja", false).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["restored_from"], target);
    assert_eq!(names(&reply.body["changed"]), ["API_KEY"]);
    let text = std::fs::read_to_string(env_file(&h)).unwrap();
    assert!(text.contains(SECRET_VALUE) && !text.contains(OTHER_VALUE));
    let after = versions(&h).await;
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after[0]["origin"], "rollback");
    assert_eq!(after[0]["restored_from"], target);
    assert_eq!(h.services.restarts.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn rollback_with_restart_restarts_the_app() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "2" } })).await;
    let reply = rollback(&h, As::Root, 1, "loja", true).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(h.services.restarts.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn rollback_is_audited_without_values_and_emits_an_env_changed_event() {
    let h = with_app().await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "API_KEY": SECRET_VALUE } }),
    )
    .await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "API_KEY": OTHER_VALUE } }),
    )
    .await;
    rollback(&h, As::Root, 1, "loja", false).await;
    let trail = get(&h, As::Root, "/v1/audit?limit=50").await;
    let entry = trail.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["operation"] == "app.env.rollback")
        .expect("registro de app.env.rollback");
    assert_eq!(entry["params"]["to_version"], 1);
    let text = trail.body.to_string();
    assert!(!text.contains(SECRET_VALUE) && !text.contains(OTHER_VALUE));
    let events = get(&h, As::Root, "/v1/apps/loja/events").await;
    assert!(
        events.body.to_string().contains("version 1 restored"),
        "{:?}",
        events.body
    );
}

#[tokio::test]
async fn rollback_with_a_wrong_confirmation_is_a_bad_request_and_changes_nothing() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "2" } })).await;
    let before = std::fs::read_to_string(env_file(&h)).unwrap();
    let count = versions(&h).await.len();
    let reply = rollback(&h, As::Root, 1, "outra", false).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_eq!(std::fs::read_to_string(env_file(&h)).unwrap(), before);
    assert_eq!(versions(&h).await.len(), count);
}

#[tokio::test]
async fn rollback_to_an_unknown_version_is_not_found() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    let reply = rollback(&h, As::Root, 999, "loja", false).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{:?}", reply.body);
}

#[tokio::test]
async fn history_routes_follow_the_env_permissions() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    let reader = As::Bearer("segredo-leitor");
    assert_eq!(
        get(
            &h,
            As::Bearer("segredo-leitor"),
            "/v1/apps/loja/env/history"
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        rollback(&h, reader, 1, "loja", false).await.status,
        StatusCode::FORBIDDEN
    );
    let nobody = get(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/apps/loja/env/history",
    )
    .await;
    let missing = get(
        &h,
        As::Bearer("segredo-sem-papel"),
        "/v1/apps/nao-existe/env/history",
    )
    .await;
    assert_eq!(nobody.status, StatusCode::NOT_FOUND);
    assert_eq!(nobody.body, missing.body);
    let operator = get(
        &h,
        As::Bearer("segredo-operador"),
        "/v1/apps/loja/env/history",
    )
    .await;
    // `app.env` belongs to the admin: the operator manages the app, but does not see the env history.
    assert_eq!(operator.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn retention_keeps_only_the_latest_versions() {
    let h = harness_with_retention(3);
    assign(&h, "mcp:operador", "operator").await;
    call(
        &h,
        As::Root,
        Method::POST,
        "/v1/apps",
        Some(json!({ "name": "loja", "port": 9100, "memory_max_mb": 64, "cpu_quota_percent": 50 })),
    )
    .await;
    for n in 0..6 {
        put_env(
            &h,
            As::Root,
            "loja",
            json!({ "set": { "K": n.to_string() } }),
        )
        .await;
    }
    let list = versions(&h).await;
    assert_eq!(list.len(), 3);
    // The first change creates the baseline (v1); the six changes go up to v7.
    assert_eq!(list[0]["version"], 7);
    assert_eq!(list[2]["version"], 5);
}

#[tokio::test]
async fn seeding_is_idempotent_and_the_key_file_is_private() {
    let h = with_app().await;
    put_env(&h, As::Root, "loja", json!({ "set": { "A": "1" } })).await;
    assert_eq!(h.manager.seed_env_history().unwrap(), 0);
    let count = versions(&h).await.len();
    h.manager.seed_env_history().unwrap();
    assert_eq!(versions(&h).await.len(), count);
    let mode = std::fs::metadata(h.dir.join("history.key"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn export_lists_the_current_env_names_and_never_the_values() {
    let h = with_app().await;
    put_env(
        &h,
        As::Root,
        "loja",
        json!({ "set": { "ZETA": SECRET_VALUE, "ALFA": "1" } }),
    )
    .await;
    let reply = get(&h, As::Root, "/v1/apps/loja/export").await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let toml = reply.body["toml"].as_str().unwrap();
    assert!(toml.contains(r#"expect = ["ALFA", "ZETA"]"#), "{toml}");
    assert!(!toml.contains(SECRET_VALUE));
}
