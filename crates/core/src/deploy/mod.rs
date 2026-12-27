//! Ciclo de deploy: receber o artefato, instalar como release, trocar `current`, conferir a
//! saúde e voltar sozinho se a release nova não subir. As operações do `Manager` ficam em `ops`.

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
/// Quanto a release antiga segue no ar depois da troca da rota, para as conexões em curso acabarem.
pub const DEFAULT_DRAIN: Duration = Duration::from_secs(10);
/// Quanto a release nova é vigiada depois da troca da rota antes de a antiga ser drenada.
pub const DEFAULT_SWITCH_WATCH: Duration = Duration::from_secs(5);

/// Quanto um deploy espera na fila de uma app ocupada antes de receber 409.
pub const DEFAULT_QUEUE_WAIT: Duration = Duration::from_secs(60);
/// Quantos deploys podem esperar, por app.
pub const DEFAULT_QUEUE_MAX: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthPolicy {
    /// Timeout de cada tentativa.
    pub timeout: Duration,
    pub attempts: u32,
    /// Espera entre tentativas.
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

/// Config de deploy de uma app. Tudo opcional: sem `health_url`, a saúde é a unit estar ativa.
#[derive(Debug, Clone, Default)]
pub struct AppDeployConfig {
    pub health_url: Option<LoopbackUrl>,
    pub health: Option<HealthPolicy>,
    /// Comando de migração (argv, sem shell); relativo é resolvido dentro da release.
    pub migrate: Option<Vec<String>>,
    pub migration_timeout: Option<Duration>,
    /// `lock_timeout` of the migration; zero turns off the one in `[deploy]`.
    pub migration_lock_timeout: Option<Duration>,
    /// Check of the pending SQL, before the migration.
    pub migration_lint: Option<MigrationLint>,
    /// Fonte GitHub para `deploy --from-release` e para o webhook.
    pub github: Option<GithubSource>,
    /// Política de balanceamento do Caddy entre as instâncias (padrão `round_robin`).
    pub lb_policy: crate::caddy::LbPolicy,
    /// Estratégia do arquivo de configuração; a escolhida pela API tem precedência.
    pub strategy: Option<hephaestus_api::DeployStrategy>,
    /// Tempo de drenagem da release antiga no deploy azul/verde.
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
    /// Quantas releases manter; a atual e a anterior nunca saem.
    pub retain_releases: usize,
    pub host_arch: Arch,
    pub health: HealthPolicy,
    pub migration_timeout: Duration,
    /// Default `lock_timeout` of the migrations; zero leaves the one of the database.
    pub migration_lock_timeout: Duration,
    /// Drenagem padrão da release antiga (azul/verde).
    pub drain: Duration,
    /// Vigia da release nova depois da troca da rota (azul/verde).
    pub switch_watch: Duration,
    /// Fila de deploys por app (o segundo deploy espera em vez de receber 409).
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

/// Arquitetura desta máquina, ou `None` se o binário foi compilado para outra.
pub fn host_arch() -> Option<Arch> {
    match std::env::consts::ARCH {
        "x86_64" => Some(Arch::X86_64),
        "aarch64" => Some(Arch::Aarch64),
        _ => None,
    }
}

/// Um deploy ou rollback por vez por app; os seguintes esperam em fila (FIFO) com teto.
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
    /// Bilhetes de quem espera, por app, na ordem de chegada.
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

/// Quanto esperar na fila de uma app e quantos podem esperar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuePolicy {
    pub max_wait: Duration,
    pub max_waiting: usize,
}

impl QueuePolicy {
    /// Sem espera: quem encontra a app ocupada recebe 409 na hora.
    pub const NONE: Self = Self {
        max_wait: Duration::ZERO,
        max_waiting: 0,
    };
}

impl AppLocks {
    /// `Conflict` se já há uma operação em andamento nesta app (sem fila).
    pub fn acquire(&self, app: &AppName) -> Result<AppGuard, CoreError> {
        let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.busy.contains(app.as_str()) || state.queues.contains_key(app.as_str()) {
            return Err(CoreError::Conflict(
                tr(
                    "there is already a deploy in progress for this app",
                    "já há um deploy em andamento nesta app",
                )
                .to_string(),
            ));
        }
        state.busy.insert(app.as_str().to_string());
        Ok(self.guard(app))
    }

    /// Pega a trava da app; ocupada, entra na fila e espera até `policy.max_wait`.
    /// `Conflict` com a posição se a fila está cheia ou a espera estoura.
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
                // A saída pode ter deixado outro bilhete na frente de uma trava livre.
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

    /// Quantos deploys esperam por esta app.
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

/// Tudo que o deploy precisa além do `Manager`: config e portas para o mundo de fora.
pub struct DeployRuntime {
    pub settings: DeploySettings,
    pub probe: Arc<dyn HealthProbe>,
    pub migrations: Arc<dyn MigrationRunner>,
    /// `None`: sem Caddy configurado, as rotas de domínio respondem indisponível.
    pub caddy: Option<Arc<dyn CaddyAdmin>>,
    pub locks: AppLocks,
    /// Fonte das releases puxadas (GitHub); só é chamada para apps com `github` configurado.
    pub releases: Arc<dyn ReleaseSource>,
    /// Conexões abertas na porta da release antiga, medidas na drenagem.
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
        assert!(message.contains("1 esperando"), "{message}");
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
