//! Deploy routes through `tower::oneshot`: authorization, streamed upload, size limit, listing, rollback and
//! domain. No network or systemd: health from the fake unit, no migration, no Caddy.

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
use hephaestus_core::deploy::http::HttpProbe;
use hephaestus_core::deploy::migrate::CommandMigration;
use hephaestus_core::deploy::{AppLocks, DeployRuntime, DeploySettings, host_arch};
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
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const MAX_RELEASE: u64 = 4096;
const READ_CAP: usize = 1024 * 1024;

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

enum As {
    Root,
    Bearer(&'static str),
    Nobody,
}

struct Reply {
    status: StatusCode,
    body: Value,
}

fn token(name: &str, secret: &str) -> TokenConfig {
    TokenConfig {
        name: name.to_string(),
        kind: TokenKind::Mcp,
        sha256: sha256_hex(secret),
        role: None,
    }
}

fn harness() -> Harness {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hph-deploy-api-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let passwd = dir.join("passwd");
    std::fs::write(&passwd, "root:x:0:0::/root:/bin/sh\n").unwrap();
    let clock: Clock = Arc::new(|| 1_700_000_000_000);
    let mut settings = DeploySettings::new(host_arch().expect("arquitetura suportada"));
    settings.max_release_bytes = MAX_RELEASE;
    let runtime = DeployRuntime {
        settings,
        probe: Arc::new(HttpProbe),
        migrations: Arc::new(CommandMigration),
        caddy: None,
        locks: AppLocks::default(),
        releases: std::sync::Arc::new(hephaestus_core::deploy::github::NoReleaseSource),
        connections: std::sync::Arc::new(hephaestus_core::deploy::connections::ProcNetCounter),
        certificates: Arc::new(hephaestus_core::certificates::NoCertificateProbe),
    };
    let manager = Manager::new(ManagerDeps {
        db: Db::open_in_memory(&clock).unwrap(),
        clock,
        apps_root: AppsRoot::open(&dir.join("apps")).unwrap(),
        services: Arc::new(FakeServices::default()),
        users: Arc::new(FakeUsers),
        reserved_ports: vec![8787],
    })
    .unwrap()
    .with_deploy(Arc::new(runtime));
    let state = AppState::new(manager);
    let limits = Limits {
        request_timeout: Duration::from_secs(5),
        deploy_request_timeout: Duration::from_secs(5),
        max_body_bytes: 1024,
    };
    let unix = router::build(
        state.clone(),
        Authenticator::Unix(Arc::new(UnixAuth {
            allowed_uids: vec![0],
            passwd_file: passwd,
        })),
        limits,
    );
    let tokens = [
        token("operador", "segredo-operador"),
        token("leitor", "segredo-leitor"),
        token("estranho", "segredo-estranho"),
    ];
    let http = router::build(
        state,
        Authenticator::Http(Arc::new(TokenTable::from_config(&tokens))),
        limits,
    );
    Harness { unix, http, dir }
}

async fn send(
    h: &Harness,
    who: As,
    method: Method,
    path: &str,
    headers: &[(&str, String)],
    body: Vec<u8>,
) -> Reply {
    let mut builder = Request::builder().method(method).uri(path);
    for (key, value) in headers {
        builder = builder.header(*key, value);
    }
    let (router, builder) = match who {
        As::Root => (&h.unix, builder),
        As::Bearer(secret) => (
            &h.http,
            builder.header("authorization", format!("Bearer {secret}")),
        ),
        As::Nobody => (&h.http, builder),
    };
    let mut request = builder.body(Body::from(body)).unwrap();
    if matches!(who, As::Root) {
        request
            .extensions_mut()
            .insert(ConnectInfo(PeerUid(Some(0))));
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

async fn json_call(h: &Harness, who: As, method: Method, path: &str, body: Option<Value>) -> Reply {
    let (headers, bytes) = match body {
        Some(value) => (
            vec![("content-type", "application/json".to_string())],
            serde_json::to_vec(&value).unwrap(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    send(h, who, method, path, &headers, bytes).await
}

/// 64-bit ELF header for this machine's architecture (or for the other one, if `other`).
fn elf(other: bool) -> Vec<u8> {
    let x86 = std::env::consts::ARCH == "x86_64";
    let machine: u16 = if x86 != other { 62 } else { 183 };
    let mut bytes = vec![0_u8; 64];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[16..18].copy_from_slice(&3_u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes
}

fn host_arch_name() -> &'static str {
    if std::env::consts::ARCH == "x86_64" {
        "x86_64"
    } else {
        "aarch64"
    }
}

async fn upload(h: &Harness, who: As, version: &str, bytes: Vec<u8>, declare: bool) -> Reply {
    let sha: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut headers = vec![
        ("x-hephaestus-version", version.to_string()),
        ("x-hephaestus-sha256", sha),
        ("x-hephaestus-arch", host_arch_name().to_string()),
    ];
    if declare {
        headers.push(("content-length", bytes.len().to_string()));
    }
    send(
        h,
        who,
        Method::POST,
        "/v1/apps/loja/releases",
        &headers,
        bytes,
    )
    .await
}

async fn with_app() -> Harness {
    let h = harness();
    for (subject, role) in [("mcp:operador", "operator"), ("mcp:leitor", "reader")] {
        let reply = json_call(
            &h,
            As::Root,
            Method::POST,
            "/v1/grants",
            Some(json!({ "op": "assign_role", "subject": subject, "role": role })),
        )
        .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
    let app = json!({ "name": "loja", "port": 8080, "memory_max_mb": 64, "cpu_quota_percent": 50 });
    let reply = json_call(&h, As::Root, Method::POST, "/v1/apps", Some(app)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    h
}

#[tokio::test]
async fn a_streamed_upload_is_created_and_listed_as_current() {
    let h = with_app().await;
    let mut bytes = elf(false);
    bytes.extend(std::iter::repeat_n(7_u8, 2000));
    let reply = upload(&h, As::Bearer("segredo-operador"), "1", bytes, true).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    assert_eq!(reply.body["outcome"], "activated");
    assert_eq!(reply.body["current"], "1");
    let list = json_call(&h, As::Root, Method::GET, "/v1/apps/loja/releases", None).await;
    assert_eq!(list.status, StatusCode::OK);
    let releases = list.body["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["version"], "1");
    assert_eq!(releases[0]["current"], true);
    assert_eq!(releases[0]["size_bytes"], 2064);
}

#[tokio::test]
async fn a_declared_length_over_the_cap_is_413() {
    let h = with_app().await;
    let mut bytes = elf(false);
    bytes.resize(usize::try_from(MAX_RELEASE).unwrap() + 100, 1);
    let reply = upload(&h, As::Root, "1", bytes, true).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(reply.body["code"], "payload_too_large");
}

#[tokio::test]
async fn a_body_over_the_cap_without_content_length_is_413() {
    let h = with_app().await;
    let mut bytes = elf(false);
    bytes.resize(usize::try_from(MAX_RELEASE).unwrap() + 100, 1);
    let reply = upload(&h, As::Root, "1", bytes, false).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    let list = json_call(&h, As::Root, Method::GET, "/v1/apps/loja/releases", None).await;
    assert_eq!(list.body["releases"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn an_elf_of_the_wrong_arch_is_a_bad_request() {
    let h = with_app().await;
    let reply = upload(&h, As::Root, "1", elf(true), true).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_repeated_version_is_409() {
    let h = with_app().await;
    assert_eq!(
        upload(&h, As::Root, "1", elf(false), true).await.status,
        StatusCode::CREATED
    );
    assert_eq!(
        upload(&h, As::Root, "1", elf(false), true).await.status,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn readers_get_403_on_deploy_rollback_and_domain_but_can_list() {
    let h = with_app().await;
    let leitor = || As::Bearer("segredo-leitor");
    assert_eq!(
        upload(&h, leitor(), "1", elf(false), true).await.status,
        StatusCode::FORBIDDEN
    );
    let rollback = json_call(
        &h,
        leitor(),
        Method::POST,
        "/v1/apps/loja/rollback",
        Some(json!({ "release": null })),
    )
    .await;
    assert_eq!(rollback.status, StatusCode::FORBIDDEN);
    let domain = json_call(
        &h,
        leitor(),
        Method::PUT,
        "/v1/apps/loja/domain",
        Some(json!({ "domain": "a.exemplo.com" })),
    )
    .await;
    assert_eq!(domain.status, StatusCode::FORBIDDEN);
    let clear = json_call(&h, leitor(), Method::DELETE, "/v1/apps/loja/domain", None).await;
    assert_eq!(clear.status, StatusCode::FORBIDDEN);
    let list = json_call(&h, leitor(), Method::GET, "/v1/apps/loja/releases", None).await;
    assert_eq!(list.status, StatusCode::OK);
}

#[tokio::test]
async fn a_stranger_gets_404_and_no_token_gets_401() {
    let h = with_app().await;
    let stranger = || As::Bearer("segredo-estranho");
    assert_eq!(
        upload(&h, stranger(), "1", elf(false), true).await.status,
        StatusCode::NOT_FOUND
    );
    let list = json_call(&h, stranger(), Method::GET, "/v1/apps/loja/releases", None).await;
    assert_eq!(list.status, StatusCode::NOT_FOUND);
    let rollback = json_call(
        &h,
        stranger(),
        Method::POST,
        "/v1/apps/loja/rollback",
        Some(json!({ "release": null })),
    )
    .await;
    assert_eq!(rollback.status, StatusCode::NOT_FOUND);
    assert_eq!(
        upload(&h, As::Nobody, "1", elf(false), true).await.status,
        StatusCode::UNAUTHORIZED
    );
    let list = json_call(&h, As::Nobody, Method::GET, "/v1/apps/loja/releases", None).await;
    assert_eq!(list.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rollback_goes_back_to_the_previous_release() {
    let h = with_app().await;
    for version in ["1", "2"] {
        let mut bytes = elf(false);
        bytes.extend_from_slice(version.as_bytes());
        assert_eq!(
            upload(&h, As::Root, version, bytes, true).await.status,
            StatusCode::CREATED
        );
    }
    let reply = json_call(
        &h,
        As::Root,
        Method::POST,
        "/v1/apps/loja/rollback",
        Some(json!({ "release": null })),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["current"], "1");
}

#[tokio::test]
async fn a_domain_without_caddy_is_unavailable() {
    let h = with_app().await;
    let reply = json_call(
        &h,
        As::Root,
        Method::PUT,
        "/v1/apps/loja/domain",
        Some(json!({ "domain": "loja.exemplo.com" })),
    )
    .await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
}
