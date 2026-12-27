//! Historical metrics of an app: CPU and memory of the cgroup and the health result, one sample per
//! minute and 7 days of retention. `GET /v1/apps/{name}/metrics?range=1h|24h|7d`, permission `app.read`.

use serde::{Deserialize, Serialize};

/// Requested range. The server decides the resolution (`step_secs` in the answer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum MetricsRange {
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
}

impl MetricsRange {
    /// Text form on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::Day => "24h",
            Self::Week => "7d",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "1h" => Some(Self::Hour),
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            _ => None,
        }
    }

    pub const fn duration_secs(self) -> u64 {
        match self {
            Self::Hour => 3_600,
            Self::Day => 86_400,
            Self::Week => 604_800,
        }
    }
}

/// Health result in a sample: the app's port accepted a connection, or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum HealthResult {
    Healthy,
    Unhealthy,
    /// The unit was not active: there was nothing to check.
    NotRunning,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricPoint {
    /// Instant of the sample (or of the start of the bucket), ISO 8601 in UTC.
    pub at: String,
    /// CPU usage of the cgroup in the interval, as a percentage of one core. Missing in the first
    /// sample after a pause or a restart of the counter.
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    pub health: HealthResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsSeries {
    pub app: String,
    pub range: MetricsRange,
    /// Width of each point, in seconds.
    pub step_secs: u64,
    /// Oldest to newest.
    pub points: Vec<MetricPoint>,
}

/// `GET /v1/metrics/summary`: 24 h in 30 points for each app the caller reads, in a single call
/// (the panel's Fleet uses it for the sparklines, without one query per app).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsSummary {
    /// Width of each point, in seconds (2880 = 48 min).
    pub step_secs: u64,
    pub apps: Vec<MetricsSeries>,
}
