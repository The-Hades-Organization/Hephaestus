//! The whole panel through `tower::oneshot`: login, logout, CSRF, attempt limit, expired session,
//! authorization (reader, no role), hidden 404 and the screens. Without network or systemd: the
//! `Manager` runs over in-memory SQLite with a fake supervisor.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, phc::PasswordHash};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{CONTENT_TYPE, COOKIE, LOCATION, RETRY_AFTER, SET_COOKIE};
use axum::http::{Method, Request, StatusCode};
use hephaestus_api::{ControlAction, GrantChange, LogLine};
use hephaestus_core::actor::{Actor, Caller};
use hephaestus_core::app::LinuxUser;
use hephaestus_core::env_history::{EnvHistory, EnvHistoryKey};
use hephaestus_core::host::UserProvisioner;
use hephaestus_core::layout::AppsRoot;
use hephaestus_core::logs::{LogQuery, LogSource, LogStream, Next};
use hephaestus_core::manager::{Manager, ManagerDeps};
use hephaestus_core::store::Db;
use hephaestus_core::systemd::{ResourceUsage, ServiceManager, UnitStatus};
use hephaestus_core::{Clock, CoreError};
use hephaestus_painel::{ManagerOps, PanelConfig, PanelState, PanelUser};
use tower::ServiceExt;

const PASSWORD: &str = "senha-de-teste-1";
const SALT: &[u8] = b"saltsaltsalts";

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

/// Three fixed journal lines; it honours only the `lines` of the request. The app `noisy` has as
/// many lines as asked for. `on_open` runs once, at the next reading.
#[derive(Default)]
struct FakeLogs {
    on_open: OnOpen,
}

type OnOpen = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

struct FakeStream(std::collections::VecDeque<LogLine>);

impl LogSource for FakeLogs {
    fn open(
        &self,
        unit: &str,
        query: &LogQuery,
        _now_ms: i64,
    ) -> Result<Box<dyn LogStream>, CoreError> {
        let hook = self.on_open.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        if unit.contains("noisy") {
            let line = |n: usize| LogLine {
                at: format!("2023-11-14T22:14:{:02}.{:03}Z", n / 1_000, n % 1_000),
                message: format!("line {n}"),
            };
            return Ok(Box::new(FakeStream(
                (0..query.lines).rev().map(line).collect(),
            )));
        }
        let all = [
            ("2023-11-14T22:13:20.000Z", "subiu"),
            ("2023-11-14T22:13:21.000Z", "pronto"),
            ("2023-11-14T22:13:22.000Z", "atendendo"),
        ];
        let skip = all.len().saturating_sub(query.lines);
        let mut tail: std::collections::VecDeque<LogLine> = all
            .iter()
            .skip(skip)
            .map(|(at, message)| LogLine {
                at: (*at).into(),
                message: (*message).into(),
            })
            .collect();
        if !query.follow {
            // Like journalctl with `--reverse`: a reading without follow comes newest first.
            tail = tail.into_iter().rev().collect();
        }
        Ok(Box::new(FakeStream(tail)))
    }
}

impl LogStream for FakeStream {
    fn next(&mut self, _wait: Duration) -> Result<Next, CoreError> {
        Ok(self.0.pop_front().map_or(Next::End, Next::Line))
    }
}

struct FakeUsers;

impl UserProvisioner for FakeUsers {
    fn ensure_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
        Ok(())
    }
}

struct Harness {
    app: Router,
    manager: Arc<Manager>,
    dir: PathBuf,
    on_log_open: OnOpen,
}

impl Drop for Harness {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn hash() -> String {
    let hash: PasswordHash = Argon2::default()
        .hash_password_with_salt(PASSWORD.as_bytes(), SALT)
        .unwrap();
    hash.to_string()
}

fn root() -> Caller {
    Caller {
        actor: Actor::cli("root").unwrap(),
        request_id: "teste".into(),
    }
}

fn harness(ttl: Duration) -> Harness {
    harness_with(ttl, false)
}

fn harness_with(ttl: Duration, demo: bool) -> Harness {
    let users = ["ana", "leo", "adm", "sem-papel"]
        .map(|name| PanelUser {
            name: name.into(),
            password_hash: hash(),
        })
        .to_vec();
    harness_users(ttl, demo, users)
}

fn harness_users(ttl: Duration, demo: bool, users: Vec<PanelUser>) -> Harness {
    build_harness(ttl, demo, users, false)
}

/// Same as the default, with the env history on (the key is created in the temporary directory).
fn history_harness() -> Harness {
    let users = ["ana", "leo", "adm", "sem-papel"]
        .map(|name| PanelUser {
            name: name.into(),
            password_hash: hash(),
        })
        .to_vec();
    build_harness(Duration::from_secs(3_600), false, users, true)
}

fn build_harness(ttl: Duration, demo: bool, users: Vec<PanelUser>, history: bool) -> Harness {
    build_harness_with_peers(ttl, demo, users, history, &[])
}

/// `peers` are `(name, url)` pairs; the token file (0600) is created in the temporary directory.
fn build_harness_with_peers(
    ttl: Duration,
    demo: bool,
    users: Vec<PanelUser>,
    history: bool,
    peers: &[(&str, &str)],
) -> Harness {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hph-painel-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let clock: Clock = Arc::new(|| 1_700_000_000_000);
    let on_log_open = OnOpen::default();
    let mut manager = Manager::new(ManagerDeps {
        db: Db::open_in_memory(&clock).unwrap(),
        clock,
        apps_root: AppsRoot::open(&dir.join("apps")).unwrap(),
        services: Arc::new(FakeServices::default()),
        users: Arc::new(FakeUsers),
        reserved_ports: vec![8787],
    })
    .unwrap()
    .with_log_source(Arc::new(FakeLogs {
        on_open: Arc::clone(&on_log_open),
    }));
    if history {
        let key = EnvHistoryKey::load_or_create(&dir.join("env-history.key")).unwrap();
        manager = manager.with_env_history(Arc::new(EnvHistory::new(key, 50).unwrap()));
    }
    let manager = Arc::new(manager);
    for (subject, role) in [
        ("panel:ana", "operator"),
        ("panel:leo", "reader"),
        ("panel:adm", "admin"),
    ] {
        manager
            .change_grants(
                &root(),
                &GrantChange::AssignRole {
                    subject: subject.into(),
                    role: role.into(),
                },
            )
            .unwrap();
    }
    let token_file = dir.join("par.token");
    std::fs::write(&token_file, "segredo-do-par\n").unwrap();
    std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let peers = peers
        .iter()
        .map(|(name, url)| hephaestus_peer::PeerConfig {
            name: (*name).into(),
            url: (*url).into(),
            token_file: token_file.clone(),
            timeout_secs: 2,
            ca_file: None,
        })
        .collect();
    let config = PanelConfig {
        users,
        secure_cookie: true,
        session_ttl: ttl,
        max_sessions: 8,
        demo,
        peers,
    };
    let ops = Arc::new(ManagerOps::new(Arc::clone(&manager)));
    let state = PanelState::with_ops(Arc::clone(&manager), ops, config).unwrap();
    Harness {
        app: hephaestus_painel::router(state),
        manager,
        dir,
        on_log_open,
    }
}

fn default_harness() -> Harness {
    harness(Duration::from_secs(3_600))
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

async fn send(h: &Harness, request: Request<Body>) -> Reply {
    let response = h.app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 1024 * 1024).await.unwrap();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

async fn login(h: &Harness, user: &str, password: &str) -> Reply {
    let body = format!("user={user}&password={password}");
    send(
        h,
        Request::builder()
            .method(Method::POST)
            .uri("/login")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap(),
    )
    .await
}

/// Login through Caddy: the socket is loopback and the origin comes in `X-Forwarded-For`.
async fn login_from(h: &Harness, ip: &str, user: &str, password: &str) -> StatusCode {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/login")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-forwarded-for", ip)
        .body(Body::from(format!("user={user}&password={password}")))
        .unwrap();
    let socket: std::net::SocketAddr = "127.0.0.1:5000".parse().unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(socket));
    send(h, request).await.status
}

/// Logs in and returns the cookie value (`name=value`).
async fn session(h: &Harness, user: &str) -> String {
    let reply = login(h, user, PASSWORD).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let cookie = reply.headers.get(SET_COOKIE).unwrap().to_str().unwrap();
    cookie.split(';').next().unwrap().to_string()
}

async fn get(h: &Harness, cookie: Option<&str>, uri: &str) -> Reply {
    let mut builder = Request::builder().method(Method::GET).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(COOKIE, cookie);
    }
    send(h, builder.body(Body::empty()).unwrap()).await
}

async fn post(h: &Harness, cookie: &str, csrf: Option<&str>, uri: &str) -> Reply {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(COOKIE, cookie);
    if let Some(csrf) = csrf {
        builder = builder.header("x-csrf-token", csrf);
    }
    send(h, builder.body(Body::empty()).unwrap()).await
}

/// The CSRF token comes in the `hx-headers` of the body of any authenticated page.
async fn csrf_of(h: &Harness, cookie: &str) -> String {
    let page = get(h, Some(cookie), "/").await;
    assert_eq!(page.status, StatusCode::OK);
    let marker = "x-csrf-token&quot;: &quot;";
    let alt = "x-csrf-token\": \"";
    let (start, len) = page
        .body
        .find(marker)
        .map(|i| (i, marker.len()))
        .or_else(|| page.body.find(alt).map(|i| (i, alt.len())))
        .expect("token CSRF na página");
    let rest = &page.body[start + len..];
    let end = rest.find(['&', '"']).unwrap();
    rest[..end].to_string()
}

fn create_app(h: &Harness, name: &str, port: u16) {
    let spec = hephaestus_api::CreateAppRequest {
        name: name.into(),
        port,
        memory_max_mb: 64,
        cpu_quota_percent: 50,
        domain: None,
        workdir_data: false,
        linux_user: None,
    };
    h.manager.create_app(&root(), &spec).unwrap();
}

#[tokio::test]
async fn login_sets_a_hardened_cookie_and_redirects_home() {
    let h = default_harness();
    let reply = login(&h, "ana", PASSWORD).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.headers.get(LOCATION).unwrap(), "/");
    let cookie = reply.headers.get(SET_COOKIE).unwrap().to_str().unwrap();
    for part in ["HttpOnly", "SameSite=Strict", "Secure", "Max-Age=3600"] {
        assert!(cookie.contains(part), "{cookie}");
    }
}

#[tokio::test(start_paused = true)]
async fn wrong_password_and_unknown_user_fail_the_same_way_without_a_cookie() {
    let h = default_harness();
    let wrong = login(&h, "ana", "errada").await;
    let unknown = login(&h, "ninguem", "errada").await;
    for reply in [&wrong, &unknown] {
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert!(reply.headers.get(SET_COOKIE).is_none());
    }
    assert_eq!(wrong.body, unknown.body);
}

#[tokio::test(start_paused = true)]
async fn simultaneous_logins_each_get_their_own_verdict() {
    let h = default_harness();
    let (right, ghost_a, ghost_b, wrong) = tokio::join!(
        login(&h, "ana", PASSWORD),
        login(&h, "fantasma-a", PASSWORD),
        login(&h, "fantasma-b", PASSWORD),
        login(&h, "ana", "errada"),
    );
    assert_eq!(right.status, StatusCode::SEE_OTHER);
    for reply in [&ghost_a, &ghost_b, &wrong] {
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert!(reply.headers.get(SET_COOKIE).is_none());
    }
}

/// A name that does not exist is verified against the hash of a real user; even with that user's
/// correct password the result is always a denial (otherwise it would be a login with any name +
/// the admin's password).
#[tokio::test(start_paused = true)]
async fn unknown_user_with_the_first_users_correct_password_is_denied() {
    let h = default_harness();
    for ghost in ["ninguem", "ana2", "ANA", "zzz"] {
        let reply = login(&h, ghost, PASSWORD).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{ghost}");
        assert!(reply.headers.get(SET_COOKIE).is_none(), "{ghost}");
    }
}

#[tokio::test(start_paused = true)]
async fn login_without_any_configured_user_is_always_denied() {
    let h = harness_users(Duration::from_secs(3_600), false, Vec::new());
    for (user, password) in [("ana", PASSWORD), ("", ""), ("admin", "admin")] {
        let reply = login(&h, user, password).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{user}");
        assert!(reply.headers.get(SET_COOKIE).is_none(), "{user}");
    }
}

#[tokio::test(start_paused = true)]
async fn too_many_failures_block_login_even_with_the_right_password() {
    let h = default_harness();
    for _ in 0..5 {
        assert_eq!(
            login(&h, "ana", "errada").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let blocked = login(&h, "ana", PASSWORD).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(blocked.headers.get(RETRY_AFTER).is_some());
}

#[tokio::test(start_paused = true)]
async fn failures_from_one_address_do_not_lock_the_user_out_from_another() {
    let h = default_harness();
    // Addresses of the same /64 are the same address for the limit.
    for n in 0..30 {
        login_from(&h, &format!("2001:db8::{n:x}"), "ana", "errada").await;
    }
    let attacker = login_from(&h, "2001:db8::ffff", "ana", PASSWORD).await;
    assert_eq!(attacker, StatusCode::TOO_MANY_REQUESTS);
    let owner = login_from(&h, "203.0.113.9", "ana", PASSWORD).await;
    assert_eq!(owner, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn pages_without_a_session_redirect_to_login() {
    let h = default_harness();
    for uri in [
        "/",
        "/apps/loja",
        "/audit",
        "/apps/loja/metrics",
        "/apps/loja/health",
    ] {
        let reply = get(&h, None, uri).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(reply.headers.get(LOCATION).unwrap(), "/login");
    }
}

#[tokio::test]
async fn an_expired_session_goes_back_to_login() {
    let h = harness(Duration::from_millis(60));
    let cookie = session(&h, "ana").await;
    assert_eq!(get(&h, Some(&cookie), "/").await.status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(120)).await;
    let reply = get(&h, Some(&cookie), "/").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.headers.get(LOCATION).unwrap(), "/login");
}

#[tokio::test]
async fn logout_ends_the_session_and_clears_the_cookie() {
    let h = default_harness();
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let reply = post(&h, &cookie, Some(&csrf), "/logout").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert!(
        reply
            .headers
            .get(SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(
        get(&h, Some(&cookie), "/").await.status,
        StatusCode::SEE_OTHER
    );
}

#[tokio::test]
async fn state_changing_requests_need_the_csrf_token() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    assert_eq!(
        post(&h, &cookie, None, "/apps/loja/restart").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&h, &cookie, Some("token-errado"), "/apps/loja/restart")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let ok = post(&h, &cookie, Some(&csrf), "/apps/loja/restart").await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER);
    assert_eq!(ok.headers.get("hx-redirect").unwrap(), "/apps/loja");
}

#[tokio::test]
async fn control_runs_through_the_manager_and_unknown_actions_are_404() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    assert_eq!(
        post(&h, &cookie, Some(&csrf), "/apps/loja/start")
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    let page = get(&h, Some(&cookie), "/apps/loja").await;
    assert!(page.body.contains("Active"), "{}", page.body);
    assert_eq!(
        post(&h, &cookie, Some(&csrf), "/apps/loja/apagar")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    // The action is in the trail with the panel actor.
    let audit = get(&h, Some(&cookie), "/audit").await;
    assert!(audit.body.contains("panel:ana"));
    let _ = ControlAction::Start;
}

#[tokio::test]
async fn a_reader_can_look_but_not_act() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "leo").await;
    let csrf = csrf_of(&h, &cookie).await;
    assert_eq!(
        get(&h, Some(&cookie), "/apps/loja").await.status,
        StatusCode::OK
    );
    assert_eq!(
        post(&h, &cookie, Some(&csrf), "/apps/loja/stop")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

/// The header shows the host's RAM in use at the moment, which changes between two requests; the
/// number is left out of the comparison and the rest of the page stays.
fn without_live_ram(body: &str) -> String {
    let mut parts = body.split("RAM ");
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        out.push_str("RAM ");
        out.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit()));
    }
    out
}

#[tokio::test]
async fn an_app_hidden_from_the_user_looks_like_one_that_does_not_exist() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "sem-papel").await;
    let hidden = get(&h, Some(&cookie), "/apps/loja").await;
    let missing = get(&h, Some(&cookie), "/apps/nao-existe").await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    assert_eq!(hidden.status, missing.status);
    assert_eq!(
        without_live_ram(&hidden.body),
        without_live_ram(&missing.body)
    );
    let metrics = get(&h, Some(&cookie), "/apps/loja/metrics").await;
    assert_eq!(metrics.status, StatusCode::NOT_FOUND);
    let health = get(&h, Some(&cookie), "/apps/loja/health").await;
    assert_eq!(health.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn fleet_lists_apps_and_shows_the_empty_state() {
    let h = default_harness();
    let cookie = session(&h, "ana").await;
    let empty = get(&h, Some(&cookie), "/").await;
    assert!(empty.body.contains("No apps yet"));
    create_app(&h, "loja", 3001);
    let fleet = get(&h, Some(&cookie), "/").await;
    assert!(fleet.body.contains("loja"));
}

#[tokio::test]
async fn metrics_page_shows_the_empty_state_and_rejects_a_bad_range() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let page = get(&h, Some(&cookie), "/apps/loja/metrics?range=24h").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("There are no samples"));
    let bad = get(&h, Some(&cookie), "/apps/loja/metrics?range=1y").await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn health_tab_shows_state_with_label_and_glyph_and_rejects_a_bad_range() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let page = get(&h, Some(&cookie), "/apps/loja/health?range=7d").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("No checks"));
    assert!(page.body.contains("There are no checks"));
    assert!(page.body.contains("No incidents"));
    let bad = get(&h, Some(&cookie), "/apps/loja/health?range=1y").await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let fleet = get(&h, Some(&cookie), "/").await;
    assert!(fleet.body.contains("No checks"));
}

#[tokio::test]
async fn audit_shows_the_chain_seal_detail_and_exports() {
    let h = default_harness();
    let cookie = session(&h, "ana").await;
    let page = get(&h, Some(&cookie), "/audit").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("panel:ana"));
    let csv = get(&h, Some(&cookie), "/audit/export?format=csv").await;
    assert_eq!(csv.status, StatusCode::OK);
    assert!(csv.body.starts_with("id,when,who"));
    assert_eq!(
        get(&h, Some(&cookie), "/audit/export?format=xml")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(&h, Some(&cookie), "/audit/999999").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn assets_are_public_and_the_font_route_only_serves_embedded_files() {
    let h = default_harness();
    assert_eq!(
        get(&h, None, "/assets/painel.css").await.status,
        StatusCode::OK
    );
    assert_eq!(
        get(&h, None, "/assets/htmx.min.js").await.status,
        StatusCode::OK
    );
    // The live logs page needs this extension.
    let sse = get(&h, None, "/assets/htmx-ext-sse.js").await;
    assert_eq!(sse.status, StatusCode::OK);
    assert!(sse.body.contains("defineExtension('sse'"));
    assert_eq!(
        get(&h, None, "/assets/fonts/Marcellus-400.woff2")
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        get(&h, None, "/assets/fonts/..%2F..%2Fetc%2Fpasswd")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

async fn post_form(h: &Harness, cookie: &str, csrf: &str, uri: &str, body: &'static str) -> Reply {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(COOKIE, cookie)
        .header("x-csrf-token", csrf)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send(h, request).await
}

#[tokio::test]
async fn env_screen_lists_names_with_redacted_values_and_edits_through_the_manager() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    let env = "/apps/loja/env";
    let set = post_form(
        &h,
        &cookie,
        &csrf,
        env,
        "op=set&name=API_KEY&value=segredo-123",
    )
    .await;
    assert!(
        set.status.is_success() || set.status.is_redirection(),
        "{}",
        set.body
    );
    let page = get(&h, Some(&cookie), env).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("API_KEY"), "{}", page.body);
    assert!(!page.body.contains("segredo-123"));
    assert!(!page.body.contains("Unavailable in this version"));
    let unset = post_form(&h, &cookie, &csrf, env, "op=unset&name=API_KEY").await;
    assert!(unset.status.is_success() || unset.status.is_redirection());
    let page = get(&h, Some(&cookie), env).await;
    assert!(!page.body.contains("API_KEY"));
}

#[tokio::test]
async fn env_needs_the_env_permission_and_hides_missing_apps() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    // The operator reads the app, but `app.env` belongs to the admin.
    for user in ["leo", "ana"] {
        let cookie = session(&h, user).await;
        let csrf = csrf_of(&h, &cookie).await;
        let read = get(&h, Some(&cookie), "/apps/loja/env").await;
        assert_eq!(read.status, StatusCode::FORBIDDEN, "{user}");
        let write = post_form(
            &h,
            &cookie,
            &csrf,
            "/apps/loja/env",
            "op=set&name=PORT&value=1",
        )
        .await;
        assert_eq!(write.status, StatusCode::FORBIDDEN, "{user}");
    }
    let cookie = session(&h, "adm").await;
    let missing = get(&h, Some(&cookie), "/apps/nada/env").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn logs_page_and_stream_read_through_the_manager() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let page = get(&h, Some(&cookie), "/apps/loja/logs").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("Unavailable in this version"));
    let response = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/apps/loja/logs/stream")
                .header(COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut seen = String::new();
    while !seen.contains("atendendo") {
        let chunk = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_stream::StreamExt::next(&mut stream),
        )
        .await
        .expect("o backlog chega sem esperar o poll")
        .expect("fluxo aberto")
        .unwrap();
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(seen.contains("subiu") && seen.contains("pronto"), "{seen}");
}

async fn open_logs(h: &Harness, cookie: &str, app: &str) -> axum::response::Response {
    h.app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/apps/{app}/logs/stream"))
                .header(COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// The task of an ended page notices it on its next turn, so the place takes a moment to be free.
async fn opens_soon(h: &Harness, cookie: &str, app: &str) -> bool {
    for _ in 0..50 {
        if open_logs(h, cookie, app).await.status() == StatusCode::OK {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn live_logs_have_a_limit_and_closing_one_frees_its_place() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let (ana, adm) = (session(&h, "ana").await, session(&h, "adm").await);
    let mut streams = Vec::new();
    for _ in 0..3 {
        let response = open_logs(&h, &ana, "loja").await;
        assert_eq!(response.status(), StatusCode::OK);
        streams.push(response);
    }
    let before = logs_audit_rows(&h);
    let fourth = open_logs(&h, &ana, "loja").await;
    assert_eq!(fourth.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(logs_audit_rows(&h), before);

    // One user cannot take every place, and there are four in total.
    let other = open_logs(&h, &adm, "loja").await;
    assert_eq!(other.status(), StatusCode::OK);
    let fifth = open_logs(&h, &adm, "loja").await;
    assert_eq!(fifth.status(), StatusCode::SERVICE_UNAVAILABLE);

    streams.pop();
    assert!(opens_soon(&h, &ana, "loja").await);
}

#[tokio::test]
async fn a_live_log_page_that_stops_reading_loses_its_place() {
    let h = default_harness();
    create_app(&h, "noisy", 3001);
    let cookie = session(&h, "ana").await;
    let mut unread = Vec::new();
    for _ in 0..3 {
        let response = open_logs(&h, &cookie, "noisy").await;
        assert_eq!(response.status(), StatusCode::OK);
        unread.push(response);
    }
    let refused = open_logs(&h, &cookie, "noisy").await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);

    // The pages fill their buffer and wait; past the send limit their places are free.
    tokio::time::pause();
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::time::resume();
    assert!(opens_soon(&h, &cookie, "noisy").await);
    drop(unread);
}

#[tokio::test]
async fn a_live_log_page_ends_with_the_session() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let (left, stays) = (
        open_logs(&h, &cookie, "loja").await,
        open_logs(&h, &session(&h, "ana").await, "loja").await,
    );
    let out = post(&h, &cookie, Some(&csrf), "/logout").await;
    assert_eq!(out.status, StatusCode::SEE_OTHER);
    let read_to_end = |response: axum::response::Response| {
        tokio::time::timeout(
            Duration::from_secs(5),
            axum::body::to_bytes(response.into_body(), usize::MAX),
        )
    };
    assert!(
        read_to_end(left).await.is_ok(),
        "the page outlived its session"
    );
    // Another session of the same user goes on.
    assert!(read_to_end(stays).await.is_err());
}

#[test]
fn losing_access_during_a_slow_reading_returns_no_lines() {
    use hephaestus_painel::AppOps;
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let ops = ManagerOps::new(Arc::clone(&h.manager));
    let ana = panel_caller("ana");
    assert_eq!(ops.poll_logs(&ana, "loja", 10, None).unwrap().len(), 3);
    let manager = Arc::clone(&h.manager);
    *h.on_log_open.lock().unwrap() = Some(Box::new(move || {
        manager
            .change_grants(
                &root(),
                &GrantChange::RevokeRole {
                    subject: "panel:ana".into(),
                    role: "operator".into(),
                },
            )
            .unwrap();
    }));
    assert!(ops.poll_logs(&ana, "loja", 10, None).is_err());
}

#[tokio::test]
async fn logs_need_the_logs_permission_and_hide_missing_apps() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let reader = session(&h, "leo").await;
    for path in ["/apps/loja/logs", "/apps/loja/logs/stream"] {
        assert_eq!(
            get(&h, Some(&reader), path).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    let cookie = session(&h, "ana").await;
    for path in ["/apps/nada/logs", "/apps/nada/logs/stream"] {
        assert_eq!(
            get(&h, Some(&cookie), path).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

fn logs_audit_rows(h: &Harness) -> usize {
    h.manager
        .audit_page(&root(), None, 200)
        .unwrap()
        .entries
        .iter()
        .filter(|e| e.operation.as_deref() == Some("app.logs"))
        .count()
}

fn panel_caller(user: &str) -> Caller {
    Caller {
        actor: Actor::panel(user).unwrap(),
        request_id: "t".into(),
    }
}

#[test]
fn opening_a_log_session_audits_once_and_polls_do_not() {
    use hephaestus_painel::AppOps;
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let ops = ManagerOps::new(Arc::clone(&h.manager));
    let caller = panel_caller("ana");
    let before = logs_audit_rows(&h);
    ops.logs(&caller, "loja", 10, None).unwrap();
    for _ in 0..5 {
        ops.poll_logs(&caller, "loja", 10, Some("2023-11-14T22:13:21.000Z"))
            .unwrap();
    }
    assert_eq!(logs_audit_rows(&h) - before, 1);
    let entry = h
        .manager
        .audit_page(&root(), None, 200)
        .unwrap()
        .entries
        .into_iter()
        .find(|e| e.operation.as_deref() == Some("app.logs"))
        .unwrap();
    assert_eq!(entry.actor, "panel:ana");
}

#[tokio::test]
async fn the_logs_page_and_stream_write_one_audit_row_together() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let before = logs_audit_rows(&h);
    get(&h, Some(&cookie), "/apps/loja/logs").await;
    let response = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/apps/loja/logs/stream")
                .header(COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(logs_audit_rows(&h) - before, 1);
}

#[test]
fn polling_without_the_logs_permission_is_refused_on_the_first_call() {
    use hephaestus_painel::AppOps;
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let ops = ManagerOps::new(Arc::clone(&h.manager));
    let result = ops.poll_logs(&panel_caller("leo"), "loja", 10, None);
    assert!(matches!(
        result,
        Err(hephaestus_painel::OpsError::Core(CoreError::Forbidden))
    ));
}

#[test]
fn revoking_the_role_mid_session_cuts_the_next_poll() {
    use hephaestus_painel::AppOps;
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let ops = ManagerOps::new(Arc::clone(&h.manager));
    let caller = panel_caller("ana");
    ops.logs(&caller, "loja", 10, None).unwrap();
    ops.poll_logs(&caller, "loja", 10, None).unwrap();
    h.manager
        .change_grants(
            &root(),
            &GrantChange::RevokeRole {
                subject: "panel:ana".into(),
                role: "operator".into(),
            },
        )
        .unwrap();
    assert!(ops.poll_logs(&caller, "loja", 10, None).is_err());
}

#[test]
fn manager_ops_logs_drop_the_line_at_the_cursor() {
    use hephaestus_painel::AppOps;
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let ops = ManagerOps::new(Arc::clone(&h.manager));
    let caller = Caller {
        actor: Actor::panel("ana").unwrap(),
        request_id: "t".into(),
    };
    let all = ops.logs(&caller, "loja", 10, None).unwrap();
    assert_eq!(all.len(), 3);
    let newer = ops
        .logs(&caller, "loja", 10, Some("2023-11-14T22:13:21.000Z"))
        .unwrap();
    assert_eq!(newer.len(), 1);
    assert_eq!(newer[0].message, "atendendo");
}

#[tokio::test]
async fn releases_screen_reads_through_the_manager() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let page = get(&h, Some(&cookie), "/apps/loja/releases").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("No releases installed"));
}

#[tokio::test]
async fn rollback_and_domain_need_the_manager_permission_and_the_unit() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let reader = session(&h, "leo").await;
    let reader_csrf = csrf_of(&h, &reader).await;
    let denied = post_form(&h, &reader, &reader_csrf, "/apps/loja/rollback", "release=").await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let denied = post_form(
        &h,
        &reader,
        &reader_csrf,
        "/apps/loja/domain",
        "domain=a.exemplo.com",
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    // No deploy configured in the test's Manager: the screen says that the module is not in this
    // version.
    let rollback = post_form(&h, &cookie, &csrf, "/apps/loja/rollback", "release=").await;
    assert_eq!(rollback.status, StatusCode::NOT_IMPLEMENTED);
    let domain = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/domain",
        "domain=a.exemplo.com",
    )
    .await;
    assert_eq!(domain.status, StatusCode::NOT_IMPLEMENTED);
    let hidden = post_form(&h, &cookie, &csrf, "/apps/nada/rollback", "release=").await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pulling_a_release_validates_the_tag_and_needs_permission_and_the_unit() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let reader = session(&h, "leo").await;
    let reader_csrf = csrf_of(&h, &reader).await;
    let denied = post_form(
        &h,
        &reader,
        &reader_csrf,
        "/apps/loja/releases/pull",
        "release=v1",
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let bad = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/releases/pull",
        "release=..%2Fx",
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let unit = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/releases/pull",
        "release=latest",
    )
    .await;
    assert_eq!(unit.status, StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn ops_screens_hide_an_app_the_user_cannot_read() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "sem-papel").await;
    for path in ["/apps/loja/env", "/apps/loja/releases", "/apps/loja/logs"] {
        assert_eq!(
            get(&h, Some(&cookie), path).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

#[tokio::test]
async fn ops_forms_validate_input_and_need_the_csrf_token() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let env = "/apps/loja/env";
    let adm = session(&h, "adm").await;
    let adm_csrf = csrf_of(&h, &adm).await;
    let no_token = post(&h, &cookie, None, env).await;
    assert_eq!(no_token.status, StatusCode::FORBIDDEN);
    let bad_name = post_form(&h, &adm, &adm_csrf, env, "op=set&name=A+B&value=1").await;
    assert_eq!(bad_name.status, StatusCode::BAD_REQUEST);
    let bad_domain = post_form(&h, &cookie, &csrf, "/apps/loja/domain", "domain=a.com%2Fx").await;
    assert_eq!(bad_domain.status, StatusCode::BAD_REQUEST);
    let bad_release = post_form(&h, &cookie, &csrf, "/apps/loja/rollback", "release=..%2Fx").await;
    assert_eq!(bad_release.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn fleet_shows_the_focus_and_the_audit_trail() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let fleet = get(&h, Some(&cookie), "/").await;
    assert!(fleet.body.contains("Audit trail"), "{}", fleet.body);
}

/// Starts the panel on a local port to check the visuals in the browser:
/// `PAINEL_SERVE=127.0.0.1:8799 cargo test -p hephaestus-painel --test panel serve_for_screenshots -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "manual: serve o painel para screenshots"]
async fn serve_for_screenshots() {
    let addr = std::env::var("PAINEL_SERVE").unwrap_or_else(|_| "127.0.0.1:8799".into());
    let demo = std::env::var("PAINEL_DEMO").is_ok_and(|v| v == "1");
    // `PAINEL_PEERS=1`: two fake peers, `alfa` up and `beta` down, to see the selector and
    // `/hosts`.
    let h = if std::env::var("PAINEL_PEERS").is_ok_and(|v| v == "1") {
        let (alive, dead) = (live_peer(), dead_peer());
        let users = ["ana", "leo", "adm", "sem-papel"]
            .map(|name| PanelUser {
                name: name.into(),
                password_hash: hash(),
            })
            .to_vec();
        build_harness_with_peers(
            Duration::from_secs(3_600),
            demo,
            users,
            false,
            &[("alfa", &alive), ("beta", &dead)],
        )
    } else {
        harness_with(Duration::from_secs(3_600), demo)
    };
    if std::env::var("PAINEL_EMPTY").is_err() {
        for (name, port) in [("loja", 9101), ("blog", 9102), ("api-pagamentos", 9103)] {
            create_app(&h, name, port);
        }
    }
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
    axum::serve(listener, h.app.clone()).await.unwrap();
}

#[tokio::test]
async fn forbidden_page_is_html_in_the_panel_layout() {
    let h = default_harness();
    let cookie = session(&h, "sem-papel").await;
    let page = get(&h, Some(&cookie), "/audit").await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    assert!(page.body.contains("class=\"cab\""), "{}", page.body);
    assert!(page.body.contains("403"), "{}", page.body);
}

#[tokio::test]
async fn demo_mode_shows_the_health_tab_with_an_incident() {
    let h = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&h, "ana").await;
    let page = get(&h, Some(&cookie), "/apps/api-rust/health").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Down"), "{}", page.body);
    assert!(page.body.contains("ConnectionRefused"));
    assert!(page.body.contains("ongoing"));
    let fleet = get(&h, Some(&cookie), "/").await;
    assert!(fleet.body.contains("Down") && fleet.body.contains("Healthy"));
    assert!(fleet.body.contains("Stopped"));
    let unknown = get(&h, Some(&cookie), "/apps/nao-existe/health").await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn demo_mode_serves_sample_data_read_only() {
    let h = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let fleet = get(&h, Some(&cookie), "/").await;
    assert!(fleet.body.contains("example data"), "{}", fleet.body);
    assert!(fleet.body.contains("api-rust"), "{}", fleet.body);
    assert!(
        fleet.body.contains("Memory over the last 24 hours"),
        "a linha da Frota traz a sparkline com nome acessível"
    );
    assert!(
        fleet.body.contains("Failed"),
        "falha e parada são estados distintos"
    );
    assert!(
        fleet.body.contains("1 failed") && fleet.body.contains("1 stopped"),
        "o resumo do topo usa as mesmas palavras do selo: {}",
        fleet.body
    );
    assert!(!fleet.body.contains("api-rust stopped"));
    for part in [
        "Memory (24 h)",
        "All 6",
        "With a problem 2",
        "Stopped 1",
        "New app",
        "41 MB",
    ] {
        assert!(fleet.body.contains(part), "falta {part} na Frota");
    }
    for query in ["/?filter=stopped", "/?filtro=paradas"] {
        let stopped = get(&h, Some(&cookie), query).await;
        assert!(stopped.body.contains("assessor") && !stopped.body.contains("vps-a"));
    }
    let act = post(&h, &cookie, Some(&csrf), "/apps/api-rust/restart").await;
    assert!(
        act.body.contains("demo mode"),
        "{} {}",
        act.status,
        act.body
    );
}

#[tokio::test]
async fn global_screens_show_demo_data_and_mark_their_own_nav_item() {
    let h = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&h, "ana").await;
    for (path, current, part) in [
        (
            "/databases",
            "href=\"/databases\" aria-current=\"page\"",
            "hph_vps_a",
        ),
        (
            "/access",
            "href=\"/access\" aria-current=\"page\"",
            "panel:demo",
        ),
        (
            "/system",
            "href=\"/system\" aria-current=\"page\"",
            "Supporting services",
        ),
    ] {
        let page = get(&h, Some(&cookie), path).await;
        assert_eq!(page.status, StatusCode::OK, "{path}");
        assert!(page.body.contains(current), "{path} marca o item do menu");
        assert!(page.body.contains(part), "falta {part} em {path}");
    }
    let banks = get(&h, Some(&cookie), "/databases").await;
    assert!(
        banks.body.contains("no backups"),
        "banco sem backup é dito, não escondido"
    );
}

#[tokio::test]
async fn system_screen_shows_the_daemon_series_only_with_system_read() {
    let h = default_harness();
    let reader = session(&h, "leo").await;
    let page = get(&h, Some(&reader), "/system?range=24h").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("Up for"), "{}", page.body);
    assert!(page.body.contains("href=\"?range=7d\""));
    let none = session(&h, "sem-papel").await;
    let page = get(&h, Some(&none), "/system").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("Up for"));
    assert!(!page.body.contains("href=\"?range=7d\""));
    let bad = get(&h, Some(&reader), "/system?range=30d").await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn global_screens_require_a_session() {
    let h = harness_with(Duration::from_secs(3_600), true);
    for path in ["/databases", "/access", "/system"] {
        let page = get(&h, None, path).await;
        assert_ne!(page.status, StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn header_shows_the_host_and_no_demo_mark_by_default() {
    let h = default_harness();
    let cookie = session(&h, "ana").await;
    let fleet = get(&h, Some(&cookie), "/").await;
    assert!(fleet.body.contains("RAM "), "{}", fleet.body);
    assert!(!fleet.body.contains("example data"));
}

#[tokio::test]
async fn new_app_form_creates_through_the_manager_and_only_for_admins() {
    let h = default_harness();
    let admin = session(&h, "adm").await;
    let csrf = csrf_of(&h, &admin).await;
    assert_eq!(
        get(&h, Some(&admin), "/new-app").await.status,
        StatusCode::OK
    );
    let body = "name=notas&port=4100&memory_max_mb=64&cpu_quota_percent=50&domain=";
    let created = post_form(&h, &admin, &csrf, "/new-app", body).await;
    assert_eq!(created.status, StatusCode::SEE_OTHER, "{}", created.body);
    assert_eq!(created.headers.get("hx-redirect").unwrap(), "/apps/notas");
    assert_eq!(
        get(&h, Some(&admin), "/apps/notas").await.status,
        StatusCode::OK
    );
    let operator = session(&h, "ana").await;
    let operator_csrf = csrf_of(&h, &operator).await;
    let other = "name=outra&port=4101&memory_max_mb=64&cpu_quota_percent=50";
    let denied = post_form(&h, &operator, &operator_csrf, "/new-app", other).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn new_app_form_rejects_a_privileged_port_before_the_manager() {
    let h = default_harness();
    let admin = session(&h, "adm").await;
    let csrf = csrf_of(&h, &admin).await;
    let body = "name=notas&port=80&memory_max_mb=64&cpu_quota_percent=50";
    let reply = post_form(&h, &admin, &csrf, "/new-app", body).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        get(&h, Some(&admin), "/apps/notas").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn removing_an_app_needs_its_name_typed_and_the_admin_role() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let admin = session(&h, "adm").await;
    let csrf = csrf_of(&h, &admin).await;
    let wrong = post_form(&h, &admin, &csrf, "/apps/loja/remove", "confirm=outra").await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    let empty = post_form(&h, &admin, &csrf, "/apps/loja/remove", "confirm=").await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST);
    let operator = session(&h, "ana").await;
    let operator_csrf = csrf_of(&h, &operator).await;
    let denied = post_form(
        &h,
        &operator,
        &operator_csrf,
        "/apps/loja/remove",
        "confirm=loja",
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let done = post_form(&h, &admin, &csrf, "/apps/loja/remove", "confirm=loja").await;
    assert_eq!(done.status, StatusCode::SEE_OTHER, "{}", done.body);
    assert_eq!(
        get(&h, Some(&admin), "/apps/loja").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn database_tab_renders_and_hides_apps_the_user_cannot_read() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let admin = session(&h, "adm").await;
    let page = get(&h, Some(&admin), "/apps/loja/database").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("Database"));
    let stranger = session(&h, "sem-papel").await;
    assert_eq!(
        get(&h, Some(&stranger), "/apps/loja/database").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn restore_and_alias_forms_validate_before_the_manager() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let admin = session(&h, "adm").await;
    let csrf = csrf_of(&h, &admin).await;
    let restore = "/apps/loja/database/restore";
    for body in ["backup=x&confirm=outra", "backup=&confirm=loja"] {
        let reply = post_form(&h, &admin, &csrf, restore, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
    }
    for uri in ["/apps/loja/aliases", "/apps/loja/aliases/remove"] {
        let reply = post_form(&h, &admin, &csrf, uri, "host=https%3A%2F%2Fa.com").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{uri}");
    }
}

#[tokio::test]
async fn header_forms_validate_the_host_and_need_the_manager_permission() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let reader = session(&h, "leo").await;
    let reader_csrf = csrf_of(&h, &reader).await;
    let form = "host=a.exemplo.com&name=Cache-Control&value=no-store";
    let denied = post_form(&h, &reader, &reader_csrf, "/apps/loja/headers", form).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let admin = session(&h, "adm").await;
    let csrf = csrf_of(&h, &admin).await;
    for uri in ["/apps/loja/headers", "/apps/loja/headers/remove"] {
        let reply = post_form(&h, &admin, &csrf, uri, "host=https%3A%2F%2Fa.com&name=X").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{uri}");
    }
}

#[tokio::test]
async fn demo_mode_lists_the_header_rules_but_refuses_to_change_them() {
    let h = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    let page = get(&h, Some(&cookie), "/apps/vps-a").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("Response headers"));
    assert!(page.body.contains("access-control-allow-origin"));
    let form = "host=vps-a.example.com&name=Cache-Control&value=no-store";
    let reply = post_form(&h, &cookie, &csrf, "/apps/vps-a/headers", form).await;
    assert_eq!(reply.status, StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn demo_mode_shows_the_database_tab_but_refuses_every_new_action() {
    let h = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    let page = get(&h, Some(&cookie), "/apps/vps-a/database").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("Restore"));
    let backup = post_form(&h, &cookie, &csrf, "/apps/vps-a/database/backup", "").await;
    assert_eq!(backup.status, StatusCode::NOT_IMPLEMENTED);
    let removed = post_form(&h, &cookie, &csrf, "/apps/vps-a/remove", "confirm=vps-a").await;
    assert_eq!(removed.status, StatusCode::NOT_IMPLEMENTED);
}

async fn set_env(h: &Harness, cookie: &str, csrf: &str, form: &'static str) {
    let reply = post_form(h, cookie, csrf, "/apps/loja/env", form).await;
    assert!(
        reply.status.is_success() || reply.status.is_redirection(),
        "{}",
        reply.body
    );
}

#[tokio::test]
async fn env_versions_list_names_only_and_the_version_page_diffs_without_values() {
    let h = history_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    set_env(&h, &cookie, &csrf, "op=set&name=API_KEY&value=segredo-aaa").await;
    set_env(&h, &cookie, &csrf, "op=set&name=API_KEY&value=segredo-bbb").await;
    set_env(&h, &cookie, &csrf, "op=set&name=OUTRA&value=segredo-ccc").await;
    let page = get(&h, Some(&cookie), "/apps/loja/env").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Versions"), "{}", page.body);
    assert!(
        page.body.contains("/apps/loja/env/versions/1"),
        "{}",
        page.body
    );
    assert!(page.body.contains("API_KEY"));
    for value in ["segredo-aaa", "segredo-bbb", "segredo-ccc"] {
        assert!(!page.body.contains(value), "valor vazou na lista");
    }
    let version = get(&h, Some(&cookie), "/apps/loja/env/versions/1").await;
    assert_eq!(version.status, StatusCode::OK, "{}", version.body);
    assert!(version.body.contains("OUTRA"), "{}", version.body);
    for value in ["segredo-aaa", "segredo-bbb", "segredo-ccc"] {
        assert!(!version.body.contains(value), "valor vazou no diff");
    }
}

#[tokio::test]
async fn env_rollback_with_a_wrong_confirmation_is_a_bad_request_and_changes_nothing() {
    let h = history_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    set_env(&h, &cookie, &csrf, "op=set&name=API_KEY&value=um").await;
    set_env(&h, &cookie, &csrf, "op=set&name=OUTRA&value=dois").await;
    let wrong = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/env/rollback",
        "version=1&confirm=outra-app",
    )
    .await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST, "{}", wrong.body);
    let page = get(&h, Some(&cookie), "/apps/loja/env").await;
    assert!(page.body.contains("OUTRA"), "o env atual não pode mudar");
}

#[tokio::test]
async fn env_rollback_with_the_app_name_restores_that_version() {
    let h = history_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    set_env(&h, &cookie, &csrf, "op=set&name=API_KEY&value=um").await;
    set_env(&h, &cookie, &csrf, "op=set&name=OUTRA&value=dois").await;
    let ok = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/env/rollback",
        "version=2&confirm=loja",
    )
    .await;
    assert!(
        ok.status.is_success() || ok.status.is_redirection(),
        "{}",
        ok.body
    );
    let page = get(&h, Some(&cookie), "/apps/loja/env").await;
    // v1 is the baseline, v2 has only API_KEY, v3 added OUTRA; going back to v2 creates v4.
    assert!(
        page.body.contains("/apps/loja/env/versions/4"),
        "{}",
        page.body
    );
    assert!(page.body.contains("rollback (v2)"), "{}", page.body);
    assert!(page.body.contains("<code>−OUTRA</code>"), "{}", page.body);
}

#[tokio::test]
async fn env_history_pages_need_the_env_permission() {
    let h = history_harness();
    create_app(&h, "loja", 3001);
    for user in ["leo", "ana"] {
        let cookie = session(&h, user).await;
        let csrf = csrf_of(&h, &cookie).await;
        let page = get(&h, Some(&cookie), "/apps/loja/env/versions/1").await;
        assert_eq!(page.status, StatusCode::FORBIDDEN, "{user}");
        let back = post_form(
            &h,
            &cookie,
            &csrf,
            "/apps/loja/env/rollback",
            "version=1&confirm=loja",
        )
        .await;
        assert_eq!(back.status, StatusCode::FORBIDDEN, "{user}");
    }
}

#[tokio::test]
async fn env_history_in_demo_mode_is_read_only() {
    let h = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    let list = get(&h, Some(&cookie), "/apps/api-rust/env").await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    assert!(list.body.contains("Versions"), "{}", list.body);
    let back = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/api-rust/env/rollback",
        "version=1&confirm=api-rust",
    )
    .await;
    assert_eq!(back.status, StatusCode::NOT_IMPLEMENTED, "{}", back.body);
}

/// Fake peer on loopback: answers `/peer/v1/daemon` and `/peer/v1/apps` on as many connections as
/// come.
fn live_peer() -> String {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let body = if line.contains("/peer/v1/daemon") {
                    r#"{"version":"9.9.9","pid":1,"started_at":"2026-01-01T00:00:00Z","uptime_secs":5,"peak_warning":false,"range":"1h","step_secs":60,"points":[]}"#
                } else {
                    r#"{"apps":[]}"#
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(reply.as_bytes()).unwrap();
            });
        }
    });
    url
}

/// A URL where nobody listens.
fn dead_peer() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

fn peer_harness(peers: &[(&str, &str)]) -> Harness {
    let users = ["ana", "leo", "adm"]
        .map(|name| PanelUser {
            name: name.into(),
            password_hash: hash(),
        })
        .to_vec();
    build_harness_with_peers(Duration::from_secs(3_600), false, users, false, peers)
}

#[tokio::test]
async fn hosts_page_lists_a_reachable_peer_and_an_unreachable_one_without_failing() {
    let (alive, dead) = (live_peer(), dead_peer());
    let h = peer_harness(&[("alfa", &alive), ("beta", &dead)]);
    let cookie = session(&h, "ana").await;
    let page = get(&h, Some(&cookie), "/hosts").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(
        page.body.contains("alfa") && page.body.contains("v9.9.9"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("beta") && page.body.contains("Unavailable"),
        "{}",
        page.body
    );
    assert!(!page.body.contains("segredo-do-par"));
}

#[tokio::test]
async fn selecting_an_unknown_peer_is_a_bad_request() {
    let h = peer_harness(&[]);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let reply = post_form(&h, &cookie, &csrf, "/host", "host=nada").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
}

async fn select_peer(h: &Harness, cookie: &str, csrf: &str, name: &str) {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/host")
        .header(COOKIE, cookie)
        .header("x-csrf-token", csrf)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("host={name}")))
        .unwrap();
    let reply = send(h, request).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
    assert_eq!(reply.headers.get("hx-redirect").unwrap(), "/");
}

#[tokio::test]
async fn with_a_peer_selected_local_only_screens_answer_not_implemented() {
    let alive = live_peer();
    let h = peer_harness(&[("alfa", &alive)]);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    select_peer(&h, &cookie, &csrf, "alfa").await;
    let removal = send(
        &h,
        Request::builder()
            .method(Method::POST)
            .uri("/apps/web/remove")
            .header(COOKIE, &cookie)
            .header("x-csrf-token", &csrf)
            .header("x-host", "alfa")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        removal.status,
        StatusCode::NOT_IMPLEMENTED,
        "{}",
        removal.body
    );
}

/// A peer that answers with the app, database and backups of `web`.
fn database_peer() -> String {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let app = r#"{"name":"web","port":3001,"linux_user":"hph-web","memory_max_mb":256,"cpu_quota_percent":100,"desired_state":"running","observed_state":"running","created_at":"2026-01-01T00:00:00Z"}"#;
                let body = if line.contains("/database/backups") {
                    r#"{"backups":[{"id":"b1","kind":"manual","created_at":"2026-01-02T00:00:00Z","size_bytes":2048}]}"#.to_string()
                } else if line.contains("/database") {
                    r#"{"name":"app_web","role":"app_web","size_bytes":4096,"last_backup":null}"#
                        .to_string()
                } else if line.contains("/peer/v1/apps/web") {
                    app.to_string()
                } else {
                    format!(r#"{{"apps":[{app}]}}"#)
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(reply.as_bytes()).unwrap();
            });
        }
    });
    url
}

#[tokio::test]
async fn with_a_peer_selected_the_banks_screens_read_through_the_peer() {
    let peer = database_peer();
    let h = peer_harness(&[("alfa", &peer)]);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    select_peer(&h, &cookie, &csrf, "alfa").await;
    let banks = get(&h, Some(&cookie), "/databases").await;
    assert_eq!(banks.status, StatusCode::OK, "{}", banks.body);
    assert!(banks.body.contains("app_web"), "{}", banks.body);
    let page = get(&h, Some(&cookie), "/apps/web/database").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("app_web"), "{}", page.body);
    assert!(page.body.contains("Remote host"), "{}", page.body);
    assert!(!page.body.contains("/database/backup"), "{}", page.body);
    assert!(!page.body.contains("/database/restore"), "{}", page.body);
}

#[tokio::test]
async fn with_a_peer_selected_destructive_database_actions_answer_not_implemented() {
    let peer = database_peer();
    let h = peer_harness(&[("alfa", &peer)]);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    select_peer(&h, &cookie, &csrf, "alfa").await;
    for action in ["provision", "backup", "restore"] {
        let reply = send(
            &h,
            Request::builder()
                .method(Method::POST)
                .uri(format!("/apps/web/database/{action}"))
                .header(COOKIE, &cookie)
                .header("x-csrf-token", &csrf)
                .header("x-host", "alfa")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::NOT_IMPLEMENTED,
            "{action}: {}",
            reply.body
        );
    }
}

#[tokio::test]
async fn an_action_from_a_page_showing_another_host_is_forbidden() {
    let alive = live_peer();
    let h = peer_harness(&[("alfa", &alive)]);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    select_peer(&h, &cookie, &csrf, "alfa").await;
    let stale = post(&h, &cookie, Some(&csrf), "/apps/web/stop").await;
    assert_eq!(stale.status, StatusCode::FORBIDDEN, "{}", stale.body);
}

#[tokio::test]
async fn deploy_strategy_section_saves_through_the_manager() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let page = get(&h, Some(&cookie), "/apps/loja").await;
    assert!(page.body.contains("Deploy strategy"), "{}", page.body);
    let saved = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/deploy-strategy",
        "strategy=blue_green",
    )
    .await;
    assert!(
        saved.status.is_success() || saved.status.is_redirection(),
        "{}",
        saved.body
    );
    let page = get(&h, Some(&cookie), "/apps/loja").await;
    assert!(page.body.contains("chosen here"), "{}", page.body);
    let back = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/deploy-strategy",
        "strategy=default",
    )
    .await;
    assert!(back.status.is_success() || back.status.is_redirection());
    let page = get(&h, Some(&cookie), "/apps/loja").await;
    assert!(!page.body.contains("chosen here"), "{}", page.body);
}

#[tokio::test]
async fn deploy_strategy_refuses_an_unknown_value_and_a_reader() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let invalid = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/deploy-strategy",
        "strategy=canario",
    )
    .await;
    assert!(invalid.status.is_client_error(), "{}", invalid.status);
    let reader = session(&h, "leo").await;
    let reader_csrf = csrf_of(&h, &reader).await;
    let denied = post_form(
        &h,
        &reader,
        &reader_csrf,
        "/apps/loja/deploy-strategy",
        "strategy=restart",
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
}

const OPTIONS_FORM: &str = "health_url=http%3A%2F%2F127.0.0.1%3A3001%2Fsaude&drain_secs=9\
&github_repo=dono%2Floja&github_asset_pattern=loja-%7Btag%7D&github_checksums_name=";

#[tokio::test]
async fn given_the_options_form_when_saved_then_the_page_shows_the_stored_values() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let saved = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/deploy-options",
        OPTIONS_FORM,
    )
    .await;
    assert!(
        saved.status.is_success() || saved.status.is_redirection(),
        "{}",
        saved.body
    );
    let page = get(&h, Some(&cookie), "/apps/loja").await;
    assert!(
        page.body.contains("http://127.0.0.1:3001/saude"),
        "{}",
        page.body
    );
    assert!(page.body.contains("dono/loja"), "{}", page.body);
    assert!(page.body.contains("value=\"9\""), "{}", page.body);
}

#[tokio::test]
async fn given_the_options_form_when_a_github_field_is_missing_or_a_reader_posts_then_it_is_refused()
 {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let half = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/deploy-options",
        "health_url=&drain_secs=&github_repo=dono%2Floja&github_asset_pattern=&github_checksums_name=",
    )
    .await;
    assert!(half.status.is_client_error(), "{}", half.status);
    let reader = session(&h, "leo").await;
    let reader_csrf = csrf_of(&h, &reader).await;
    let denied = post_form(
        &h,
        &reader,
        &reader_csrf,
        "/apps/loja/deploy-options",
        OPTIONS_FORM,
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn given_the_limits_form_when_saved_then_the_page_shows_the_new_limits() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    let saved = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/limits",
        "memory_max_mb=111&cpu_quota_percent=33",
    )
    .await;
    assert!(
        saved.status.is_success() || saved.status.is_redirection(),
        "{}",
        saved.body
    );
    let page = get(&h, Some(&cookie), "/apps/loja").await;
    assert!(page.body.contains("value=\"111\""), "{}", page.body);
    assert!(page.body.contains("value=\"33\""), "{}", page.body);
}

#[tokio::test]
async fn given_the_limits_form_when_a_reader_posts_or_the_value_is_zero_then_it_is_refused() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let reader = session(&h, "leo").await;
    let reader_csrf = csrf_of(&h, &reader).await;
    let denied = post_form(
        &h,
        &reader,
        &reader_csrf,
        "/apps/loja/limits",
        "memory_max_mb=111&cpu_quota_percent=33",
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    let zero = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/loja/limits",
        "memory_max_mb=0&cpu_quota_percent=33",
    )
    .await;
    assert!(zero.status.is_client_error(), "{}", zero.status);
}

#[tokio::test]
async fn deploy_strategy_in_demo_mode_is_shown_but_never_written() {
    let h = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&h, "ana").await;
    let csrf = csrf_of(&h, &cookie).await;
    let page = get(&h, Some(&cookie), "/apps/api-rust").await;
    assert!(page.body.contains("Deploy strategy"), "{}", page.body);
    let write = post_form(
        &h,
        &cookie,
        &csrf,
        "/apps/api-rust/deploy-strategy",
        "strategy=restart",
    )
    .await;
    assert_eq!(write.status, StatusCode::NOT_IMPLEMENTED);
}

/// The file of the app `diario`, already form-encoded.
const DIARIO_FORM: &str = "config=version%20%3D%201%0A%5Bapp%5D%0Aname%20%3D%20%22diario%22%0A\
    port%20%3D%209010%0Amemory_max_mb%20%3D%2064%0Acpu_quota_percent%20%3D%2050%0A";

#[tokio::test]
async fn config_tab_shows_the_exported_file_and_offers_the_download() {
    let h = default_harness();
    create_app(&h, "loja", 3001);
    let admin = session(&h, "adm").await;
    let page = get(&h, Some(&admin), "/apps/loja/config").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("version = 1"), "{}", page.body);
    assert!(page.body.contains("/apps/loja/config/hephaestus.toml"));
    let file = get(&h, Some(&admin), "/apps/loja/config/hephaestus.toml").await;
    assert_eq!(file.status, StatusCode::OK);
    assert!(file.body.contains("\nversion = 1"), "{}", file.body);
    let missing = get(&h, Some(&admin), "/apps/nada/config").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn config_plan_lists_the_creation_without_changing_anything() {
    let h = default_harness();
    let admin = session(&h, "adm").await;
    let csrf = csrf_of(&h, &admin).await;
    let reply = post_form(&h, &admin, &csrf, "/declarative/plan", DIARIO_FORM).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(reply.body.contains("criar diario") || reply.body.contains("diario"));
    assert!(reply.body.contains("app.port"), "{}", reply.body);
    let app = get(&h, Some(&admin), "/apps/diario").await;
    assert_eq!(app.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn config_apply_creates_the_app_and_shows_the_steps() {
    let h = default_harness();
    let admin = session(&h, "adm").await;
    let csrf = csrf_of(&h, &admin).await;
    let reply = post_form(&h, &admin, &csrf, "/declarative/apply", DIARIO_FORM).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(reply.body.contains("Applied"), "{}", reply.body);
    let app = get(&h, Some(&admin), "/apps/diario").await;
    assert_eq!(app.status, StatusCode::OK, "{}", app.body);
}

#[tokio::test]
async fn config_forms_refuse_an_empty_file_and_a_reader_who_cannot_create() {
    let h = default_harness();
    let admin = session(&h, "adm").await;
    let csrf = csrf_of(&h, &admin).await;
    for uri in ["/declarative/plan", "/declarative/apply"] {
        let empty = post_form(&h, &admin, &csrf, uri, "config=").await;
        assert_eq!(empty.status, StatusCode::BAD_REQUEST, "{uri}");
    }
    let reader = session(&h, "leo").await;
    let reader_csrf = csrf_of(&h, &reader).await;
    let denied = post_form(&h, &reader, &reader_csrf, "/declarative/apply", DIARIO_FORM).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);
}

#[tokio::test]
async fn demo_mode_shows_the_config_tab_but_refuses_plan_and_apply() {
    let h = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&h, "adm").await;
    let csrf = csrf_of(&h, &cookie).await;
    let page = get(&h, Some(&cookie), "/apps/vps-a/config").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("version = 1"));
    for uri in ["/declarative/plan", "/declarative/apply"] {
        let reply = post_form(&h, &cookie, &csrf, uri, DIARIO_FORM).await;
        assert_eq!(reply.status, StatusCode::NOT_IMPLEMENTED, "{uri}");
    }
}

#[tokio::test]
async fn domains_show_the_certificates_and_a_host_without_a_proxy_says_so() {
    let demo = harness_with(Duration::from_secs(3_600), true);
    let cookie = session(&demo, "ana").await;
    let page = get(&demo, Some(&cookie), "/domains").await;
    assert_eq!(page.status, StatusCode::OK);
    for part in [
        "href=\"/domains\" aria-current=\"page\"",
        "vps-a.example.com",
        "www.example.com",
        "Encrypt, R11",
        "No certificate",
        "Renewal is late",
    ] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }
    let block = get(&demo, Some(&cookie), "/apps/docs/domains").await;
    assert_eq!(block.status, StatusCode::OK);
    assert!(block.body.contains("docs.example.com") && !block.body.contains("vps-a"));

    let real = default_harness();
    let cookie = session(&real, "ana").await;
    let page = get(&real, Some(&cookie), "/domains").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body.contains("Unavailable in this version"),
        "{}",
        page.body
    );
    let missing = get(&real, Some(&cookie), "/apps/nada-aqui/domains").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_former_address_redirects_and_keeps_the_query() {
    let h = default_harness();
    for (former, current) in [
        (
            "/apps/loja/metricas?range=7d",
            "/apps/loja/metrics?range=7d",
        ),
        ("/auditoria?q=loja", "/audit?q=loja"),
        ("/bancos", "/databases"),
    ] {
        let reply = get(&h, None, former).await;
        assert_eq!(reply.status, StatusCode::PERMANENT_REDIRECT, "{former}");
        assert_eq!(reply.headers[LOCATION], current);
        assert_eq!(reply.headers["cache-control"], "no-store");
        // The new address still asks for a session.
        assert_ne!(get(&h, None, current).await.status, StatusCode::OK);
    }
}
