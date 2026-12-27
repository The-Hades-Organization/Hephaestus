//! Typed configuration, read once at startup. A missing or invalid file stops the process with a message that
//! says what to fix; there is no default value for a secret.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use std::collections::HashMap;
use std::sync::Arc;

use hephaestus_api::{Lang, tr};
use hephaestus_core::actor::Actor;
use hephaestus_core::app::AppName;
use hephaestus_core::caddy::HttpCaddy;
use hephaestus_core::deploy::github::{GithubSource, Secret, parse_minisign_key};
use hephaestus_core::deploy::http::{HttpProbe, LoopbackUrl};
use hephaestus_core::deploy::migrate::{CommandMigration, MigrationCheck};
use hephaestus_core::deploy::{
    AppDeployConfig, AppLocks, DeployRuntime, DeploySettings, HealthPolicy, MigrationLint,
    QueuePolicy, host_arch,
};
use hephaestus_core::logs::DEFAULT_READ_TIMEOUT_SECS;
use hephaestus_core::postgres::PostgresSettings;
use hephaestus_core::postgres::backups::RetentionPolicy;
use serde::Deserialize;

use crate::auth::{TokenKind, parse_digest};
use crate::certificate_probe::TlsProbe;
use crate::github_client::{HttpsReleaseSource, Timeouts};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/hephaestus/config.toml";

const CONFIG_READ_CAP: u64 = 256 * 1024;
const HTTP_PORT_MIN: u16 = 1024;
const TIMEOUT_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=120;
const PANEL_TTL_SECS_RANGE: std::ops::RangeInclusive<u64> = 60..=7 * 24 * 3_600;
const BODY_BYTES_RANGE: std::ops::RangeInclusive<usize> = 1024..=1024 * 1024;
/// Characters that systemd interprets in a unit: the apps root is interpolated into units.
const UNIT_UNSAFE_CHARS: [char; 4] = ['%', '$', '"', '\\'];

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(
        "{}", hephaestus_api::tr!("could not read {}: {}; create the file (it can be empty to use the \
         defaults)", "não consegui ler {}: {}; crie o arquivo (ele pode ser vazio para usar \
         os padrões)", .path.display(), .reason)
    )]
    Read { path: PathBuf, reason: String },
    #[error("{}", hephaestus_api::tr!("invalid configuration: {}", "configuração inválida: {}", .0))]
    Parse(String),
    #[error("{}", hephaestus_api::tr!("invalid configuration: {}", "configuração inválida: {}", .0))]
    Invalid(String),
}

/// API token for the HTTP interface. Only its SHA-256 is in the file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenConfig {
    pub name: String,
    pub kind: TokenKind,
    /// SHA-256 of the token in lowercase hexadecimal (64 characters).
    pub sha256: String,
    /// Only for `kind = "peer"`: the role the peer gets (`reader`, the default, or `operator`).
    #[serde(default)]
    pub role: Option<PeerRoleConfig>,
}

/// Roles that a peer token can get. There is no `admin`: a peer never manages grants or env.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerRoleConfig {
    /// Named `leitor` up to 0.2; the old name is still read.
    #[serde(alias = "leitor")]
    Reader,
    /// Named `operador` up to 0.2; the old name is still read.
    #[serde(alias = "operador")]
    Operator,
}

impl TokenConfig {
    pub fn peer_role(&self) -> hephaestus_core::actor::PeerRole {
        self.role
            .map_or_else(Default::default, PeerRoleConfig::role)
    }
}

impl PeerRoleConfig {
    pub const fn role(self) -> hephaestus_core::actor::PeerRole {
        match self {
            Self::Reader => hephaestus_core::actor::PeerRole::Reader,
            Self::Operator => hephaestus_core::actor::PeerRole::Operator,
        }
    }
}

/// Web panel user. The password is stored as an argon2 PHC hash (`$argon2id$...`), never in the clear.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelUserConfig {
    /// Becomes the actor `panel:<name>`; its roles are the actor's roles, as with any other actor.
    pub name: String,
    pub password_hash: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub apps_root: PathBuf,
    pub state_db: PathBuf,
    pub socket_path: PathBuf,
    /// OS users accepted on the socket, by uid (by default root can always connect).
    pub socket_allowed_uids: Vec<u32>,
    /// HTTP port on 127.0.0.1.
    pub http_port: u16,
    pub systemd_unit_dir: PathBuf,
    pub cgroup_root: PathBuf,
    pub passwd_file: PathBuf,
    pub request_timeout_secs: u64,
    /// Limit for the deploy routes (upload, pull, rollback); never below `request_timeout_secs`.
    pub deploy_request_timeout_secs: u64,
    pub systemd_timeout_secs: u64,
    pub max_body_bytes: usize,
    pub tokens: Vec<TokenConfig>,
    /// Peer route: requests per minute, summed over all peers (above this, 429 with `Retry-After`).
    pub peer_rate_per_minute: u32,
    /// Body limit on the peer route (smaller than on the others: a peer does not send releases).
    pub peer_max_body_bytes: usize,
    /// Peers that this host's panel, CLI and MCP query (`[[peers]]`).
    pub peers: Vec<hephaestus_peer::PeerConfig>,
    /// Web panel users. With an empty list the panel is not mounted (its routes return 404).
    pub panel_users: Vec<PanelUserConfig>,
    /// Session cookie with `Secure`. Turn it off only behind plain HTTP on loopback.
    pub panel_secure_cookie: bool,
    pub panel_session_ttl_secs: u64,
    /// Serves fictional apps, audit trail and metrics (read-only), marked as sample data.
    pub panel_demo: bool,
    /// Language of the API messages, the panel and MCP over HTTP: `en` (the default) or `pt-BR`.
    pub language: Option<Lang>,
    pub deploy: DeployConfig,
    pub postgres: PostgresConfig,
    pub logs: LogsConfig,
    pub health: HealthConfig,
    pub events: EventsConfig,
    pub instances: InstancesConfig,
    pub env_history: EnvHistoryConfig,
}

/// `[logs]` section: reading from journald.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LogsConfig {
    /// Time limit of a log read without `follow`.
    pub read_timeout_secs: u64,
}

impl Default for LogsConfig {
    fn default() -> Self {
        Self {
            read_timeout_secs: DEFAULT_READ_TIMEOUT_SECS,
        }
    }
}

/// `[instances]` section: several processes per app, with ports allocated by the daemon.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InstancesConfig {
    /// Maximum number of instances per app.
    pub max_per_app: u8,
    /// Range for the ports of instances 1.. (instance 0 keeps the app's port).
    pub port_start: u16,
    pub port_end: u16,
    /// Limit for the sum of `MemoryMax` over all instances of all apps, in MiB.
    pub memory_ceiling_mb: u32,
}

impl Default for InstancesConfig {
    fn default() -> Self {
        let defaults = hephaestus_core::instances::InstanceLimits::default();
        Self {
            max_per_app: defaults.max_instances,
            port_start: *defaults.port_range.start(),
            port_end: *defaults.port_range.end(),
            memory_ceiling_mb: defaults.memory_ceiling_mb,
        }
    }
}

const INSTANCES_PER_APP_RANGE: std::ops::RangeInclusive<u8> = 1..=64;

impl InstancesConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        require_range(
            "[instances] max_per_app",
            self.max_per_app,
            &INSTANCES_PER_APP_RANGE,
        )?;
        if self.port_start < 1024 || self.port_end < self.port_start {
            return Err(ConfigError::Invalid(
                tr(
                    "[instances] port_start/port_end: range from 1024, with end >= start",
                    "[instances] port_start/port_end: faixa a partir de 1024, com fim >= início",
                )
                .to_string(),
            ));
        }
        require_range(
            "[instances] memory_ceiling_mb",
            self.memory_ceiling_mb,
            &(16..=1_048_576),
        )
    }

    pub fn limits(&self) -> hephaestus_core::instances::InstanceLimits {
        hephaestus_core::instances::InstanceLimits {
            max_instances: self.max_per_app,
            port_range: self.port_start..=self.port_end,
            memory_ceiling_mb: self.memory_ceiling_mb,
        }
    }
}

/// `[events]` section: event timeline per app.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EventsConfig {
    /// How long events stay in SQLite.
    pub retention_days: u64,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self {
            retention_days: hephaestus_core::events::DEFAULT_RETENTION_DAYS,
        }
    }
}

const EVENTS_RETENTION_DAYS_RANGE: std::ops::RangeInclusive<u64> =
    1..=hephaestus_core::events::MAX_RETENTION_DAYS;

impl EventsConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        require_range(
            "[events] retention_days",
            self.retention_days,
            &EVENTS_RETENTION_DAYS_RANGE,
        )
    }

    pub const fn retention(&self) -> Duration {
        Duration::from_secs(self.retention_days * 86_400)
    }
}

/// `[env_history]` section: versions of each app's `env`, with encrypted values.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EnvHistoryConfig {
    /// Key file (0600), created on the first startup if it does not exist. Losing the key loses the values in
    /// the history, not the `env` in use.
    pub key_file: PathBuf,
    /// Versions kept per app.
    pub retention_versions: u32,
}

impl Default for EnvHistoryConfig {
    fn default() -> Self {
        Self {
            key_file: PathBuf::from("/var/lib/hephaestus/env-history.key"),
            retention_versions: hephaestus_core::env_history::DEFAULT_RETENTION,
        }
    }
}

const ENV_HISTORY_RETENTION_RANGE: std::ops::RangeInclusive<u32> =
    1..=hephaestus_core::env_history::MAX_RETENTION;

impl EnvHistoryConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        require_absolute("[env_history] key_file", &self.key_file)?;
        require_range(
            "[env_history] retention_versions",
            self.retention_versions,
            &ENV_HISTORY_RETENTION_RANGE,
        )
    }
}

/// `[health]` section: periodic availability checks of the apps.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HealthConfig {
    pub enabled: bool,
    /// Interval between rounds.
    pub interval_secs: u64,
    /// Maximum time of each check (connection and response).
    pub timeout_secs: u64,
    /// How many apps are checked at the same time within a round.
    pub concurrency: usize,
    /// Consecutive failures before the app counts as down.
    pub failure_threshold: u32,
    /// How long the raw checks are kept.
    pub raw_retention_hours: u64,
    /// How long the hourly aggregates and the transitions are kept.
    pub retention_days: u64,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: 30,
            timeout_secs: 3,
            concurrency: 2,
            failure_threshold: hephaestus_core::availability::DEFAULT_FAILURE_THRESHOLD,
            raw_retention_hours: hephaestus_core::availability::DEFAULT_RAW_RETENTION_HOURS,
            retention_days: hephaestus_core::availability::DEFAULT_RETENTION_DAYS,
        }
    }
}

const MONITOR_INTERVAL_SECS_RANGE: std::ops::RangeInclusive<u64> = 5..=3_600;
const HEALTH_TIMEOUT_SECS_CHECK_RANGE: std::ops::RangeInclusive<u64> = 1..=30;
const HEALTH_CONCURRENCY_RANGE: std::ops::RangeInclusive<usize> = 1..=4;
const HEALTH_FAILURES_RANGE: std::ops::RangeInclusive<u32> = 1..=10;
const HEALTH_RAW_HOURS_RANGE: std::ops::RangeInclusive<u64> = 1..=720;
const HEALTH_RETENTION_DAYS_RANGE: std::ops::RangeInclusive<u64> = 1..=365;

impl HealthConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        require_range(
            "[health] interval_secs",
            self.interval_secs,
            &MONITOR_INTERVAL_SECS_RANGE,
        )?;
        require_range(
            "[health] timeout_secs",
            self.timeout_secs,
            &HEALTH_TIMEOUT_SECS_CHECK_RANGE,
        )?;
        require_range(
            "[health] concurrency",
            self.concurrency,
            &HEALTH_CONCURRENCY_RANGE,
        )?;
        require_range(
            "[health] failure_threshold",
            self.failure_threshold,
            &HEALTH_FAILURES_RANGE,
        )?;
        require_range(
            "[health] raw_retention_hours",
            self.raw_retention_hours,
            &HEALTH_RAW_HOURS_RANGE,
        )?;
        require_range(
            "[health] retention_days",
            self.retention_days,
            &HEALTH_RETENTION_DAYS_RANGE,
        )?;
        if self.timeout_secs >= self.interval_secs {
            return Err(ConfigError::Invalid(
                tr(
                    "[health] timeout_secs must be less than interval_secs",
                    "[health] timeout_secs deve ser menor que interval_secs",
                )
                .to_string(),
            ));
        }
        Ok(())
    }

    pub const fn retention(&self) -> Duration {
        Duration::from_secs(self.retention_days * 86_400)
    }

    pub const fn raw_retention(&self) -> Duration {
        Duration::from_secs(self.raw_retention_hours * 3_600)
    }
}

/// `[postgres]` section: managed database, native to the machine. Off by default.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PostgresConfig {
    pub enabled: bool,
    /// Administration superuser, reached through the local socket.
    pub admin_user: String,
    pub socket_dir: PathBuf,
    /// Directory of `psql`, `pg_dump` and `pg_restore`; when absent, `PATH` is used.
    pub bin_dir: Option<PathBuf>,
    pub backup_dir: PathBuf,
    /// Hour (UTC) of the scheduled backup, the default for all apps.
    pub backup_hour_utc: u8,
    /// Hour (UTC) per app, instead of the default.
    pub app_backup_hours: BTreeMap<String, u8>,
    pub keep_daily: u32,
    pub keep_weekly: u32,
    /// Offsite copy command, with `{file}`, `{app}` and `{name}`.
    pub offsite_command: Option<String>,
    pub offsite_timeout_secs: u64,
    /// Time limit of each `psql`, `pg_dump` and `pg_restore`.
    pub command_timeout_secs: u64,
    /// Attempts (1 s each) to check the app's health after the restore.
    pub health_attempts: u32,
}

impl Default for PostgresConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            admin_user: "hephaestus".to_string(),
            socket_dir: PathBuf::from("/var/run/postgresql"),
            bin_dir: None,
            backup_dir: PathBuf::from("/var/lib/hephaestus/backups"),
            backup_hour_utc: 3,
            app_backup_hours: BTreeMap::new(),
            keep_daily: RetentionPolicy::default().daily,
            keep_weekly: RetentionPolicy::default().weekly,
            offsite_command: None,
            offsite_timeout_secs: 300,
            command_timeout_secs: 3600,
            health_attempts: 15,
        }
    }
}

impl PostgresConfig {
    pub fn settings(&self) -> PostgresSettings {
        PostgresSettings {
            admin_user: self.admin_user.clone(),
            socket_dir: self.socket_dir.clone(),
            bin_dir: self.bin_dir.clone(),
            backup_dir: self.backup_dir.clone(),
            default_backup_hour_utc: self.backup_hour_utc,
            app_backup_hours: self.app_backup_hours.clone(),
            retention: RetentionPolicy {
                daily: self.keep_daily,
                weekly: self.keep_weekly,
            },
            offsite_command: self.offsite_command.clone(),
            offsite_timeout: Duration::from_secs(self.offsite_timeout_secs),
            command_timeout: Duration::from_secs(self.command_timeout_secs),
            health_attempts: self.health_attempts,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            apps_root: PathBuf::from("/srv/apps"),
            state_db: PathBuf::from("/var/lib/hephaestus/state.db"),
            socket_path: PathBuf::from("/run/hephaestus/api.sock"),
            socket_allowed_uids: vec![0],
            http_port: 8787,
            systemd_unit_dir: PathBuf::from("/etc/systemd/system"),
            cgroup_root: PathBuf::from("/sys/fs/cgroup"),
            passwd_file: PathBuf::from("/etc/passwd"),
            request_timeout_secs: 15,
            deploy_request_timeout_secs: 120,
            systemd_timeout_secs: 10,
            max_body_bytes: 64 * 1024,
            tokens: Vec::new(),
            peer_rate_per_minute: 600,
            peer_max_body_bytes: 64 * 1024,
            peers: Vec::new(),
            panel_users: Vec::new(),
            panel_secure_cookie: true,
            panel_session_ttl_secs: 8 * 3_600,
            panel_demo: false,
            language: None,
            deploy: DeployConfig::default(),
            postgres: PostgresConfig::default(),
            logs: LogsConfig::default(),
            health: HealthConfig::default(),
            events: EventsConfig::default(),
            instances: InstancesConfig::default(),
            env_history: EnvHistoryConfig::default(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let config = Self::read(path)?;
        config.validate()?;
        Ok(config)
    }

    /// The file before the validation, so that the daemon can report its problems in the language
    /// that the file asks for.
    pub(crate) fn read(path: &Path) -> Result<Self, ConfigError> {
        let text = read_capped(path).map_err(|error| ConfigError::Read {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
        Self::from_toml(&text)
    }

    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let config = Self::from_toml(text)?;
        config.validate()?;
        Ok(config)
    }

    fn from_toml(text: &str) -> Result<Self, ConfigError> {
        toml::from_str(text).map_err(|error| ConfigError::Parse(error.to_string()))
    }

    pub const fn panel_session_ttl(&self) -> Duration {
        Duration::from_secs(self.panel_session_ttl_secs)
    }

    pub fn deploy_request_timeout(&self) -> Duration {
        Duration::from_secs(self.deploy_request_timeout_secs).max(self.request_timeout())
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.request_timeout_secs)
    }

    pub const fn logs_read_timeout(&self) -> Duration {
        Duration::from_secs(self.logs.read_timeout_secs)
    }

    pub fn systemd_timeout(&self) -> Duration {
        Duration::from_secs(self.systemd_timeout_secs)
    }

    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        require_absolute("apps_root", &self.apps_root)?;
        require_absolute("state_db", &self.state_db)?;
        require_absolute("socket_path", &self.socket_path)?;
        require_absolute("systemd_unit_dir", &self.systemd_unit_dir)?;
        require_absolute("cgroup_root", &self.cgroup_root)?;
        require_absolute("passwd_file", &self.passwd_file)?;
        let root = self.apps_root.to_string_lossy();
        if root
            .chars()
            .any(|c| c.is_whitespace() || UNIT_UNSAFE_CHARS.contains(&c))
        {
            return Err(ConfigError::Invalid(
                tr("apps_root cannot have a space, %, $, \" or \\ (the path goes into the systemd units)", "apps_root não pode ter espaço, %, $, \" nem \\ (o caminho entra nas units do \
                 systemd)").to_string(),
            ));
        }
        if !(1..=100_000).contains(&self.peer_rate_per_minute) {
            return Err(ConfigError::Invalid(
                tr(
                    "peer_rate_per_minute must be between 1 and 100000",
                    "peer_rate_per_minute deve ficar entre 1 e 100000",
                )
                .to_string(),
            ));
        }
        if !(1024..=1024 * 1024).contains(&self.peer_max_body_bytes) {
            return Err(ConfigError::Invalid(
                tr(
                    "peer_max_body_bytes must be between 1024 and 1048576",
                    "peer_max_body_bytes deve ficar entre 1024 e 1048576",
                )
                .to_string(),
            ));
        }
        hephaestus_peer::Peers::new(self.peers.clone())
            .map_err(|error| ConfigError::Invalid(error.to_string()))?;
        if self.http_port < HTTP_PORT_MIN {
            return Err(ConfigError::Invalid(tr!(
                "http_port must be {HTTP_PORT_MIN} or more",
                "http_port deve ser {HTTP_PORT_MIN} ou mais"
            )));
        }
        require_range(
            "panel_session_ttl_secs",
            self.panel_session_ttl_secs,
            &PANEL_TTL_SECS_RANGE,
        )?;
        require_range(
            "request_timeout_secs",
            self.request_timeout_secs,
            &TIMEOUT_SECS_RANGE,
        )?;
        require_range(
            "deploy_request_timeout_secs",
            self.deploy_request_timeout_secs,
            &DEPLOY_TIMEOUT_SECS_RANGE,
        )?;
        require_range(
            "systemd_timeout_secs",
            self.systemd_timeout_secs,
            &TIMEOUT_SECS_RANGE,
        )?;
        require_range("max_body_bytes", self.max_body_bytes, &BODY_BYTES_RANGE)?;
        if self.socket_allowed_uids.is_empty() {
            return Err(ConfigError::Invalid(
                tr(
                    "socket_allowed_uids cannot be empty",
                    "socket_allowed_uids não pode ser vazio",
                )
                .to_string(),
            ));
        }
        require_range(
            "[logs] read_timeout_secs",
            self.logs.read_timeout_secs,
            &TIMEOUT_SECS_RANGE,
        )?;
        self.health.validate()?;
        self.events.validate()?;
        self.instances.validate()?;
        self.env_history.validate()?;
        self.deploy.validate()?;
        if self.postgres.enabled {
            self.postgres
                .settings()
                .validate()
                .map_err(|error| ConfigError::Invalid(format!("[postgres] {error}")))?;
        }
        self.validate_tokens()
    }

    fn validate_tokens(&self) -> Result<(), ConfigError> {
        let mut seen = Vec::new();
        for token in &self.tokens {
            let actor = match token.kind {
                TokenKind::Panel => Actor::panel(&token.name),
                TokenKind::Mcp => Actor::mcp(&token.name),
                TokenKind::Peer => Actor::peer(&token.name, "origem", token.peer_role()),
            }
            .map_err(|_| {
                ConfigError::Invalid(tr!(
                    "invalid token name: {:?}",
                    "nome de token inválido: {:?}",
                    token.name
                ))
            })?;
            if seen.contains(&actor) {
                return Err(ConfigError::Invalid(tr!(
                    "repeated token: {actor}",
                    "token repetido: {actor}"
                )));
            }
            if token.role.is_some() && token.kind != TokenKind::Peer {
                return Err(ConfigError::Invalid(tr!(
                    "role is only valid on a token of kind peer ({})",
                    "role só vale em token do tipo peer ({})",
                    token.name
                )));
            }
            if parse_digest(&token.sha256).is_none() {
                return Err(ConfigError::Invalid(tr!(
                    "the sha256 of token {actor} must have 64 lowercase hexadecimal characters",
                    "o sha256 do token {actor} deve ter 64 caracteres hexadecimais minúsculos"
                )));
            }
            seen.push(actor);
        }
        Ok(())
    }
}

const RELEASE_BYTES_RANGE: std::ops::RangeInclusive<u64> = 1024..=2 * 1024 * 1024 * 1024;
/// The current and the previous release are never removed, so fewer than two would make no sense.
const RETAIN_RANGE: std::ops::RangeInclusive<usize> = 2..=100;
const HEALTH_TIMEOUT_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=60;
const HEALTH_ATTEMPTS_RANGE: std::ops::RangeInclusive<u32> = 1..=120;
const HEALTH_INTERVAL_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=30;
const MIGRATION_TIMEOUT_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=3600;
/// 0 leaves the `lock_timeout` of the database, which by default waits forever.
const MIGRATION_LOCK_TIMEOUT_MS_RANGE: std::ops::RangeInclusive<u64> = 0..=600_000;
const GITHUB_TIMEOUT_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=120;
const GITHUB_DOWNLOAD_SECS_RANGE: std::ops::RangeInclusive<u64> = 10..=3600;
/// Draining of the old release and watch of the new one after the route switch (blue/green).
const DRAIN_SECS_RANGE: std::ops::RangeInclusive<u64> =
    0..=hephaestus_core::deploy::overrides::MAX_DRAIN_SECS;
const SWITCH_WATCH_SECS_RANGE: std::ops::RangeInclusive<u64> = 0..=120;
const CADDY_TIMEOUT_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=60;
/// Wait in an app's deploy queue; 0 turns the queue off (the second deploy gets 409 at once).
const QUEUE_WAIT_SECS_RANGE: std::ops::RangeInclusive<u64> = 0..=600;
const DEPLOY_TIMEOUT_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=3600;
const QUEUE_MAX_RANGE: std::ops::RangeInclusive<usize> = 0..=16;

/// `[deploy]`: limits of the deploy cycle and the address of the Caddy admin API.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DeployConfig {
    pub max_release_bytes: u64,
    pub retain_releases: usize,
    pub health_timeout_secs: u64,
    pub health_attempts: u32,
    pub health_interval_secs: u64,
    pub migration_timeout_secs: u64,
    /// Default `lock_timeout` of the migrations, in milliseconds; 0 sets none.
    pub migration_lock_timeout_ms: u64,
    /// Eugene binary, used by the apps that declare `migration_sql`.
    pub eugene_path: PathBuf,
    pub caddy_admin_url: String,
    pub caddy_server: String,
    pub caddy_timeout_secs: u64,
    /// Where Caddy answers TLS on this machine, to read the certificate of each domain.
    pub caddy_tls_addr: SocketAddr,
    /// How long the old release stays up after the route switch (blue/green).
    pub drain_secs: u64,
    /// How long the new release is watched after the switch; if its health fails, the route goes back.
    pub switch_watch_secs: u64,
    /// How long a deploy waits in the queue of a busy app before it gets 409.
    pub queue_wait_secs: u64,
    /// How many deploys can wait per app; above this, 409.
    pub queue_max: usize,
    /// Timeout of the GitHub API calls and of the asset download.
    pub github_api_timeout_secs: u64,
    pub github_download_timeout_secs: u64,
    /// `[deploy.apps.<name>]`: health and migration settings of one app.
    pub apps: HashMap<String, AppDeployFile>,
}

impl Default for DeployConfig {
    fn default() -> Self {
        Self {
            max_release_bytes: hephaestus_core::deploy::DEFAULT_MAX_RELEASE_BYTES,
            retain_releases: hephaestus_core::deploy::DEFAULT_RETAIN_RELEASES,
            health_timeout_secs: 5,
            health_attempts: 10,
            health_interval_secs: 1,
            migration_timeout_secs: 120,
            migration_lock_timeout_ms: 0,
            eugene_path: PathBuf::from("/usr/local/bin/eugene"),
            caddy_admin_url: "http://127.0.0.1:2019".to_string(),
            caddy_server: "srv0".to_string(),
            caddy_timeout_secs: 5,
            caddy_tls_addr: SocketAddr::from(([127, 0, 0, 1], 443)),
            drain_secs: 10,
            switch_watch_secs: 5,
            queue_wait_secs: hephaestus_core::deploy::DEFAULT_QUEUE_WAIT.as_secs(),
            queue_max: hephaestus_core::deploy::DEFAULT_QUEUE_MAX,
            github_api_timeout_secs: 15,
            github_download_timeout_secs: 300,
            apps: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AppDeployFile {
    pub health_url: Option<String>,
    pub health_timeout_secs: Option<u64>,
    pub health_attempts: Option<u32>,
    /// Migration command (argv, no shell).
    pub migrate: Option<Vec<String>>,
    pub migration_timeout_secs: Option<u64>,
    /// `lock_timeout` of this app's migration, in milliseconds; 0 turns off the default.
    pub migration_lock_timeout_ms: Option<u64>,
    /// Command (argv, no shell) that prints the pending SQL, for Eugene to check before `migrate`.
    pub migration_sql: Option<Vec<String>>,
    /// What a finding does: `warn` (default) reports it, `block` refuses the deploy.
    pub migration_lint: Option<String>,
    /// Eugene hint ids to ignore, such as `E4`.
    pub migration_lint_ignore: Vec<String>,
    /// `[deploy.apps.<name>.github]`: where to pull the releases from.
    pub github: Option<GithubFile>,
    /// Load balancing in Caddy between the instances: `round_robin` (default), `least_conn`, `random`,
    /// `ip_hash` or `first`.
    pub lb_policy: Option<String>,
    /// Deploy strategy: `blue_green` or `restart`. When absent, it is `blue_green` if there is a `health_url`
    /// and `restart` if there is none.
    pub strategy: Option<String>,
    /// This app's own drain time, in seconds.
    pub drain_secs: Option<u64>,
}

/// Release source of an app. The secrets are in 0600 files, never in the TOML.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GithubFile {
    /// `owner/name`.
    pub repo: String,
    /// Asset name, with `{tag}`, `{arch}` and `{target}`.
    pub asset_pattern: String,
    /// Checksums file published in the release (default `SHA256SUMS`).
    pub checksums_name: Option<String>,
    /// minisign public key (contents of the `.pub` file); when set, the signature is required.
    pub minisign_public_key: Option<String>,
    /// Read token for a private repository.
    pub token_file: Option<PathBuf>,
    /// HMAC secret of the webhook; without it the webhook route does not exist for the app.
    pub webhook_secret_file: Option<PathBuf>,
    /// Also accepts a `workflow_run` that completed successfully.
    #[serde(default)]
    pub webhook_workflow_run: bool,
}

impl GithubFile {
    fn source(&self, name: &str) -> Result<GithubSource, ConfigError> {
        let field = |what: &str, why: String| {
            ConfigError::Invalid(format!("deploy.apps.{name}.github.{what}: {why}"))
        };
        let mut source = GithubSource::new(
            &self.repo,
            &self.asset_pattern,
            self.checksums_name.as_deref(),
        )
        .map_err(|error| field("repo/asset_pattern/checksums_name", error.to_string()))?;
        if let Some(key) = &self.minisign_public_key {
            source.minisign_key = Some(
                parse_minisign_key(key)
                    .map_err(|error| field("minisign_public_key", error.to_string()))?,
            );
        }
        source.webhook_workflow_run = self.webhook_workflow_run;
        if self.webhook_workflow_run && self.webhook_secret_file.is_none() {
            return Err(field(
                "webhook_workflow_run",
                tr("needs webhook_secret_file", "exige webhook_secret_file").to_string(),
            ));
        }
        Ok(source)
    }

    /// The source with its secrets read from the files. A file that is missing or has too open permissions
    /// stops the startup.
    fn load(&self, name: &str) -> Result<GithubSource, ConfigError> {
        let mut source = self.source(name)?;
        if let Some(path) = &self.token_file {
            source.token = Some(read_secret(
                &format!("deploy.apps.{name}.github.token_file"),
                path,
            )?);
        }
        if let Some(path) = &self.webhook_secret_file {
            source.webhook_secret = Some(read_secret(
                &format!("deploy.apps.{name}.github.webhook_secret_file"),
                path,
            )?);
        }
        Ok(source)
    }
}

/// Reads a secret from a regular file with an absolute path, no group/other access and some content.
fn read_secret(field: &str, path: &Path) -> Result<Secret, ConfigError> {
    use std::os::unix::fs::PermissionsExt;
    require_absolute(field, path)?;
    let bad = |why: &str| ConfigError::Invalid(format!("{field}: {why}"));
    let meta = std::fs::metadata(path).map_err(|_| {
        bad(tr(
            "the file could not be read",
            "arquivo não pôde ser lido",
        ))
    })?;
    if !meta.is_file() {
        return Err(bad(tr("not a regular file", "não é um arquivo regular")));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(bad(tr(
            "permissions too open (use chmod 600)",
            "permissões abertas demais (use chmod 600)",
        )));
    }
    let text = std::fs::read_to_string(path).map_err(|_| {
        bad(tr(
            "the file could not be read",
            "arquivo não pôde ser lido",
        ))
    })?;
    let value = text.trim();
    if value.is_empty() {
        return Err(bad(tr("empty file", "arquivo vazio")));
    }
    Ok(Secret::new(value.to_string()))
}

impl DeployConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        require_range(
            "deploy.max_release_bytes",
            self.max_release_bytes,
            &RELEASE_BYTES_RANGE,
        )?;
        require_range(
            "deploy.retain_releases",
            self.retain_releases,
            &RETAIN_RANGE,
        )?;
        require_range(
            "deploy.health_timeout_secs",
            self.health_timeout_secs,
            &HEALTH_TIMEOUT_SECS_RANGE,
        )?;
        require_range(
            "deploy.health_attempts",
            self.health_attempts,
            &HEALTH_ATTEMPTS_RANGE,
        )?;
        require_range(
            "deploy.health_interval_secs",
            self.health_interval_secs,
            &HEALTH_INTERVAL_SECS_RANGE,
        )?;
        require_range(
            "deploy.migration_timeout_secs",
            self.migration_timeout_secs,
            &MIGRATION_TIMEOUT_SECS_RANGE,
        )?;
        require_range(
            "deploy.migration_lock_timeout_ms",
            self.migration_lock_timeout_ms,
            &MIGRATION_LOCK_TIMEOUT_MS_RANGE,
        )?;
        require_absolute("deploy.eugene_path", &self.eugene_path)?;
        require_range(
            "deploy.github_api_timeout_secs",
            self.github_api_timeout_secs,
            &GITHUB_TIMEOUT_SECS_RANGE,
        )?;
        require_range(
            "deploy.github_download_timeout_secs",
            self.github_download_timeout_secs,
            &GITHUB_DOWNLOAD_SECS_RANGE,
        )?;
        require_range("deploy.drain_secs", self.drain_secs, &DRAIN_SECS_RANGE)?;
        require_range(
            "deploy.switch_watch_secs",
            self.switch_watch_secs,
            &SWITCH_WATCH_SECS_RANGE,
        )?;
        require_range(
            "deploy.caddy_timeout_secs",
            self.caddy_timeout_secs,
            &CADDY_TIMEOUT_SECS_RANGE,
        )?;
        require_range(
            "deploy.queue_wait_secs",
            self.queue_wait_secs,
            &QUEUE_WAIT_SECS_RANGE,
        )?;
        require_range("deploy.queue_max", self.queue_max, &QUEUE_MAX_RANGE)?;
        self.caddy()?;
        if !self.caddy_tls_addr.ip().is_loopback() || self.caddy_tls_addr.port() == 0 {
            return Err(ConfigError::Invalid(
                tr(
                    "deploy.caddy_tls_addr must be a loopback address with a port",
                    "deploy.caddy_tls_addr deve ser um endereço de loopback com porta",
                )
                .to_string(),
            ));
        }
        for (name, app) in &self.apps {
            AppName::parse(name).map_err(|_| {
                ConfigError::Invalid(tr!(
                    "deploy.apps: invalid app name: {name:?}",
                    "deploy.apps: nome de app inválido: {name:?}"
                ))
            })?;
            self.app_settings(name, app, false)?;
        }
        Ok(())
    }

    fn caddy(&self) -> Result<HttpCaddy, ConfigError> {
        let admin = LoopbackUrl::parse(&self.caddy_admin_url).map_err(|_| {
            ConfigError::Invalid(
                tr(
                    "deploy.caddy_admin_url must be an http URL on loopback",
                    "deploy.caddy_admin_url deve ser uma URL http em loopback",
                )
                .to_string(),
            )
        })?;
        HttpCaddy::new(
            admin,
            &self.caddy_server,
            Duration::from_secs(self.caddy_timeout_secs),
        )
        .map_err(|_| {
            ConfigError::Invalid(
                tr(
                    "invalid deploy.caddy_server",
                    "deploy.caddy_server inválido",
                )
                .to_string(),
            )
        })
    }

    /// The `health_url` of each app that declares one. An invalid URL was already refused by validation.
    pub fn health_urls(&self) -> HashMap<String, LoopbackUrl> {
        self.apps
            .iter()
            .filter_map(|(name, file)| {
                let url = file.health_url.as_deref()?;
                Some((name.clone(), LoopbackUrl::parse(url).ok()?))
            })
            .collect()
    }

    /// The check of the pending SQL. A `migration_lint` with nothing to read, or a `migration_sql`
    /// without `migrate`, is a mistake: the operator would believe that the check is on.
    fn migration_lint(
        &self,
        name: &str,
        file: &AppDeployFile,
    ) -> Result<Option<MigrationLint>, ConfigError> {
        let field = |what: &str, why: &str| {
            ConfigError::Invalid(format!("deploy.apps.{name}.{what}: {why}"))
        };
        let Some(sql) = &file.migration_sql else {
            if file.migration_lint.is_some() || !file.migration_lint_ignore.is_empty() {
                return Err(field(
                    "migration_lint",
                    tr("needs migration_sql", "exige migration_sql"),
                ));
            }
            return Ok(None);
        };
        if sql.first().is_none_or(String::is_empty) {
            return Err(field(
                "migration_sql",
                tr("cannot be empty", "não pode ser vazio"),
            ));
        }
        if file.migrate.is_none() {
            return Err(field("migration_sql", tr("needs migrate", "exige migrate")));
        }
        let block = match file.migration_lint.as_deref() {
            None | Some("warn") => false,
            Some("block") => true,
            Some(_) => {
                return Err(field(
                    "migration_lint",
                    tr("must be warn or block", "deve ser warn ou block"),
                ));
            }
        };
        for id in &file.migration_lint_ignore {
            let number = id.strip_prefix(['E', 'W']).unwrap_or_default();
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                return Err(field(
                    "migration_lint_ignore",
                    tr(
                        "takes hint ids such as E4 or W12",
                        "recebe ids de avisos, como E4 ou W12",
                    ),
                ));
            }
        }
        Ok(Some(MigrationLint {
            check: MigrationCheck {
                sql: sql.clone(),
                eugene: self.eugene_path.clone(),
                ignore: file.migration_lint_ignore.clone(),
            },
            block,
        }))
    }

    fn app_settings(
        &self,
        name: &str,
        file: &AppDeployFile,
        load_secrets: bool,
    ) -> Result<AppDeployConfig, ConfigError> {
        let invalid = |field: &str| {
            ConfigError::Invalid(tr!(
                "invalid deploy.apps.{name}.{field}",
                "deploy.apps.{name}.{field} inválido"
            ))
        };
        let health_url = file
            .health_url
            .as_deref()
            .map(LoopbackUrl::parse)
            .transpose()
            .map_err(|_| invalid("health_url"))?;
        if let Some(secs) = file.health_timeout_secs {
            require_range(
                &format!("deploy.apps.{name}.health_timeout_secs"),
                secs,
                &HEALTH_TIMEOUT_SECS_RANGE,
            )?;
        }
        if let Some(attempts) = file.health_attempts {
            require_range(
                &format!("deploy.apps.{name}.health_attempts"),
                attempts,
                &HEALTH_ATTEMPTS_RANGE,
            )?;
        }
        if let Some(secs) = file.migration_timeout_secs {
            require_range(
                &format!("deploy.apps.{name}.migration_timeout_secs"),
                secs,
                &MIGRATION_TIMEOUT_SECS_RANGE,
            )?;
        }
        if file
            .migrate
            .as_ref()
            .is_some_and(|argv| argv.first().is_none_or(String::is_empty))
        {
            return Err(invalid("migrate"));
        }
        if let Some(ms) = file.migration_lock_timeout_ms {
            require_range(
                &format!("deploy.apps.{name}.migration_lock_timeout_ms"),
                ms,
                &MIGRATION_LOCK_TIMEOUT_MS_RANGE,
            )?;
        }
        if let Some(secs) = file.drain_secs {
            require_range(
                &format!("deploy.apps.{name}.drain_secs"),
                secs,
                &DRAIN_SECS_RANGE,
            )?;
        }
        let strategy = file
            .strategy
            .as_deref()
            .map(|text| {
                hephaestus_api::DeployStrategy::parse(text).ok_or_else(|| invalid("strategy"))
            })
            .transpose()?;
        let overrides_health = file.health_timeout_secs.is_some() || file.health_attempts.is_some();
        let health = overrides_health.then(|| HealthPolicy {
            timeout: Duration::from_secs(
                file.health_timeout_secs.unwrap_or(self.health_timeout_secs),
            ),
            attempts: file.health_attempts.unwrap_or(self.health_attempts),
            interval: Duration::from_secs(self.health_interval_secs),
        });
        let lb_policy = file
            .lb_policy
            .as_deref()
            .map(hephaestus_core::caddy::LbPolicy::parse)
            .transpose()
            .map_err(|_| invalid("lb_policy"))?
            .unwrap_or_default();
        Ok(AppDeployConfig {
            lb_policy,
            strategy,
            drain: file.drain_secs.map(Duration::from_secs),
            health_url,
            health,
            migrate: file.migrate.clone(),
            migration_timeout: file.migration_timeout_secs.map(Duration::from_secs),
            migration_lock_timeout: file.migration_lock_timeout_ms.map(Duration::from_millis),
            migration_lint: self.migration_lint(name, file)?,
            github: file
                .github
                .as_ref()
                .map(|github| {
                    if load_secrets {
                        github.load(name)
                    } else {
                        github.source(name)
                    }
                })
                .transpose()?,
        })
    }
}

impl Config {
    /// With a GitHub source configured, the request must have time for a whole download.
    pub fn github_request_floor(&self) -> Duration {
        if self.deploy.apps.values().any(|app| app.github.is_some()) {
            Duration::from_secs(self.deploy.github_download_timeout_secs + 60)
        } else {
            Duration::ZERO
        }
    }

    /// Builds the real deploy runtime: HTTP probe, migration by process and Caddy through the admin API.
    pub fn deploy_runtime(&self) -> Result<Arc<DeployRuntime>, ConfigError> {
        let deploy = &self.deploy;
        let host_arch = host_arch().ok_or_else(|| {
            ConfigError::Invalid(
                tr(
                    "the daemon only runs on x86_64 or aarch64",
                    "o daemon só roda em x86_64 ou aarch64",
                )
                .to_string(),
            )
        })?;
        let mut settings = DeploySettings::new(host_arch);
        settings.max_release_bytes = deploy.max_release_bytes;
        settings.retain_releases = deploy.retain_releases;
        settings.health = HealthPolicy {
            timeout: Duration::from_secs(deploy.health_timeout_secs),
            attempts: deploy.health_attempts,
            interval: Duration::from_secs(deploy.health_interval_secs),
        };
        settings.migration_timeout = Duration::from_secs(deploy.migration_timeout_secs);
        settings.migration_lock_timeout = Duration::from_millis(deploy.migration_lock_timeout_ms);
        settings.drain = Duration::from_secs(deploy.drain_secs);
        settings.switch_watch = Duration::from_secs(deploy.switch_watch_secs);
        settings.queue = QueuePolicy {
            max_wait: Duration::from_secs(deploy.queue_wait_secs),
            max_waiting: deploy.queue_max,
        };
        for (name, file) in &deploy.apps {
            settings
                .apps
                .insert(name.clone(), deploy.app_settings(name, file, true)?);
        }
        Ok(Arc::new(DeployRuntime {
            settings,
            probe: Arc::new(HttpProbe),
            migrations: Arc::new(CommandMigration),
            caddy: Some(Arc::new(deploy.caddy()?)),
            locks: AppLocks::default(),
            releases: Arc::new(HttpsReleaseSource::new(Timeouts {
                api: Duration::from_secs(deploy.github_api_timeout_secs),
                download: Duration::from_secs(deploy.github_download_timeout_secs),
            })),
            connections: Arc::new(hephaestus_core::deploy::connections::ProcNetCounter),
            certificates: Arc::new(
                TlsProbe::new(deploy.caddy_tls_addr)
                    .map_err(|error| ConfigError::Invalid(error.to_string()))?,
            ),
        }))
    }
}

fn require_absolute(field: &str, path: &Path) -> Result<(), ConfigError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(ConfigError::Invalid(tr!(
            "{field} must be an absolute path",
            "{field} deve ser um caminho absoluto"
        )))
    }
}

fn require_range<T: PartialOrd + std::fmt::Display + Copy>(
    field: &str,
    value: T,
    range: &std::ops::RangeInclusive<T>,
) -> Result<(), ConfigError> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(ConfigError::Invalid(tr!(
            "{field} must be between {} and {}",
            "{field} deve estar entre {} e {}",
            range.start(),
            range.end()
        )))
    }
}

fn read_capped(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    let read = std::fs::File::open(path)?
        .take(CONFIG_READ_CAP + 1)
        .read_to_string(&mut text)?;
    if u64::try_from(read).unwrap_or(u64::MAX) > CONFIG_READ_CAP {
        return Err(std::io::Error::other(tr(
            "file too large",
            "arquivo grande demais",
        )));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn the_language_is_optional_and_only_takes_known_values() {
        assert_eq!(Config::parse("").unwrap().language, None);
        let config = Config::parse("language = \"pt-BR\"").unwrap();
        assert_eq!(config.language, Some(Lang::PtBr));
        assert!(Config::parse("language = \"fr\"").is_err());
    }

    #[test]
    fn health_section_has_defaults_and_ranges() {
        let config = Config::default();
        assert!(config.health.enabled);
        assert_eq!(config.health.interval_secs, 30);
        assert_eq!(config.health.retention_days, 30);
        assert!(Config::parse("[health]\ninterval_secs = 4").is_err());
        assert!(Config::parse("[health]\ntimeout_secs = 0").is_err());
        assert!(Config::parse("[health]\nconcurrency = 5").is_err());
        assert!(Config::parse("[health]\ntimeout_secs = 30\ninterval_secs = 30").is_err());
        assert!(Config::parse("[health]\nretention_days = 366").is_err());
        assert_eq!(Config::default().events.retention_days, 30);
        assert!(Config::parse("[events]\nretention_days = 0").is_err());
        assert!(Config::parse("[events]\nretention_days = 366").is_err());
        assert!(Config::parse("[events]\nretention_days = 7").is_ok());
        assert_eq!(Config::default().env_history.retention_versions, 50);
        assert!(Config::parse("[env_history]\nretention_versions = 0").is_err());
        assert!(Config::parse("[env_history]\nretention_versions = 501").is_err());
        assert!(Config::parse("[env_history]\nkey_file = \"relativo.key\"").is_err());
        assert!(
            Config::parse("[env_history]\nkey_file = \"/srv/h.key\"\nretention_versions = 10")
                .is_ok()
        );
        assert!(Config::parse("[health]\ninterval_secs = 60\nretention_days = 7").is_ok());
        assert!(Config::parse("[health]\nfoo = 1").is_err());
    }

    #[test]
    fn logs_read_timeout_has_a_range() {
        assert_eq!(Config::default().logs.read_timeout_secs, 30);
        assert!(Config::parse("[logs]\nread_timeout_secs = 0").is_err());
        assert!(Config::parse("[logs]\nread_timeout_secs = 121").is_err());
        assert!(Config::parse("[logs]\nread_timeout_secs = 120").is_ok());
    }

    #[test]
    fn empty_file_gives_defaults() {
        let config = Config::parse("").unwrap();
        assert_eq!(config.http_port, 8787);
        assert_eq!(config.socket_allowed_uids, vec![0]);
        assert!(config.tokens.is_empty());
    }

    #[test]
    fn unknown_field_is_rejected() {
        let error = Config::parse("http_prot = 9000").unwrap_err();
        assert!(matches!(error, ConfigError::Parse(_)), "{error}");
    }

    #[test]
    fn relative_path_is_rejected_naming_the_field() {
        let error = Config::parse("apps_root = \"apps\"").unwrap_err();
        assert!(error.to_string().contains("apps_root"), "{error}");
    }

    #[test]
    fn apps_root_with_unit_special_character_is_rejected() {
        for root in ["/srv/my apps", "/srv/a%b", "/srv/a$b", "/srv/a\\\\b"] {
            let text = format!("apps_root = \"{root}\"");
            assert!(Config::parse(&text).is_err(), "{root}");
        }
    }

    #[test]
    fn privileged_port_is_rejected() {
        assert!(Config::parse("http_port = 80").is_err());
        assert!(Config::parse("http_port = 1024").is_ok());
    }

    #[test]
    fn limits_have_bounds_on_both_ends() {
        assert!(Config::parse("request_timeout_secs = 0").is_err());
        assert!(Config::parse("request_timeout_secs = 121").is_err());
        assert!(Config::parse("deploy_request_timeout_secs = 0").is_err());
        assert!(Config::parse("deploy_request_timeout_secs = 3601").is_err());
        assert!(Config::parse("max_body_bytes = 1023").is_err());
        assert!(Config::parse("max_body_bytes = 1048577").is_err());
        assert!(Config::parse("socket_allowed_uids = []").is_err());
    }

    #[test]
    fn token_is_validated() {
        let ok =
            format!("[[tokens]]\nname = \"painel\"\nkind = \"panel\"\nsha256 = \"{DIGEST}\"\n");
        assert_eq!(Config::parse(&ok).unwrap().tokens.len(), 1);

        let short = "[[tokens]]\nname = \"painel\"\nkind = \"panel\"\nsha256 = \"abc\"\n";
        assert!(
            Config::parse(short)
                .unwrap_err()
                .to_string()
                .contains("sha256")
        );

        let bad_name =
            format!("[[tokens]]\nname = \"a b\"\nkind = \"mcp\"\nsha256 = \"{DIGEST}\"\n");
        assert!(Config::parse(&bad_name).is_err());

        let unknown_kind =
            format!("[[tokens]]\nname = \"x\"\nkind = \"cli\"\nsha256 = \"{DIGEST}\"\n");
        assert!(Config::parse(&unknown_kind).is_err());
    }

    #[test]
    fn peer_settings_and_peers_are_validated() {
        let peer = "[[peers]]\nname = \"b\"\nurl = \"https://b.exemplo.dev\"\ntoken_file = \"/etc/hephaestus/b.token\"\n";
        assert_eq!(Config::parse(peer).unwrap().peers.len(), 1);
        assert!(Config::parse(&format!("{peer}{peer}")).is_err());
        assert!(Config::parse(&peer.replace("https", "http")).is_err());
        assert!(Config::parse(&format!("{peer}timeout_secs = 0\n")).is_err());
        assert!(Config::parse("peer_rate_per_minute = 0").is_err());
        assert!(Config::parse("peer_max_body_bytes = 10").is_err());
        let role_on_mcp = format!(
            "[[tokens]]\nname = \"m\"\nkind = \"mcp\"\nrole = \"operador\"\nsha256 = \"{DIGEST}\"\n"
        );
        assert!(Config::parse(&role_on_mcp).is_err());
        for (written, role) in [
            ("reader", PeerRoleConfig::Reader),
            ("leitor", PeerRoleConfig::Reader),
            ("operator", PeerRoleConfig::Operator),
            ("operador", PeerRoleConfig::Operator),
        ] {
            let text = format!(
                "[[tokens]]\nname = \"p\"\nkind = \"peer\"\nrole = \"{written}\"\nsha256 = \"{DIGEST}\"\n"
            );
            let parsed = Config::parse(&text).unwrap();
            assert_eq!(parsed.tokens[0].role, Some(role), "{written}");
        }
    }

    #[test]
    fn duplicate_token_is_rejected() {
        let entry = format!("[[tokens]]\nname = \"x\"\nkind = \"mcp\"\nsha256 = \"{DIGEST}\"\n");
        assert!(Config::parse(&format!("{entry}{entry}")).is_err());
    }

    #[test]
    fn deploy_section_has_bounds_on_both_ends() {
        assert!(Config::parse("[deploy]\nmax_release_bytes = 1023").is_err());
        assert!(Config::parse("[deploy]\nmax_release_bytes = 1024").is_ok());
        assert!(Config::parse("[deploy]\nretain_releases = 1").is_err());
        assert!(Config::parse("[deploy]\nretain_releases = 101").is_err());
        assert!(Config::parse("[deploy]\nhealth_attempts = 0").is_err());
        assert!(Config::parse("[deploy]\nhealth_timeout_secs = 61").is_err());
        assert!(Config::parse("[deploy]\nmigration_timeout_secs = 3601").is_err());
        assert!(Config::parse("[deploy]\nunknown_key = 1").is_err());
    }

    #[test]
    fn the_deploy_timeout_never_falls_below_the_default_one() {
        let config =
            Config::parse("request_timeout_secs = 100\ndeploy_request_timeout_secs = 30").unwrap();
        assert_eq!(config.deploy_request_timeout(), Duration::from_secs(100));
        assert_eq!(
            Config::parse("").unwrap().deploy_request_timeout(),
            Duration::from_secs(120)
        );
    }

    #[test]
    fn the_deploy_queue_is_bounded_and_can_be_turned_off() {
        let off = Config::parse("[deploy]\nqueue_wait_secs = 0\nqueue_max = 0").unwrap();
        let runtime = off.deploy_runtime().unwrap();
        let settings = &runtime.settings;
        assert_eq!(settings.queue.max_wait, Duration::ZERO);
        assert!(Config::parse("[deploy]\nqueue_wait_secs = 601").is_err());
        assert!(Config::parse("[deploy]\nqueue_max = 17").is_err());
    }

    #[test]
    fn deploy_defaults_build_a_runtime() {
        let config = Config::parse("").unwrap();
        assert!(config.deploy_runtime().is_ok());
    }

    #[test]
    fn deploy_app_needs_a_valid_name() {
        let ok = "[deploy.apps.loja]\nhealth_url = \"http://127.0.0.1:8080/saude\"";
        assert!(Config::parse(ok).is_ok());
        assert!(Config::parse("[deploy.apps.\"Loja Ruim\"]\nmigrate = [\"m\"]").is_err());
    }

    #[test]
    fn deploy_health_url_must_be_loopback() {
        let remote = "[deploy.apps.loja]\nhealth_url = \"http://example.com/saude\"";
        assert!(Config::parse(remote).is_err());
        let https = "[deploy.apps.loja]\nhealth_url = \"https://127.0.0.1/saude\"";
        assert!(Config::parse(https).is_err());
    }

    #[test]
    fn deploy_strategy_and_drain_are_validated() {
        let ok =
            "[deploy]\ndrain_secs = 20\n[deploy.apps.loja]\nstrategy = \"restart\"\ndrain_secs = 0";
        assert!(Config::parse(ok).is_ok());
        assert!(Config::parse("[deploy.apps.loja]\nstrategy = \"canario\"").is_err());
        assert!(Config::parse("[deploy]\ndrain_secs = 301").is_err());
        assert!(Config::parse("[deploy.apps.loja]\ndrain_secs = 301").is_err());
        assert!(Config::parse("[deploy]\nswitch_watch_secs = 121").is_err());
    }

    #[test]
    fn deploy_migrate_cannot_be_empty() {
        assert!(Config::parse("[deploy.apps.loja]\nmigrate = []").is_err());
        assert!(Config::parse("[deploy.apps.loja]\nmigrate = [\"\"]").is_err());
        assert!(Config::parse("[deploy.apps.loja]\nmigrate = [\"./migrar\", \"up\"]").is_ok());
    }

    #[test]
    fn the_migration_check_is_read_per_app() {
        let config = Config::parse(
            "[deploy]\nmigration_lock_timeout_ms = 2000\neugene_path = \"/opt/eugene\"\n\
             [deploy.apps.loja]\nmigrate = [\"m\"]\nmigration_sql = [\"m\", \"--print\"]\n\
             migration_lint = \"block\"\nmigration_lint_ignore = [\"E4\"]\n\
             [deploy.apps.blog]\nmigrate = [\"m\"]\nmigration_sql = [\"m\"]\n\
             migration_lock_timeout_ms = 0",
        )
        .unwrap();
        let settings = config.deploy_runtime().unwrap().settings.clone();
        let app = |name: &str| settings.app(&AppName::parse(name).unwrap());
        let loja = app("loja");
        let lint = loja.migration_lint.clone().unwrap();
        assert!(lint.block);
        assert_eq!(lint.check.eugene, PathBuf::from("/opt/eugene"));
        assert_eq!(lint.check.ignore, ["E4"]);
        assert_eq!(
            settings.migration_lock_timeout_for(&loja),
            Some(Duration::from_secs(2))
        );
        let blog = app("blog");
        assert!(!blog.migration_lint.clone().unwrap().block);
        assert_eq!(settings.migration_lock_timeout_for(&blog), None);
        assert_eq!(app("outra").migration_lint, None);
    }

    #[test]
    fn a_migration_check_that_would_never_run_is_refused() {
        for text in [
            "migrate = [\"m\"]\nmigration_lint = \"block\"",
            "migrate = [\"m\"]\nmigration_lint_ignore = [\"E4\"]",
            "migration_sql = [\"m\"]",
            "migrate = [\"m\"]\nmigration_sql = []",
            "migrate = [\"m\"]\nmigration_sql = [\"m\"]\nmigration_lint = \"off\"",
            "migrate = [\"m\"]\nmigration_sql = [\"m\"]\nmigration_lint_ignore = [\"--help\"]",
            "migrate = [\"m\"]\nmigration_lock_timeout_ms = 600001",
        ] {
            assert!(
                Config::parse(&format!("[deploy.apps.loja]\n{text}")).is_err(),
                "{text}"
            );
        }
        assert!(Config::parse("[deploy]\neugene_path = \"eugene\"").is_err());
    }

    #[test]
    fn the_tls_address_of_the_proxy_stays_on_loopback() {
        for ok in ["127.0.0.1:8443", "[::1]:443"] {
            assert!(Config::parse(&format!("[deploy]\ncaddy_tls_addr = \"{ok}\"")).is_ok());
        }
        for bad in [
            "10.0.0.1:443",
            "example.com:443",
            "127.0.0.1",
            "127.0.0.1:0",
        ] {
            assert!(Config::parse(&format!("[deploy]\ncaddy_tls_addr = \"{bad}\"")).is_err());
        }
    }

    #[test]
    fn deploy_app_overrides_are_validated() {
        assert!(Config::parse("[deploy.apps.loja]\nhealth_attempts = 0").is_err());
        assert!(Config::parse("[deploy.apps.loja]\nmigration_timeout_secs = 0").is_err());
        assert!(Config::parse("[deploy.apps.loja]\nhealth_attempts = 3").is_ok());
    }

    #[test]
    fn deploy_caddy_admin_must_be_loopback() {
        assert!(Config::parse("[deploy]\ncaddy_admin_url = \"http://10.0.0.5:2019\"").is_err());
        assert!(Config::parse("[deploy]\ncaddy_server = \"\"").is_err());
    }

    #[test]
    fn postgres_is_off_by_default_and_validated_only_when_enabled() {
        assert!(!Config::parse("").unwrap().postgres.enabled);
        assert!(Config::parse("[postgres]\nbackup_hour_utc = 99\n").is_ok());
        let error =
            Config::parse("[postgres]\nenabled = true\nbackup_hour_utc = 99\n").unwrap_err();
        assert!(error.to_string().contains("[postgres]"), "{error}");
    }

    #[test]
    fn postgres_unknown_field_is_rejected() {
        assert!(Config::parse("[postgres]\nenabeld = true\n").is_err());
    }

    #[test]
    fn missing_file_message_names_the_path() {
        let error = Config::load(Path::new("/nonexistent/hephaestus.toml")).unwrap_err();
        assert!(error.to_string().contains("/nonexistent/hephaestus.toml"));
    }
}
