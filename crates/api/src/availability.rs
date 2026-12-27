//! Continuous availability of an app: the result of the periodic checks (HTTP on the `health_url` or TCP on
//! the port), the hourly history and the incidents.
//! `GET /v1/apps/{name}/availability?range=24h|7d|30d` and `GET /v1/availability/summary`, permission
//! `app.read`.

use serde::{Deserialize, Serialize};

/// State of the app according to the monitor's last decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AvailabilityState {
    /// The check got an answer.
    Healthy,
    /// Failed as many times in a row as the monitor requires, or the unit should be running and is stopped.
    Unhealthy,
    /// The desired state is stopped: there is nothing to check and it does not count as downtime.
    Stopped,
    /// No check recorded yet.
    #[serde(other)]
    Unknown,
}

impl AvailabilityState {
    /// Text form used on the wire and in the database.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Unhealthy => "unhealthy",
            Self::Stopped => "stopped",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "healthy" => Some(Self::Healthy),
            "unhealthy" => Some(Self::Unhealthy),
            "stopped" => Some(Self::Stopped),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// How the monitor checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProbeKind {
    /// GET on the app's `health_url`; 2xx is healthy, redirects are not followed.
    Http,
    /// TCP connection to the app's port.
    Tcp,
    /// Did not get to check: the unit was not active.
    Unit,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

impl ProbeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Tcp => "tcp",
            Self::Unit => "unit",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "http" => Some(Self::Http),
            "tcp" => Some(Self::Tcp),
            "unit" => Some(Self::Unit),
            _ => None,
        }
    }
}

/// Result of a single check. A failure only becomes the `unhealthy` state after as many failures in a row as
/// the monitor requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CheckResult {
    Ok,
    Failed,
    /// The app was meant to be stopped: no check, not counted in the availability.
    Stopped,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

impl CheckResult {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "ok" => Some(Self::Ok),
            "failed" => Some(Self::Failed),
            "stopped" => Some(Self::Stopped),
            _ => None,
        }
    }
}

/// One check of the raw history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckView {
    pub at: String,
    pub result: CheckResult,
    pub probe: ProbeKind,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub http_status: Option<u16>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Chart window. The resolution is one hour (the hourly aggregates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum AvailabilityRange {
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
}

impl AvailabilityRange {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            "30d" => Some(Self::Month),
            _ => None,
        }
    }

    pub const fn hours(self) -> u64 {
        match self {
            Self::Day => 24,
            Self::Week => 7 * 24,
            Self::Month => 30 * 24,
        }
    }
}

/// Percentage of healthy checks in the 24 h, 7 d and 30 d windows. Absent when the window has no check (new
/// app, stopped the whole time, or monitor off).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct AvailabilityPercent {
    #[serde(default)]
    pub last_24h: Option<f64>,
    #[serde(default)]
    pub last_7d: Option<f64>,
    #[serde(default)]
    pub last_30d: Option<f64>,
}

/// One chart point: one hour.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilityPoint {
    /// Start of the hour, ISO 8601 in UTC.
    pub at: String,
    /// Checks made in the hour, not counting those of a stopped app.
    pub checks: u64,
    #[serde(default)]
    pub availability_percent: Option<f64>,
    #[serde(default)]
    pub latency_avg_ms: Option<f64>,
    #[serde(default)]
    pub latency_max_ms: Option<u64>,
}

/// A period of downtime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Incident {
    pub started_at: String,
    /// Absent while the incident is still open.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// Up to now, if still open.
    pub duration_secs: u64,
    /// Short reason of the failure that opened the incident, such as `status 503` or
    /// `no answer (ConnectionRefused)`.
    #[serde(default)]
    pub detail: Option<String>,
}

/// A state change. It is the entry point of the event timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateTransition {
    pub at: String,
    /// Absent on the app's first check.
    #[serde(default)]
    pub from: Option<AvailabilityState>,
    pub to: AvailabilityState,
    #[serde(default)]
    pub detail: Option<String>,
}

/// `GET /v1/apps/{name}/availability`: current state, percentages, series and incidents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilityReport {
    pub app: String,
    pub state: AvailabilityState,
    /// Since when the app has been in this state.
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub last_check_at: Option<String>,
    #[serde(default)]
    pub probe: Option<ProbeKind>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    /// HTTP status code of the last HTTP check.
    #[serde(default)]
    pub http_status: Option<u16>,
    /// Short reason of the last failure, if the last check failed.
    #[serde(default)]
    pub detail: Option<String>,
    pub availability: AvailabilityPercent,
    pub range: AvailabilityRange,
    /// Width of each point, in seconds.
    pub step_secs: u64,
    /// From oldest to newest.
    pub points: Vec<AvailabilityPoint>,
    /// From newest to oldest, at most [`MAX_INCIDENTS`].
    pub incidents: Vec<Incident>,
    /// State changes of the last 30 days, from newest to oldest.
    pub transitions: Vec<StateTransition>,
    /// Last raw checks, from newest to oldest, at most [`MAX_RECENT_CHECKS`].
    pub recent_checks: Vec<CheckView>,
}

/// Limit of incidents and of transitions in one response.
pub const MAX_INCIDENTS: usize = 50;
/// Limit of raw checks in one response.
pub const MAX_RECENT_CHECKS: usize = 20;

/// One row of the fleet summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilitySummaryRow {
    pub app: String,
    pub state: AvailabilityState,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub last_check_at: Option<String>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub detail: Option<String>,
    pub availability: AvailabilityPercent,
}

/// `GET /v1/availability/summary`: one row per app that the caller can read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilitySummary {
    pub apps: Vec<AvailabilitySummaryRow>,
}
