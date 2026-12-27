//! The Hephaestus daemon: builds the `Manager` of the core and serves it over a unix socket and loopback HTTP.
//!
//! The runtime has a single thread, plus at most five blocking threads for SQLite, systemd and log
//! follows: the daemon stays within a few MB of RSS when idle.

pub mod auth;
pub mod certificate_probe;
pub mod config;
pub mod error;
pub mod extract;
pub mod github_client;
pub mod health_monitor;
pub mod input;
pub mod middleware;
pub mod notify;
pub mod peer;
pub mod provision;
pub mod router;
pub mod routes;
pub mod sampler;
pub mod scheduler;
pub mod server;
pub mod state;
pub mod systemd_dbus;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hephaestus_api::tr;
use hephaestus_core::env_history::{EnvHistory, EnvHistoryKey};
use hephaestus_core::layout::AppsRoot;
use hephaestus_core::manager::{Manager, ManagerDeps};
use hephaestus_core::postgres::service::PostgresService;
use hephaestus_core::store::Db;
use hephaestus_core::systemd::ServiceManager;
use hephaestus_core::{CoreError, system_clock};
use tokio::sync::watch;

use crate::auth::{Authenticator, TokenTable, UnixAuth};
use crate::config::{Config, ConfigError};
use crate::provision::UseraddProvisioner;
use crate::router::Limits;
use crate::state::AppState;
use crate::systemd_dbus::DbusServiceManager;

/// Limit of the wait for the app's port after `restart` and after a deploy without `health_url`.
const PORT_WAIT: Duration = Duration::from_secs(30);
/// Slack between the end of a log reading and the cut of the request.
const LOGS_REQUEST_MARGIN: Duration = Duration::from_secs(5);
/// Wait before asking Caddy again for a route that it did not accept.
const ROUTE_RETRY: Duration = Duration::from_secs(30);
/// Three can be busy with log follows (`routes::logs::MAX_FOLLOWERS`); two are left for the rest.
const BLOCKING_THREADS: usize = 5;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
const STATE_DIR_MODE: u32 = 0o700;
const STATE_FILE_MODE: u32 = 0o600;

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("{0}")]
    Io(String),
    #[error("{}", hephaestus_api::tr!("could not start the core: {}", "falha ao iniciar o núcleo: {}", .0))]
    Core(#[from] CoreError),
}

/// Runs the daemon and returns only when it ends (signal) or fails at startup.
pub fn run(config_path: &Path) -> Result<(), DaemonError> {
    let config = Config::read(config_path)?;
    if let Some(language) = config.language {
        hephaestus_api::set_lang(language);
    }
    config.validate()?;
    init_logging();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(BLOCKING_THREADS)
        .build()
        .map_err(|error| {
            DaemonError::Io(tr!(
                "could not create the runtime: {error}",
                "não consegui criar o runtime: {error}"
            ))
        })?;
    runtime.block_on(serve(config))
}

fn init_logging() {
    // `try_init`: a subscriber that is already installed (tests) is not an error.
    if tracing_subscriber::fmt()
        .json()
        .with_max_level(tracing::Level::INFO)
        .with_current_span(false)
        .try_init()
        .is_err()
    {
        tracing::debug!("log subscriber already installed");
    }
}

fn open_state(config: &Config) -> Result<Db, DaemonError> {
    if let Some(parent) = config.state_db.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            DaemonError::Io(tr!(
                "could not create {}: {error}",
                "não consegui criar {}: {error}",
                parent.display()
            ))
        })?;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(STATE_DIR_MODE)).map_err(
            |error| {
                DaemonError::Io(tr!(
                    "could not protect {}: {error}",
                    "não consegui proteger {}: {error}",
                    parent.display()
                ))
            },
        )?;
    }
    let db = Db::open(&config.state_db, &system_clock())?;
    std::fs::set_permissions(
        &config.state_db,
        std::fs::Permissions::from_mode(STATE_FILE_MODE),
    )
    .map_err(|error| {
        DaemonError::Io(tr!(
            "could not protect {}: {error}",
            "não consegui proteger {}: {error}",
            config.state_db.display()
        ))
    })?;
    Ok(db)
}

fn panel_router(
    config: &Config,
    manager: Arc<Manager>,
) -> Result<Option<axum::Router>, DaemonError> {
    if config.panel_users.is_empty() {
        return Ok(None);
    }
    let users = config
        .panel_users
        .iter()
        .map(|user| hephaestus_painel::PanelUser {
            name: user.name.clone(),
            password_hash: user.password_hash.clone(),
        })
        .collect();
    let names: Vec<String> = config.panel_users.iter().map(|u| u.name.clone()).collect();
    for name in manager.ensure_panel_roles(&names)? {
        tracing::info!(user = %name, "panel user without a role got admin");
    }
    let ops = Arc::new(hephaestus_painel::ManagerOps::new(Arc::clone(&manager)));
    let state = hephaestus_painel::PanelState::with_ops(
        manager,
        ops,
        hephaestus_painel::PanelConfig {
            users,
            secure_cookie: config.panel_secure_cookie,
            session_ttl: config.panel_session_ttl(),
            demo: config.panel_demo,
            peers: config.peers.clone(),
            ..hephaestus_painel::PanelConfig::default()
        },
    )?;
    Ok(Some(hephaestus_painel::router(state)))
}

async fn serve(config: Config) -> Result<(), DaemonError> {
    // Before anything is opened: a refusal later would leave a start half done.
    server::check_socket_directory(&config.socket_path)?;
    let services = DbusServiceManager::new(
        tokio::runtime::Handle::current(),
        config.systemd_unit_dir.clone(),
        config.cgroup_root.clone(),
        config.systemd_timeout(),
    );
    let db = open_state(&config)?;
    let clock = system_clock();
    let services: Arc<dyn ServiceManager> = Arc::new(services);
    let mut manager = Manager::new(ManagerDeps {
        db: db.clone(),
        clock: Arc::clone(&clock),
        apps_root: AppsRoot::open(&config.apps_root)?,
        services: Arc::clone(&services),
        users: Arc::new(UseraddProvisioner::new(config.passwd_file.clone())),
        reserved_ports: vec![config.http_port],
    })?
    .with_deploy(config.deploy_runtime()?)
    .with_log_read_timeout(config.logs_read_timeout())
    .with_port_wait(PORT_WAIT)
    .with_instance_limits(config.instances.limits())
    .with_availability_retention(config.health.retention());
    // The key is created at the first startup; if the file looks wrong, the daemon does not start.
    let history_key = EnvHistoryKey::load_or_create(&config.env_history.key_file)?;
    manager = manager.with_env_history(Arc::new(EnvHistory::new(
        history_key,
        config.env_history.retention_versions,
    )?));
    let seeded = manager.seed_env_history()?;
    if seeded > 0 {
        tracing::info!(
            apps = seeded,
            "env history started with the current version"
        );
    }
    let interrupted = manager.fail_interrupted_deliveries()?;
    if interrupted > 0 {
        tracing::warn!(
            deliveries = interrupted,
            "webhook deploys were cut by the last stop; redeliver them from GitHub if the release is missing"
        );
    }
    let postgres_enabled = config.postgres.enabled;
    if postgres_enabled {
        let postgres = PostgresService::system(config.postgres.settings())?;
        manager = manager.with_postgres(Arc::new(postgres));
    }
    let state = AppState::new(manager);
    // Before the reconciliation, which can take long when an app does not start.
    let routes_task = tokio::spawn(rebuild_routes_with_ignored_headers(state.clone()));
    reconcile_apps(&state).await;
    let scheduler_state = state.clone();
    let limits = Limits {
        // Reading logs can take as long as `read_timeout`; the request must not cut it before that.
        request_timeout: config
            .request_timeout()
            .max(config.logs_read_timeout() + LOGS_REQUEST_MARGIN),
        deploy_request_timeout: config
            .deploy_request_timeout()
            .max(config.github_request_floor()),
        max_body_bytes: config.max_body_bytes,
    };
    let unix_router = router::build(
        state.clone(),
        Authenticator::Unix(Arc::new(UnixAuth {
            allowed_uids: config.socket_allowed_uids.clone(),
            passwd_file: config.passwd_file.clone(),
        })),
        limits,
    );
    let panel = panel_router(&config, state.manager())?;
    let http_router = router::build_with_peers(
        state,
        Authenticator::Http(Arc::new(TokenTable::from_config(&config.tokens))),
        limits,
        Some(router::PeerRoute {
            tokens: Arc::new(peer::PeerTable::from_config(&config.tokens)),
            rate_per_minute: config.peer_rate_per_minute,
            max_body_bytes: config.peer_max_body_bytes,
        }),
    );
    // The panel is served only over loopback HTTP, and only with a configured user; without one, 404.
    let http_router = match panel {
        Some(panel) => http_router.merge(panel),
        None => http_router,
    };

    let http = server::bind_http(config.http_port)?;
    let unix = server::bind_unix(&config.socket_path, &config.socket_allowed_uids)?;
    tracing::info!(
        socket = %config.socket_path.display(),
        http_port = config.http_port,
        tokens = config.tokens.len(),
        "daemon up"
    );

    let (stop, stopped) = watch::channel(false);
    // Only after the two binds: `READY=1` means that clients can already connect.
    let notifier = notify::Notifier::from_env();
    notifier.send_logged("READY=1");
    let watchdog_task = notify::watchdog_interval_from_env()
        .filter(|_| notifier.is_enabled())
        .map(|interval| {
            tracing::info!(interval_secs = interval.as_secs(), "systemd watchdog on");
            tokio::spawn(notify::watchdog(
                notifier.clone(),
                interval,
                stopped.clone(),
            ))
        });
    let mut http_task = tokio::spawn(server::serve_http(http, http_router, stopped.clone()));
    let mut unix_task = tokio::spawn(server::serve_unix(unix, unix_router, stopped.clone()));
    let sampler_task = tokio::spawn(sampler::run(
        db.clone(),
        Arc::clone(&services),
        Arc::new(hephaestus_core::daemon_metrics::SelfProbe::system(
            config.cgroup_root.clone(),
        )),
        Arc::clone(&clock),
        config.events.retention(),
        stopped.clone(),
    ));
    let health_task = config.health.enabled.then(|| {
        let events = Arc::new(hephaestus_core::events::HealthEvents::new(db.clone()));
        let mut monitor = health_monitor::Monitor::network(
            db,
            services,
            clock,
            config.health.clone(),
            config.deploy.health_urls(),
        );
        monitor.observers.push(events);
        tokio::spawn(health_monitor::run(Arc::new(monitor), stopped.clone()))
    });
    let mut scheduler_task =
        postgres_enabled.then(|| tokio::spawn(scheduler::run(scheduler_state, stopped)));
    wait_for_signal().await?;
    tracing::info!("shutting down");
    notifier.send_logged("STOPPING=1");
    if stop.send(true).is_err() {
        tracing::debug!("no listener waiting for the shutdown");
    }
    let drained = tokio::time::timeout(SHUTDOWN_GRACE, async {
        let scheduler = async {
            match scheduler_task.as_mut() {
                Some(task) => task.await.map(|_| ()),
                None => Ok(()),
            }
        };
        tokio::join!(&mut http_task, &mut unix_task, scheduler)
    })
    .await;
    if drained.is_err() {
        tracing::warn!("connections open after the shutdown limit; closing them");
        http_task.abort();
        unix_task.abort();
        if let Some(task) = &scheduler_task {
            task.abort();
        }
    }
    sampler_task.abort();
    routes_task.abort();
    if let Some(task) = &watchdog_task {
        task.abort();
    }
    if let Some(task) = &health_task {
        task.abort();
    }
    if let Err(error) = std::fs::remove_file(&config.socket_path) {
        tracing::debug!(error = %error, "socket already removed");
    }
    Ok(())
}

/// Apps whose desired state is `running` and whose unit is stopped start with the daemon. A failure does not
/// bring the daemon down: each app that did not start is already in the log.
async fn reconcile_apps(state: &AppState) {
    match state.blocking(|manager| manager.reconcile_desired()).await {
        Ok(started) => tracing::info!(apps = ?started, "startup reconciliation done"),
        Err(error) => tracing::error!(error = ?error, "startup reconciliation failed"),
    }
}

/// Caddy keeps the route it has until someone changes it, so the routes of apps with rules that are
/// no longer applied are sent again, until Caddy accepts them all.
async fn rebuild_routes_with_ignored_headers(state: AppState) {
    let mut pending = loop {
        match state.blocking(|manager| manager.ignored_headers()).await {
            Ok(found) => break found,
            Err(error) => {
                tracing::error!(error = ?error, "could not read the response headers yet");
                tokio::time::sleep(ROUTE_RETRY).await;
            }
        }
    };
    for (app, headers) in &pending {
        tracing::warn!(
            app = %app,
            ?headers,
            "response headers with {{ or }} in the value are not applied; set them again or remove them"
        );
    }
    while !pending.is_empty() {
        let mut left = Vec::new();
        for (app, headers) in pending {
            let name = app.clone();
            match state
                .blocking(move |manager| manager.rebuild_route(&name))
                .await
            {
                Ok(true) => {
                    tracing::info!(app = %app, "route rebuilt without the ignored headers");
                }
                Ok(false) => {
                    tracing::warn!(app = %app, "no route rebuilt: no domain, or Caddy is not configured");
                }
                Err(error) => {
                    tracing::warn!(app = %app, error = ?error, "could not rebuild the route yet");
                    left.push((app, headers));
                }
            }
        }
        pending = left;
        if !pending.is_empty() {
            tokio::time::sleep(ROUTE_RETRY).await;
        }
    }
}

async fn wait_for_signal() -> Result<(), DaemonError> {
    use tokio::signal::unix::{SignalKind, signal};
    let io = |error: std::io::Error| {
        DaemonError::Io(tr!(
            "could not listen for signals: {error}",
            "não consegui ouvir sinais: {error}"
        ))
    };
    let mut terminate = signal(SignalKind::terminate()).map_err(io)?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(io)?;
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    Ok(())
}
