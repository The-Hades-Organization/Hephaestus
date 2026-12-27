use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DesiredState {
    Running,
    Stopped,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

/// State read from systemd. `Unknown` when the unit does not exist or systemd did not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ObservedState {
    Running,
    Stopped,
    Failed,
    Transitioning,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ControlAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub status: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppView {
    pub name: String,
    pub port: u16,
    pub linux_user: String,
    pub memory_max_mb: u32,
    pub cpu_quota_percent: u32,
    #[serde(default)]
    pub domain: Option<String>,
    /// Other hosts that lead to the app (besides `domain`).
    #[serde(default)]
    pub aliases: Vec<String>,
    pub desired_state: DesiredState,
    pub observed_state: ObservedState,
    /// Version that the `current` symlink points to, if any.
    #[serde(default)]
    pub current_release: Option<String>,
    /// Creation time, ISO 8601 in UTC.
    pub created_at: String,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    /// Accumulated CPU time of the cgroup, in microseconds.
    #[serde(default)]
    pub cpu_usage_usec: Option<u64>,
    /// Restarts of the unit (`NRestarts`). Absent: systemd did not report it.
    #[serde(default)]
    pub restarts: Option<u32>,
    /// Exit code of the main process (`ExecMainStatus`).
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Since when the unit is active, ISO 8601 in UTC.
    #[serde(default)]
    pub active_since: Option<String>,
    /// One entry per instance, in index order. Empty: a server older than instances (a new client
    /// treats it as a single instance, the one on `port`).
    #[serde(default)]
    pub instances: Vec<InstanceView>,
}

/// State of an instance of the app. The `port` of instance 0 is the same as `AppView::port`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceView {
    pub index: u8,
    pub port: u16,
    pub observed_state: ObservedState,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    #[serde(default)]
    pub cpu_usage_usec: Option<u64>,
    #[serde(default)]
    pub restarts: Option<u32>,
}

/// Body of `POST /v1/apps/{name}/scale`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleRequest {
    /// How many instances the app should have (from 1 to the daemon's cap).
    pub instances: u8,
    /// Required (equal to the app name) to scale down: it takes instances down.
    #[serde(default)]
    pub confirm: Option<String>,
}

/// Body of `PUT /v1/apps/{name}/limits`. An absent field keeps the current value; at least one is
/// needed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsRequest {
    #[serde(default)]
    pub memory_max_mb: Option<u32>,
    #[serde(default)]
    pub cpu_quota_percent: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppList {
    pub apps: Vec<AppView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAppRequest {
    pub name: String,
    pub port: u16,
    /// Default: `hph-<name>`.
    #[serde(default)]
    pub linux_user: Option<String>,
    pub memory_max_mb: u32,
    pub cpu_quota_percent: u32,
    #[serde(default)]
    pub domain: Option<String>,
    /// The process runs with `data/` as its working directory (the default is `current/`), for apps
    /// that write to relative paths (`./files`, `./logs`). `data/files` and `data/logs` are
    /// created.
    #[serde(default)]
    pub workdir_data: bool,
}

/// Body of `DELETE /v1/apps/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveAppRequest {
    /// Must be the app name: the removal deletes releases, env and the unit.
    pub confirm: String,
    /// Also removes the app's database and role, after a final backup. Default: the database stays.
    #[serde(default)]
    pub drop_database: bool,
}

/// Result of `DELETE /v1/apps/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveAppReport {
    pub name: String,
    /// `true` if the database and the role were removed in this call.
    pub database_dropped: bool,
    /// Final backup made before removing the database, when it was removed.
    #[serde(default)]
    pub final_backup: Option<String>,
}
