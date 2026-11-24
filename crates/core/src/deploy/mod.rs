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
pub mod upload;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::app::{AppName, Arch};
use crate::caddy::CaddyAdmin;
use crate::error::CoreError;

use self::connections::ConnectionCounter;
use self::github::{GithubSource, ReleaseSource};
use self::http::{HealthProbe, LoopbackUrl};
use self::migrate::MigrationRunner;

pub const DEFAULT_MAX_RELEASE_BYTES: u64 = 128 * 1024 * 1024;
pub const DEFAULT_RETAIN_RELEASES: usize = 5;
/// Quanto a release antiga segue no ar depois da troca da rota, para as conexões em curso acabarem.
pub const DEFAULT_DRAIN: Duration = Duration::from_secs(10);
/// Quanto a release nova é vigiada depois da troca da rota antes de a antiga ser drenada.
pub const DEFAULT_SWITCH_WATCH: Duration = Duration::from_secs(5);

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
    /// Fonte GitHub para `deploy --from-release` e para o webhook.
    pub github: Option<GithubSource>,
    /// Política de balanceamento do Caddy entre as instâncias (padrão `round_robin`).
    pub lb_policy: crate::caddy::LbPolicy,
    /// Estratégia do arquivo de configuração; a escolhida pela API tem precedência.
    pub strategy: Option<hephaestus_api::DeployStrategy>,
    /// Tempo de drenagem da release antiga no deploy azul/verde.
    pub drain: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct DeploySettings {
    pub max_release_bytes: u64,
    /// Quantas releases manter; a atual e a anterior nunca saem.
    pub retain_releases: usize,
    pub host_arch: Arch,
    pub health: HealthPolicy,
    pub migration_timeout: Duration,
    /// Drenagem padrão da release antiga (azul/verde).
    pub drain: Duration,
    /// Vigia da release nova depois da troca da rota (azul/verde).
    pub switch_watch: Duration,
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
            drain: DEFAULT_DRAIN,
            switch_watch: DEFAULT_SWITCH_WATCH,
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
}

/// Arquitetura desta máquina, ou `None` se o binário foi compilado para outra.
pub fn host_arch() -> Option<Arch> {
    match std::env::consts::ARCH {
        "x86_64" => Some(Arch::X86_64),
        "aarch64" => Some(Arch::Aarch64),
        _ => None,
    }
}

/// Um deploy ou rollback por vez por app.
#[derive(Default)]
pub struct AppLocks(Arc<Mutex<HashSet<String>>>);

impl AppLocks {
    /// `Conflict` se já há uma operação em andamento nesta app.
    pub fn acquire(&self, app: &AppName) -> Result<AppGuard, CoreError> {
        let mut busy = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if !busy.insert(app.as_str().to_string()) {
            return Err(CoreError::Conflict(
                "já há um deploy em andamento nesta app".to_string(),
            ));
        }
        Ok(AppGuard {
            locks: Arc::clone(&self.0),
            app: app.as_str().to_string(),
        })
    }
}

pub struct AppGuard {
    locks: Arc<Mutex<HashSet<String>>>,
    app: String,
}

impl Drop for AppGuard {
    fn drop(&mut self) {
        self.locks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.app);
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
