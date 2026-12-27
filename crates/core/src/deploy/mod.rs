//! Deploy cycle: receive the artifact, install it as a release, switch `current`, check the health and go
//! back on its own if the new release does not come up. The `Manager` operations are in `ops`.

pub mod blue_green;
pub mod connections;
#[cfg(test)]
mod declarative_tests;
pub mod elf;
pub mod github;
pub mod hooks;
pub mod http;
pub mod install;
pub mod migrate;
pub mod ops;
#[cfg(test)]
mod ops_tests;
mod pull;
#[cfg(test)]
mod pull_tests;
#[cfg(test)]
mod restore_tests;
mod staged;
pub(crate) use staged::Stage;
pub mod overrides;
pub mod upload;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::app::{AppName, Arch};
use crate::caddy::CaddyAdmin;
use crate::certificates::CertificateProbe;
use crate::error::CoreError;
use hephaestus_api::tr;

use self::connections::ConnectionCounter;
use self::github::{GithubSource, ReleaseSource};
use self::http::{HealthProbe, LoopbackUrl};
use self::migrate::{MigrationCheck, MigrationRunner};

pub const DEFAULT_MAX_RELEASE_BYTES: u64 = 128 * 1024 * 1024;
pub const DEFAULT_RETAIN_RELEASES: usize = 5;
/// How long the old release stays up after the route switch, so that open connections can finish.
pub const DEFAULT_DRAIN: Duration = Duration::from_secs(10);
/// How long the new release is watched after the route switch before the old one is drained.
pub const DEFAULT_SWITCH_WATCH: Duration = Duration::from_secs(5);

/// How long a deploy waits in the queue of a busy app before it gets 409.
pub const DEFAULT_QUEUE_WAIT: Duration = Duration::from_secs(60);
/// How many deploys can wait, per app.
pub const DEFAULT_QUEUE_MAX: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthPolicy {
    /// Timeout of each attempt.
    pub timeout: Duration,
    pub attempts: u32,
    /// Wait between attempts.
    pub interval: Duration,
}

impl Default for HealthPolicy {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            attempts: 10,
            interval: Duration::from_secs(1),
        }
    }
}

/// Deploy config of an app. All optional: without `health_url`, healthy means that the unit is active.
#[derive(Debug, Clone, Default)]
pub struct AppDeployConfig {
    pub health_url: Option<LoopbackUrl>,
    pub health: Option<HealthPolicy>,
    /// Migration command (argv, no shell); a relative one is resolved inside the release.
    pub migrate: Option<Vec<String>>,
    pub migration_timeout: Option<Duration>,
    /// `lock_timeout` of the migration; zero turns off the one in `[deploy]`.
    pub migration_lock_timeout: Option<Duration>,
    /// Check of the pending SQL, before the migration.
    pub migration_lint: Option<MigrationLint>,
    /// GitHub source for `deploy --from-release` and for the webhook.
    pub github: Option<GithubSource>,
    /// Caddy load balancing policy between the instances (default `round_robin`).
    pub lb_policy: crate::caddy::LbPolicy,
    /// Strategy from the configuration file; the one chosen through the API takes precedence.
    pub strategy: Option<hephaestus_api::DeployStrategy>,
    /// Drain time of the old release in a blue/green deploy.
    pub drain: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationLint {
    pub check: MigrationCheck,
    /// A finding, or a check that could not run, refuses the deploy instead of only being reported.
    pub block: bool,
}

#[derive(Debug, Clone)]
pub struct DeploySettings {
    pub max_release_bytes: u64,
    /// How many releases to keep; the current and the previous one are never removed.
    pub retain_releases: usize,
    pub host_arch: Arch,
    pub health: HealthPolicy,
    pub migration_timeout: Duration,
    /// Default `lock_timeout` of the migrations; zero leaves the one of the database.
    pub migration_lock_timeout: Duration,
    /// Default drain time of the old release (blue/green).
    pub drain: Duration,
    /// Watch time of the new release after the route switch (blue/green).
    pub switch_watch: Duration,
    /// Deploy queue per app (the second deploy waits instead of getting 409).
    pub queue: QueuePolicy,
    pub apps: HashMap<String, AppDeployConfig>,
}

impl DeploySettings {
    pub fn new(host_arch: Arch) -> Self {
        Self {
            max_release_bytes: DEFAULT_MAX_RELEASE_BYTES,
            retain_releases: DEFAULT_RETAIN_RELEASES,
            host_arch,
            health: HealthPolicy::default(),
            migration_timeout: Duration::from_secs(120),
            migration_lock_timeout: Duration::ZERO,
            drain: DEFAULT_DRAIN,
            switch_watch: DEFAULT_SWITCH_WATCH,
            queue: QueuePolicy {
                max_wait: DEFAULT_QUEUE_WAIT,
                max_waiting: DEFAULT_QUEUE_MAX,
            },
            apps: HashMap::new(),
        }
    }

    pub fn app(&self, app: &AppName) -> AppDeployConfig {
        self.apps.get(app.as_str()).cloned().unwrap_or_default()
    }

    pub fn health_for(&self, config: &AppDeployConfig) -> HealthPolicy {
        config.health.unwrap_or(self.health)
    }

    pub fn drain_for(&self, config: &AppDeployConfig) -> Duration {
        config.drain.unwrap_or(self.drain)
    }

    pub fn migration_timeout_for(&self, config: &AppDeployConfig) -> Duration {
        config.migration_timeout.unwrap_or(self.migration_timeout)
    }

    pub fn migration_lock_timeout_for(&self, config: &AppDeployConfig) -> Option<Duration> {
        let limit = config
            .migration_lock_timeout
            .unwrap_or(self.migration_lock_timeout);
        (!limit.is_zero()).then_some(limit)
    }
}

/// Architecture of this machine, or `None` if the binary was compiled for another one.
pub fn host_arch() -> Option<Arch> {
    match std::env::consts::ARCH {
        "x86_64" => Some(Arch::X86_64),
        "aarch64" => Some(Arch::Aarch64),
        _ => None,
    }
}

/// One deploy or rollback at a time per app; the next ones wait in a queue (FIFO) with a limit.
#[derive(Default)]
pub struct AppLocks(Arc<LockTable>);

#[derive(Default)]
struct LockTable {
    state: Mutex<LockState>,
    released: Condvar,
}

#[derive(Default)]
struct LockState {
    busy: HashSet<String>,
    /// Tickets of those waiting, per app, in order of arrival.
    queues: HashMap<String, VecDeque<u64>>,
    next_ticket: u64,
}

impl LockState {
    fn is_my_turn(&self, app: &str, ticket: u64) -> bool {
        !self.busy.contains(app)
            && self
                .queues
                .get(app)
                .is_some_and(|queue| queue.front() == Some(&ticket))
    }

    fn leave_queue(&mut self, app: &str, ticket: u64) {
        if let Some(queue) = self.queues.get_mut(app) {
            queue.retain(|waiting| *waiting != ticket);
            if queue.is_empty() {
                self.queues.remove(app);
            }
        }
    }
}

/// How long to wait in an app's queue and how many can wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuePolicy {
    pub max_wait: Duration,
    pub max_waiting: usize,
}

impl QueuePolicy {
    /// No waiting: whoever finds the app busy gets 409 at once.
    pub const NONE: Self = Self {
        max_wait: Duration::ZERO,
        max_waiting: 0,
    };
}

impl AppLocks {
    /// `Conflict` if there is already an operation in progress on this app (no queue).
    pub fn acquire(&self, app: &AppName) -> Result<AppGuard, CoreError> {
        let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.busy.contains(app.as_str()) || state.queues.contains_key(app.as_str()) {
            return Err(CoreError::Conflict(
                tr(
                    "another operation is in progress on this app, such as a deploy: try again when it ends",
                    "há outra operação em andamento nesta app, como um deploy: tente de novo quando ela terminar",
                )
                .to_string(),
            ));
        }
        state.busy.insert(app.as_str().to_string());
        Ok(self.guard(app))
    }

    /// Takes the app's lock; if it is busy, joins the queue and waits up to `policy.max_wait`. `Conflict`
    /// with the position if the queue is full or the wait runs out.
    pub fn acquire_queued(
        &self,
        app: &AppName,
        policy: QueuePolicy,
    ) -> Result<AppGuard, CoreError> {
        let key = app.as_str();
        let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        let queued = state.queues.get(key).map_or(0, VecDeque::len);
        if !state.busy.contains(key) && queued == 0 {
            state.busy.insert(key.to_string());
            return Ok(self.guard(app));
        }
        if queued >= policy.max_waiting {
            return Err(CoreError::Conflict(tr!(
                "there is already a deploy in progress for this app and the queue is full \
                 ({queued} waiting)",
                "já há um deploy em andamento nesta app e a fila está cheia ({queued} esperando)"
            )));
        }
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        state
            .queues
            .entry(key.to_string())
            .or_default()
            .push_back(ticket);
        tracing::info!(app = key, position = queued + 1, "deploy queued");
        let deadline = Instant::now() + policy.max_wait;
        while !state.is_my_turn(key, ticket) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let position = state
                    .queues
                    .get(key)
                    .and_then(|queue| queue.iter().position(|waiting| *waiting == ticket))
                    .map_or(1, |index| index + 1);
                state.leave_queue(key, ticket);
                // The exit may have left another ticket first in line for a free lock.
                self.0.released.notify_all();
                return Err(CoreError::Conflict(tr!(
                    "the deploy queue did not move in {}s (position {position})",
                    "a fila de deploy não andou em {}s (posição {position})",
                    policy.max_wait.as_secs()
                )));
            }
            state = self
                .0
                .released
                .wait_timeout(state, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        state.leave_queue(key, ticket);
        state.busy.insert(key.to_string());
        Ok(self.guard(app))
    }

    /// How many deploys are waiting for this app.
    pub fn waiting(&self, app: &AppName) -> usize {
        let state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        state.queues.get(app.as_str()).map_or(0, VecDeque::len)
    }

    fn guard(&self, app: &AppName) -> AppGuard {
        AppGuard {
            table: Arc::clone(&self.0),
            app: app.as_str().to_string(),
        }
    }
}

pub struct AppGuard {
    table: Arc<LockTable>,
    app: String,
}

impl Drop for AppGuard {
    fn drop(&mut self) {
        self.table
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .busy
            .remove(&self.app);
        self.table.released.notify_all();
    }
}

/// Everything the deploy needs besides the `Manager`: config and ports to the outside world.
pub struct DeployRuntime {
    pub settings: DeploySettings,
    pub probe: Arc<dyn HealthProbe>,
    pub migrations: Arc<dyn MigrationRunner>,
    /// `None`: with no Caddy configured, the domain routes answer unavailable.
    pub caddy: Option<Arc<dyn CaddyAdmin>>,
    pub locks: AppLocks,
    /// Source of the pulled releases (GitHub); only called for apps with `github` configured.
    pub releases: Arc<dyn ReleaseSource>,
    /// Open connections on the old release's port, measured while draining.
    pub connections: Arc<dyn ConnectionCounter>,
    /// Reads the certificate that the proxy serves for a host.
    pub certificates: Arc<dyn CertificateProbe>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_acquire_conflicts_until_the_guard_drops() {
        let locks = AppLocks::default();
        let app = AppName::parse("api").unwrap();
        let guard = locks.acquire(&app).unwrap();
        assert!(matches!(locks.acquire(&app), Err(CoreError::Conflict(_))));
        let other = AppName::parse("web").unwrap();
        assert!(locks.acquire(&other).is_ok());
        drop(guard);
        assert!(locks.acquire(&app).is_ok());
    }

    fn policy(wait_ms: u64, max_waiting: usize) -> QueuePolicy {
        QueuePolicy {
            max_wait: Duration::from_millis(wait_ms),
            max_waiting,
        }
    }

    #[test]
    fn a_queued_acquire_waits_for_the_guard_and_then_proceeds() {
        let locks = Arc::new(AppLocks::default());
        let app = AppName::parse("api").unwrap();
        let guard = locks.acquire(&app).unwrap();
        let waiter = {
            let (locks, app) = (Arc::clone(&locks), app.clone());
            std::thread::spawn(move || locks.acquire_queued(&app, policy(5000, 2)).map(|_| ()))
        };
        while locks.waiting(&app) == 0 {
            std::thread::yield_now();
        }
        drop(guard);
        assert!(waiter.join().unwrap().is_ok());
        assert_eq!(locks.waiting(&app), 0);
    }

    #[test]
    fn a_full_queue_is_a_conflict_that_says_how_many_wait() {
        let locks = Arc::new(AppLocks::default());
        let app = AppName::parse("api").unwrap();
        let _guard = locks.acquire(&app).unwrap();
        let waiter = {
            let (locks, app) = (Arc::clone(&locks), app.clone());
            std::thread::spawn(move || locks.acquire_queued(&app, policy(300, 1)).map(|_| ()))
        };
        while locks.waiting(&app) == 0 {
            std::thread::yield_now();
        }
        let Err(CoreError::Conflict(message)) = locks.acquire_queued(&app, policy(300, 1)) else {
            panic!("a fila cheia deve recusar");
        };
        assert!(message.contains("1 waiting"), "{message}");
        assert!(matches!(
            waiter.join().unwrap(),
            Err(CoreError::Conflict(_))
        ));
    }

    #[test]
    fn a_wait_that_runs_out_leaves_the_queue_and_reports_its_position() {
        let locks = AppLocks::default();
        let app = AppName::parse("api").unwrap();
        let _guard = locks.acquire(&app).unwrap();
        let Err(CoreError::Conflict(message)) = locks.acquire_queued(&app, policy(20, 2)) else {
            panic!("a espera deve estourar");
        };
        assert!(message.contains("position 1"), "{message}");
        assert_eq!(locks.waiting(&app), 0);
    }

    #[test]
    fn without_a_queue_the_second_request_conflicts_at_once() {
        let locks = AppLocks::default();
        let app = AppName::parse("api").unwrap();
        let _guard = locks.acquire(&app).unwrap();
        assert!(matches!(
            locks.acquire_queued(&app, QueuePolicy::NONE),
            Err(CoreError::Conflict(_))
        ));
    }

    #[test]
    fn per_app_policy_overrides_the_global_one() {
        let mut settings = DeploySettings::new(Arch::X86_64);
        let custom = HealthPolicy {
            attempts: 3,
            ..HealthPolicy::default()
        };
        let config = AppDeployConfig {
            health: Some(custom),
            ..AppDeployConfig::default()
        };
        assert_eq!(settings.health_for(&config).attempts, 3);
        assert_eq!(
            settings.health_for(&AppDeployConfig::default()).attempts,
            10
        );
        settings.migration_timeout = Duration::from_secs(7);
        assert_eq!(
            settings.migration_timeout_for(&AppDeployConfig::default()),
            Duration::from_secs(7)
        );
    }
}
