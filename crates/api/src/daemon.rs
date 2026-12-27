//! The daemon itself: uptime, version, memory and CPU usage of the process and of the cgroup, and
//! the peaks. `GET /v1/daemon?range=1h|24h|7d`, permission `system.read`.

use serde::{Deserialize, Serialize};

use crate::MetricsRange;

/// Fraction of the cgroup's memory limit from which the peak becomes a warning.
pub const PEAK_WARNING_RATIO: f64 = 0.8;

/// One reading of the process at an instant. Missing field: the source was not readable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonSampleView {
    /// Instant of the reading, ISO 8601 in UTC.
    pub at: String,
    /// Resident memory of the process.
    #[serde(default)]
    pub rss_bytes: Option<u64>,
    /// CPU of the process in the interval, as a percentage of one core. Missing in the first sample
    /// after a daemon restart (the counter starts over).
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub open_fds: Option<u32>,
    /// Size of the SQLite file (pages × page size).
    #[serde(default)]
    pub db_bytes: Option<u64>,
    /// Records in the audit trail.
    #[serde(default)]
    pub audit_entries: Option<u64>,
    /// `memory.current` of the daemon's cgroup (includes file cache).
    #[serde(default)]
    pub cgroup_memory_bytes: Option<u64>,
    /// Highest `memory.peak` value seen in the bucket's window.
    #[serde(default)]
    pub cgroup_peak_bytes: Option<u64>,
    #[serde(default)]
    pub cgroup_swap_bytes: Option<u64>,
}

/// State of the daemon and the series of the requested range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub version: String,
    pub pid: u32,
    /// Start instant, ISO 8601 in UTC.
    pub started_at: String,
    pub uptime_secs: u64,
    /// `MemoryMax` of the cgroup; missing without a limit or without a readable cgroup.
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    /// Highest cgroup memory seen since the daemon started (`memory.peak` or, without it, the
    /// highest sampled `memory.current`).
    #[serde(default)]
    pub memory_peak_bytes: Option<u64>,
    /// `memory_peak_bytes` over `memory_limit_bytes`.
    #[serde(default)]
    pub peak_ratio: Option<f64>,
    /// The peak went over 80% of the limit.
    pub peak_warning: bool,
    /// The most recent reading; missing if the sampler has not written anything yet.
    #[serde(default)]
    pub current: Option<DaemonSampleView>,
    pub range: MetricsRange,
    /// Width of each point, in seconds.
    pub step_secs: u64,
    /// Oldest to newest.
    pub points: Vec<DaemonSampleView>,
}
