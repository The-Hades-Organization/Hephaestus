//! Managed database routes through `tower::oneshot`, with fake `PgAdmin`, health probe and systemd: restore
//! confirmation, hidden 404 and 403, env that does not leak the password, backup and restore with rollback.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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
use hephaestus_core::postgres::backups::RetentionPolicy;
use hephaestus_core::postgres::runner::{CommandOutput, CommandRunner, CommandSpec, RunError};
use hephaestus_core::postgres::secret::{Password, RandomSource};
use hephaestus_core::postgres::service::PostgresService;
use hephaestus_core::postgres::{DbIdent, DbStatus, HealthProbe, PgAdmin, PostgresSettings};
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
const ROOT_UID: u32 = 0;
const APP: &str = "loja";
const DB_PATH: &str = "/v1/apps/loja/database";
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

/// Fake database: the "content" is a string that the dump writes and the restore reads back.
#[derive(Default)]
struct FakeAdmin {
    state: Mutex<AdminState>,
}

#[derive(Default)]
struct AdminState {
    exists: bool,
    content: String,
    passwords: Vec<String>,
    restores: u32,
    fail_next_restore: bool,
}

impl FakeAdmin {
    fn set_content(&self, content: &str) {
        self.state.lock().unwrap().content = content.to_string();
    }
    fn content(&self) -> String {
        self.state.lock().unwrap().content.clone()
    }
    fn restores(&self) -> u32 {
        self.state.lock().unwrap().restores
    }
    fn passwords(&self) -> Vec<String> {
        self.state.lock().unwrap().passwords.clone()
    }
    fn fail_next_restore(&self) {
        self.state.lock().unwrap().fail_next_restore = true;
    }
}

impl PgAdmin for FakeAdmin {
    fn status(&self, _ident: &DbIdent) -> Result<DbStatus, CoreError> {
        let state = self.state.lock().unwrap();
        Ok(DbStatus {
            role_exists: state.exists,
            size_bytes: state.exists.then(|| state.content.len() as u64),
        })
    }
    fn provision(
        &self,
        _ident: &DbIdent,
        _status: &DbStatus,
        password: &Password,
    ) -> Result<(), CoreError> {
        let mut state = self.state.lock().unwrap();
        state.exists = true;
        state.content = "v1".to_string();
        state.passwords.push(password.expose().to_string());
        Ok(())
    }
    fn dump(&self, _ident: &DbIdent, dest: &Path) -> Result<(), CoreError> {
        let content = self.state.lock().unwrap().content.clone();
        std::fs::write(dest, content)?;
        Ok(())
    }
    fn drop_database(&self, _ident: &DbIdent) -> Result<(), CoreError> {
        let mut state = self.state.lock().unwrap();
        state.exists = false;
        state.content.clear();
        Ok(())
    }
    fn restore(&self, _ident: &DbIdent, src: &Path) -> Result<(), CoreError> {
        let mut state = self.state.lock().unwrap();
        state.restores += 1;
        if std::mem::take(&mut state.fail_next_restore) {
            return Err(CoreError::Internal("pg_restore falhou".into()));
        }
        state.content = std::fs::read_to_string(src)?;
        Ok(())
    }
}

struct AlwaysHealthy;

impl HealthProbe for AlwaysHealthy {
    fn wait_healthy(&self, _port: u16, _attempts: u32) -> bool {
        true
    }
}

/// Without an offsite copy configured, the runner is never called.
struct NoRunner;

impl CommandRunner for NoRunner {
    fn run(&self, _spec: &CommandSpec) -> Result<CommandOutput, RunError> {
        Err(RunError::Spawn("sem comandos externos nos testes".into()))
    }
}

struct StepRandom(Mutex<u8>);

impl RandomSource for StepRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CoreError> {
        let mut next = self.0.lock().unwrap();
        for byte in buf {
            *byte = *next;
            *next = next.wrapping_add(7);
        }
        Ok(())
    }
}

struct Harness {
    unix: Router,
    http: Router,
    admin: Arc<FakeAdmin>,
    dir: PathBuf,
}

impl Harness {
    fn env_file(&self) -> PathBuf {
        self.dir.join("apps").join(APP).join("env")
    }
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

fn settings(dir: &Path) -> PostgresSettings {
    PostgresSettings {
        admin_user: "hephaestus".into(),
        socket_dir: dir.join("sock"),
        bin_dir: None,
        backup_dir: dir.join("backups"),
        default_backup_hour_utc: 3,
        app_backup_hours: Default::default(),
        retention: RetentionPolicy {
            daily: 7,
            weekly: 4,
        },
        offsite_command: None,
        offsite_timeout: Duration::from_secs(5),
        command_timeout: Duration::from_secs(5),
        health_attempts: 1,
    }
}

fn harness() -> Harness {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hph-pg-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let passwd = dir.join("passwd");
    std::fs::write(&passwd, "root:x:0:0::/root:/bin/sh\n").unwrap();
    let clock = fixed_clock();
    let admin = Arc::new(FakeAdmin::default());
    let postgres = PostgresService::new(
        settings(&dir),
        admin.clone(),
        Arc::new(NoRunner),
        Arc::new(AlwaysHealthy),
        Arc::new(StepRandom(Mutex::new(0))),
    )
    .unwrap();
    let manager = Manager::new(ManagerDeps {
        db: Db::open_in_memory(&clock).unwrap(),
        clock,
        apps_root: AppsRoot::open(&dir.join("apps")).unwrap(),
        services: Arc::new(FakeServices::default()),
        users: Arc::new(FakeUsers),
        reserved_ports: vec![8787],
    })
    .unwrap()
    .with_postgres(Arc::new(postgres));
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
    Harness {
        unix,
        http,
        admin,
        dir,
    }
}

/// Who makes the call.
enum As<'a> {
    /// Unix socket, with the uid that the kernel would report.
    Uid(Option<u32>),
    /// HTTP with `Authorization: Bearer <secret>`.
    Bearer(&'a str),
    /// HTTP without a credential.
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

/// App `loja` created, with operator and reader, but no database yet.
async fn with_app() -> Harness {
    let h = harness();
    assign(&h, "mcp:operador", "operator").await;
    assign(&h, "mcp:leitor", "reader").await;
    let reply = post(&h, root(), "/v1/apps", &new_app(APP, 9001)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    h
}

/// App with a provisioned database.
async fn with_database() -> Harness {
    let h = with_app().await;
    let reply = post(&h, root(), DB_PATH, &json!({})).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    h
}

async fn manual_backup(h: &Harness) -> String {
    let reply = post(h, root(), &format!("{DB_PATH}/backups"), &json!({})).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().to_string()
}

async fn audit_entry(h: &Harness, operation: &str) -> Option<Value> {
    let trail = get(h, root(), "/v1/audit?limit=200").await;
    trail.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["operation"] == operation)
        .cloned()
}

#[tokio::test]
async fn provision_writes_the_url_to_the_env_without_leaking_the_password() {
    let h = with_app().await;
    let env = h.env_file();
    let mut kept = std::fs::read_to_string(&env).unwrap();
    kept.push_str("MANTIDA=1\n");
    std::fs::write(&env, kept).unwrap();

    let reply = post(&h, root(), DB_PATH, &json!({})).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    assert_eq!(reply.body["name"], "app_loja");
    assert_eq!(reply.body["role"], "app_loja");

    let password = h.admin.passwords().pop().expect("senha gerada");
    let text = std::fs::read_to_string(&env).unwrap();
    assert!(text.contains("MANTIDA=1"), "chaves existentes preservadas");
    assert!(text.contains("DATABASE_URL="));
    assert!(text.contains(&password));
    let mode = std::fs::metadata(&env).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(!reply.body.to_string().contains(&password));

    let shown = get(&h, root(), DB_PATH).await;
    assert_eq!(shown.status, StatusCode::OK);
    assert!(!shown.body.to_string().contains(&password));
    let trail = audit_entry(&h, "database.provision").await.unwrap();
    assert_eq!(trail["result"], "ok");
    assert!(!trail.to_string().contains(&password));
}

#[tokio::test]
async fn provisioning_twice_keeps_the_password_and_answers_200() {
    let h = with_database().await;
    let before = std::fs::read_to_string(h.env_file()).unwrap();
    let again = post(&h, root(), DB_PATH, &json!({})).await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    assert_eq!(std::fs::read_to_string(h.env_file()).unwrap(), before);
    assert_eq!(h.admin.passwords().len(), 1);
}

#[tokio::test]
async fn hidden_app_is_404_and_reader_cannot_change_the_database() {
    let h = with_database().await;
    for (method, path) in [
        (Method::GET, DB_PATH),
        (Method::POST, DB_PATH),
        (Method::GET, "/v1/apps/loja/database/backups"),
        (Method::POST, "/v1/apps/loja/database/backups"),
    ] {
        let who = As::Bearer("segredo-sem-papel");
        let body = (method == Method::POST).then(|| b"{}".to_vec());
        let reply = call(&h, who, method.clone(), path, body).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method} {path}");
    }

    let reader = || As::Bearer("segredo-leitor");
    assert_eq!(get(&h, reader(), DB_PATH).await.status, StatusCode::OK);
    for path in [DB_PATH, "/v1/apps/loja/database/backups"] {
        let reply = post(&h, reader(), path, &json!({})).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    let restore = post(
        &h,
        reader(),
        "/v1/apps/loja/database/restore",
        &json!({ "backup": "x", "confirm": APP }),
    )
    .await;
    assert_eq!(restore.status, StatusCode::FORBIDDEN);
    assert_eq!(h.admin.restores(), 0);
}

#[tokio::test]
async fn database_of_an_unprovisioned_app_is_not_found() {
    let h = with_app().await;
    assert_eq!(get(&h, root(), DB_PATH).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn backup_is_listed_newest_first_and_audited() {
    let h = with_database().await;
    let id = manual_backup(&h).await;
    let list = get(
        &h,
        As::Bearer("segredo-leitor"),
        "/v1/apps/loja/database/backups",
    )
    .await;
    assert_eq!(list.status, StatusCode::OK);
    let backups = list.body["backups"].as_array().unwrap();
    assert_eq!(backups.len(), 1);
    assert_eq!(backups[0]["id"], id.as_str());
    assert_eq!(backups[0]["kind"], "manual");
    assert_eq!(backups[0]["size_bytes"], 2);
    let shown = get(&h, root(), DB_PATH).await;
    assert_eq!(shown.body["last_backup"]["id"], id.as_str());
    assert_eq!(
        audit_entry(&h, "database.backup").await.unwrap()["result"],
        "ok"
    );
}

#[tokio::test]
async fn restore_with_wrong_confirmation_changes_nothing_and_is_audited() {
    let h = with_database().await;
    let id = manual_backup(&h).await;
    h.admin.set_content("v2");
    let reply = post(
        &h,
        root(),
        "/v1/apps/loja/database/restore",
        &json!({ "backup": id, "confirm": "outra" }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply.code(),
        Some(error_code(ErrorCode::InvalidRequest).as_str())
    );
    assert_eq!(h.admin.restores(), 0);
    assert_eq!(h.admin.content(), "v2");
    let list = get(&h, root(), "/v1/apps/loja/database/backups").await;
    assert_eq!(
        list.body["backups"].as_array().unwrap().len(),
        1,
        "sem dump de segurança"
    );
    let entry = audit_entry(&h, "database.restore")
        .await
        .expect("tentativa auditada");
    assert_eq!(entry["result"], error_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn restore_brings_the_old_content_back_and_keeps_a_safety_dump() {
    let h = with_database().await;
    let id = manual_backup(&h).await;
    h.admin.set_content("v2-mais-novo");
    let reply = post(
        &h,
        root(),
        "/v1/apps/loja/database/restore",
        &json!({ "backup": id, "confirm": APP }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["restored_backup"], id.as_str());
    assert_eq!(reply.body["healthy"], true);
    assert_eq!(h.admin.content(), "v1");
    let safety = reply.body["safety_backup"].as_str().unwrap();
    let list = get(&h, root(), "/v1/apps/loja/database/backups").await;
    let ids: Vec<&str> = list.body["backups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&safety), "{ids:?}");
    assert_eq!(
        audit_entry(&h, "database.restore").await.unwrap()["result"],
        "ok"
    );
}

#[tokio::test]
async fn failed_restore_rolls_back_to_the_previous_state_and_restarts_the_app() {
    let h = with_database().await;
    let started = post(&h, root(), "/v1/apps/loja/start", &json!({})).await;
    assert_eq!(started.status, StatusCode::OK, "{:?}", started.body);
    let id = manual_backup(&h).await;
    h.admin.set_content("v2-antes-do-restore");
    h.admin.fail_next_restore();
    let reply = post(
        &h,
        root(),
        "/v1/apps/loja/database/restore",
        &json!({ "backup": id, "confirm": APP }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{:?}", reply.body);
    assert_eq!(
        h.admin.content(),
        "v2-antes-do-restore",
        "voltou ao estado anterior"
    );
    assert_eq!(h.admin.restores(), 2, "restore falho e depois a volta");
    let app = get(&h, root(), "/v1/apps/loja").await;
    assert_eq!(app.body["observed_state"], "running", "app subiu de novo");
    let entry = audit_entry(&h, "database.restore").await.unwrap();
    assert_eq!(entry["result"], error_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn database_routes_refuse_a_request_without_identity() {
    let h = with_database().await;
    for (method, path) in [
        (Method::GET, DB_PATH),
        (Method::POST, DB_PATH),
        (Method::GET, "/v1/apps/loja/database/backups"),
        (Method::POST, "/v1/apps/loja/database/backups"),
        (Method::POST, "/v1/apps/loja/database/restore"),
    ] {
        let reply = call(&h, As::Nobody, method.clone(), path, None).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
}
