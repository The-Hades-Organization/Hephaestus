//! GitHub webhook and pulled release routes through `tower::oneshot`, with an in-memory release
//! source: HMAC signature, event, repository, deduplication, ping and the remote listing.

use std::collections::HashMap;
use std::io::Write;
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
use hephaestus_core::deploy::github::{
    GithubSource, ReleaseSource, RemoteAsset, RemoteRelease, Secret,
};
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
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const SECRET: &str = "segredo-do-webhook";
const REPO: &str = "acme/loja";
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

/// One release (`v1.0.0`) with a binary and `SHA256SUMS`; the asset's address is its own name.
struct OneRelease {
    files: HashMap<String, Vec<u8>>,
}

impl OneRelease {
    fn new(tag: &str) -> Self {
        let arch = host_arch().expect("arquitetura suportada");
        let name = format!("loja-{tag}-{}", arch.as_str());
        let mut binary = elf();
        binary.extend_from_slice(tag.as_bytes());
        let sums = format!("{}  {name}\n", hex(&Sha256::digest(&binary)));
        Self {
            files: HashMap::from([
                (name, binary),
                ("SHA256SUMS".to_string(), sums.into_bytes()),
            ]),
        }
    }

    fn release(&self, tag: &str) -> RemoteRelease {
        RemoteRelease {
            tag: tag.to_string(),
            published_at: Some("2026-11-01T10:00:00Z".to_string()),
            prerelease: false,
            assets: self
                .files
                .iter()
                .map(|(name, bytes)| RemoteAsset {
                    name: name.clone(),
                    size: bytes.len() as u64,
                    url: name.clone(),
                })
                .collect(),
        }
    }
}

impl ReleaseSource for OneRelease {
    fn list(&self, _: &GithubSource, _: usize) -> Result<Vec<RemoteRelease>, CoreError> {
        Ok(vec![self.release("v1.0.0")])
    }
    fn resolve(&self, _: &GithubSource, tag: &str) -> Result<RemoteRelease, CoreError> {
        if tag == "latest" || tag == "v1.0.0" {
            Ok(self.release("v1.0.0"))
        } else {
            Err(CoreError::source(
                ErrorCode::ReleaseNotFound,
                "release not found",
            ))
        }
    }
    fn download(
        &self,
        _: &GithubSource,
        asset: &RemoteAsset,
        _: u64,
        sink: &mut dyn Write,
    ) -> Result<(), CoreError> {
        sink.write_all(&self.files[&asset.url])
            .map_err(|e| CoreError::Unavailable(e.to_string()))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn elf() -> Vec<u8> {
    let x86 = std::env::consts::ARCH == "x86_64";
    let machine: u16 = if x86 { 62 } else { 183 };
    let mut bytes = vec![0_u8; 64];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[16..18].copy_from_slice(&3_u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes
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

fn harness(with_secret: bool, workflow_run: bool) -> Harness {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hph-hooks-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let passwd = dir.join("passwd");
    std::fs::write(&passwd, "root:x:0:0::/root:/bin/sh\n").unwrap();
    let clock: Clock = Arc::new(|| 1_700_000_000_000);
    let mut settings = DeploySettings::new(host_arch().expect("arquitetura suportada"));
    let mut github = GithubSource::new(REPO, "loja-{tag}-{arch}", None).unwrap();
    if with_secret {
        github.webhook_secret = Some(Secret::new(SECRET.to_string()));
        github.webhook_workflow_run = workflow_run;
    }
    settings.apps.entry("loja".to_string()).or_default().github = Some(github);
    let runtime = DeployRuntime {
        settings,
        probe: Arc::new(HttpProbe),
        migrations: Arc::new(CommandMigration),
        caddy: None,
        locks: AppLocks::default(),
        releases: Arc::new(OneRelease::new("v1.0.0")),
        connections: Arc::new(hephaestus_core::deploy::connections::ProcNetCounter),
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
    let tokens = [TokenConfig {
        name: "operador".to_string(),
        kind: TokenKind::Mcp,
        sha256: sha256_hex("segredo-operador"),
        role: None,
    }];
    let http = router::build(
        state,
        Authenticator::Http(Arc::new(TokenTable::from_config(&tokens))),
        limits,
    );
    Harness { unix, http, dir }
}

struct Reply {
    status: StatusCode,
    body: Value,
}

async fn call(router: &Router, request: Request<Body>) -> Reply {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), READ_CAP).await.unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Reply { status, body }
}

async fn root(h: &Harness, method: Method, path: &str, body: Option<Value>) -> Reply {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(PeerUid(Some(0))));
    call(&h.unix, request).await
}

fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex(&mac.finalize().into_bytes()))
}

async fn hook(
    h: &Harness,
    app: &str,
    event: &str,
    delivery: Option<&str>,
    signature: Option<String>,
    payload: &Value,
) -> Reply {
    let body = payload.to_string().into_bytes();
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(format!("/v1/hooks/github/{app}"))
        .header("x-github-event", event);
    if let Some(delivery) = delivery {
        builder = builder.header("x-github-delivery", delivery);
    }
    if let Some(signature) = signature {
        builder = builder.header("x-hub-signature-256", signature);
    }
    let request = builder.body(Body::from(body)).unwrap();
    call(&h.http, request).await
}

async fn signed_hook(h: &Harness, event: &str, delivery: Option<&str>, payload: &Value) -> Reply {
    let signature = sign(SECRET, payload.to_string().as_bytes());
    hook(h, "loja", event, delivery, Some(signature), payload).await
}

async fn with_app(with_secret: bool) -> Harness {
    create_app(harness(with_secret, false)).await
}

async fn create_app(h: Harness) -> Harness {
    let app = json!({ "name": "loja", "port": 8080, "memory_max_mb": 64, "cpu_quota_percent": 50 });
    let reply = root(&h, Method::POST, "/v1/apps", Some(app)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    h
}

fn published(repo: &str, tag: &str) -> Value {
    // GitHub sends many more fields than the daemon reads, and can add others.
    json!({
        "action": "published",
        "repository": { "full_name": repo, "made_up": 1 },
        "release": { "tag_name": tag, "draft": false, "prerelease": false, "made_up": 1 },
        "made_up": { "nested": [1] }
    })
}

/// Waits for the background deploy to appear in the release list (it runs after the 202 answer).
async fn installed_versions(h: &Harness) -> Vec<String> {
    for _ in 0..100 {
        let list = root(h, Method::GET, "/v1/apps/loja/releases", None).await;
        let versions: Vec<String> = list.body["releases"]
            .as_array()
            .map(|releases| {
                releases
                    .iter()
                    .filter_map(|r| r["version"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if !versions.is_empty() {
            return versions;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Vec::new()
}

#[tokio::test]
async fn a_signed_release_event_is_accepted_and_deploys_in_the_background() {
    let h = with_app(true).await;
    let reply = signed_hook(&h, "release", Some("d-1"), &published(REPO, "v1.0.0")).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{:?}", reply.body);
    assert_eq!(reply.body["status"], "accepted");
    assert_eq!(installed_versions(&h).await, ["v1.0.0"]);
}

#[tokio::test]
async fn a_repeated_delivery_id_does_not_deploy_twice() {
    let h = with_app(true).await;
    let payload = published(REPO, "v1.0.0");
    assert_eq!(
        signed_hook(&h, "release", Some("d-2"), &payload)
            .await
            .status,
        StatusCode::ACCEPTED
    );
    installed_versions(&h).await;
    // Gives the background task time to close the delivery as finished before the repeat.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let again = signed_hook(&h, "release", Some("d-2"), &payload).await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.body["status"], "duplicate");
}

#[tokio::test]
async fn a_bad_or_missing_signature_is_401_and_nothing_deploys() {
    let h = with_app(true).await;
    let payload = published(REPO, "v1.0.0");
    let wrong = hook(
        &h,
        "loja",
        "release",
        Some("d-3"),
        Some(sign("outro-segredo", payload.to_string().as_bytes())),
        &payload,
    )
    .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let missing = hook(&h, "loja", "release", Some("d-3"), None, &payload).await;
    assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let list = root(&h, Method::GET, "/v1/apps/loja/releases", None).await;
    assert_eq!(list.body["releases"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_signed_delivery_from_another_repository_is_refused() {
    let h = with_app(true).await;
    let reply = signed_hook(
        &h,
        "release",
        Some("d-4"),
        &published("intruso/loja", "v1.0.0"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn ping_answers_pong_and_unhandled_events_are_ignored() {
    let h = with_app(true).await;
    let ping = signed_hook(&h, "ping", None, &json!({ "zen": "x" })).await;
    assert_eq!(ping.status, StatusCode::OK);
    assert_eq!(ping.body["status"], "pong");
    let push = signed_hook(
        &h,
        "push",
        Some("d-5"),
        &json!({ "repository": { "full_name": REPO } }),
    )
    .await;
    assert_eq!(push.status, StatusCode::ACCEPTED);
    assert_eq!(push.body["status"], "ignored");
    let draft = json!({
        "action": "published",
        "repository": { "full_name": REPO },
        "release": { "tag_name": "v1.0.0", "draft": true, "prerelease": false }
    });
    let reply = signed_hook(&h, "release", Some("d-6"), &draft).await;
    assert_eq!(reply.body["status"], "ignored");
}

#[tokio::test]
async fn a_delivery_without_an_id_is_a_bad_request() {
    let h = with_app(true).await;
    let reply = signed_hook(&h, "release", None, &published(REPO, "v1.0.0")).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_unknown_app_looks_the_same_as_an_app_without_webhook() {
    let h = with_app(true).await;
    let payload = published(REPO, "v1.0.0");
    let signature = Some(sign(SECRET, payload.to_string().as_bytes()));
    let unknown = hook(&h, "nada", "release", Some("d-7"), signature, &payload).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn without_a_configured_secret_the_route_does_not_exist() {
    let h = with_app(false).await;
    let payload = published(REPO, "v1.0.0");
    let signature = Some(sign(SECRET, payload.to_string().as_bytes()));
    let reply = hook(&h, "loja", "release", Some("d-8"), signature, &payload).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_remote_listing_and_the_pull_route_work_for_an_authorized_caller() {
    let h = with_app(false).await;
    let list = root(&h, Method::GET, "/v1/apps/loja/releases/remote", None).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    assert_eq!(list.body["repo"], REPO);
    assert_eq!(list.body["releases"][0]["tag"], "v1.0.0");
    assert_eq!(list.body["releases"][0]["installed"], false);
    let pull = root(
        &h,
        Method::POST,
        "/v1/apps/loja/releases/pull",
        Some(json!({ "release": "latest" })),
    )
    .await;
    assert_eq!(pull.status, StatusCode::CREATED, "{:?}", pull.body);
    assert_eq!(pull.body["current"], "v1.0.0");
    let missing = root(
        &h,
        Method::POST,
        "/v1/apps/loja/releases/pull",
        Some(json!({ "release": "v9.9.9" })),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{:?}", missing.body);
    assert_eq!(missing.body["code"], "release_not_found");
}

fn finished_run(event: Option<&str>, head: Option<&str>) -> Value {
    let mut run = json!({ "conclusion": "success", "head_branch": "v1.0.0" });
    if let Some(event) = event {
        run["event"] = event.into();
    }
    if let Some(head) = head {
        run["head_repository"] = json!({ "full_name": head });
    }
    json!({
        "action": "completed",
        "repository": { "full_name": REPO },
        "workflow_run": run
    })
}

#[tokio::test]
async fn a_run_from_a_fork_or_a_pull_request_never_deploys() {
    let h = create_app(harness(true, true)).await;
    let cases = [
        (Some("pull_request"), Some("mallory/loja")),
        (Some("push"), Some("mallory/loja")),
        (Some("pull_request"), Some(REPO)),
        (Some("pull_request_target"), Some(REPO)),
        (Some("push"), None),
        (None, Some(REPO)),
    ];
    for (n, (event, head)) in cases.into_iter().enumerate() {
        let id = format!("fork-{n}");
        let reply = signed_hook(&h, "workflow_run", Some(&id), &finished_run(event, head)).await;
        assert_eq!(reply.body["status"], "ignored", "{event:?} {head:?}");
    }
}

#[tokio::test]
async fn a_run_of_a_tag_pushed_to_the_repository_still_deploys() {
    let h = create_app(harness(true, true)).await;
    let run = finished_run(Some("push"), Some(REPO));
    let reply = signed_hook(&h, "workflow_run", Some("tag-1"), &run).await;
    assert_eq!(reply.body["status"], "accepted", "{:?}", reply.body);
    assert_eq!(installed_versions(&h).await, ["v1.0.0"]);
}

/// Request through Caddy: the socket is loopback and the origin comes in `X-Forwarded-For`.
async fn hook_from(
    h: &Harness,
    app: &str,
    ip: &str,
    secret: &str,
    body: Body,
    raw: &[u8],
) -> Reply {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("/v1/hooks/github/{app}"))
        .header("x-github-event", "ping")
        .header("x-forwarded-for", ip)
        .header("x-hub-signature-256", sign(secret, raw))
        .body(body)
        .unwrap();
    let socket: std::net::SocketAddr = "127.0.0.1:5000".parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(socket));
    call(&h.http, request).await
}

#[tokio::test]
async fn bad_signatures_never_block_a_real_delivery_even_from_the_same_address() {
    let h = with_app(true).await;
    let mut last = StatusCode::OK;
    for _ in 0..100 {
        last = hook_from(&h, "loja", "203.0.113.9", "errado", Body::from("{}"), b"{}")
            .await
            .status;
    }
    assert_eq!(last, StatusCode::UNAUTHORIZED);
    let real = hook_from(&h, "loja", "203.0.113.9", SECRET, Body::from("{}"), b"{}").await;
    assert_eq!(real.status, StatusCode::OK);
}

fn stall(h: &Arc<Harness>, ip: String) -> tokio::task::JoinHandle<Reply> {
    let h = Arc::clone(h);
    tokio::spawn(async move {
        let body = Body::from_stream(tokio_stream::pending::<Result<Vec<u8>, CoreError>>());
        hook_from(&h, "loja", &ip, SECRET, body, b"{}").await
    })
}

#[tokio::test(start_paused = true)]
async fn stalled_bodies_delay_a_real_delivery_but_do_not_refuse_it() {
    let h = Arc::new(with_app(true).await);
    let mut stalled: Vec<_> = (0..4)
        .flat_map(|n| (0..4).map(move |_| format!("198.51.100.{n}")))
        .map(|ip| stall(&h, ip))
        .collect();
    // A machine with a whole /64 counts as a single address.
    stalled.extend((0..40).map(|n| stall(&h, format!("2001:db8::{n:x}"))));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let real = hook_from(&h, "loja", "203.0.113.9", SECRET, Body::from("{}"), b"{}").await;
    assert_eq!(real.status, StatusCode::OK);
    for task in stalled {
        assert_ne!(task.await.unwrap().status, StatusCode::OK);
    }
}

#[tokio::test]
async fn a_request_without_a_signature_is_refused_before_its_body() {
    let h = with_app(true).await;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/v1/hooks/github/loja")
        .body(Body::from_stream(tokio_stream::pending::<
            Result<Vec<u8>, CoreError>,
        >()))
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(1), call(&h.http, request)).await;
    assert_eq!(reply.unwrap().status, StatusCode::UNAUTHORIZED);
}
