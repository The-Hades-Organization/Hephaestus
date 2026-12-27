//! Event timeline: deploys, restarts, crashes, out-of-memory kills and health changes of each app.
//! `GET /v1/apps/{name}/events` and `GET /v1/events` (global feed), permission `app.read`.

use serde::{Deserialize, Serialize};

/// Cap of items per page, enforced by the server.
pub const MAX_EVENTS_PAGE: usize = 200;
/// Items per page when the request does not say.
pub const DEFAULT_EVENTS_PAGE: usize = 50;

/// What happened. The enum only grows: the text goes to the database and to the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventKind {
    /// New release active.
    Deploy,
    /// Release refused or reverted by itself.
    DeployFailed,
    /// Return to an earlier release, manual or automatic.
    Rollback,
    Start,
    Stop,
    Restart,
    /// The unit failed or systemd restarted it after a failure.
    Crash,
    /// The kernel killed a process of the app for lack of memory (`oom_kill` of the cgroup).
    OomKill,
    /// The availability check started to fail.
    HealthDown,
    /// The availability check answers again.
    HealthUp,
    /// Environment variables changed (only the names go in the detail).
    EnvChanged,
    /// Systemd restarted the app several times between two samples.
    RestartBurst,
    /// Blue/green deploy: the new release came up on the temporary port and passed health.
    DeployStaged,
    /// Blue/green deploy: the Caddy route moved to the new release.
    DeploySwitched,
    /// Blue/green deploy: the old release was drained and stopped; the port of the new one is now
    /// the app's port.
    DeployDrained,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

impl EventKind {
    /// All the kinds, in the order of the enum.
    pub const ALL: [Self; 15] = [
        Self::Deploy,
        Self::DeployFailed,
        Self::Rollback,
        Self::Start,
        Self::Stop,
        Self::Restart,
        Self::Crash,
        Self::OomKill,
        Self::HealthDown,
        Self::HealthUp,
        Self::EnvChanged,
        Self::RestartBurst,
        Self::DeployStaged,
        Self::DeploySwitched,
        Self::DeployDrained,
    ];

    /// Text form on the wire and in the database.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deploy => "deploy",
            Self::DeployFailed => "deploy_failed",
            Self::Rollback => "rollback",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Crash => "crash",
            Self::OomKill => "oom_kill",
            Self::HealthDown => "health_down",
            Self::HealthUp => "health_up",
            Self::EnvChanged => "env_changed",
            Self::RestartBurst => "restart_burst",
            Self::DeployStaged => "deploy_staged",
            Self::DeploySwitched => "deploy_switched",
            Self::DeployDrained => "deploy_drained",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// Events that deserve to show in the Fleet summary: what affects the availability of the app.
    pub const fn is_notable(self) -> bool {
        match self {
            Self::Deploy
            | Self::DeployFailed
            | Self::Rollback
            | Self::Crash
            | Self::OomKill
            | Self::HealthDown
            | Self::HealthUp
            | Self::RestartBurst => true,
            Self::Start
            | Self::Stop
            | Self::Restart
            | Self::EnvChanged
            | Self::DeployStaged
            | Self::DeploySwitched
            | Self::DeployDrained
            | Self::Unknown => false,
        }
    }
}

/// An event of the timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventView {
    pub id: i64,
    pub app: String,
    pub kind: EventKind,
    /// Time, ISO 8601 in UTC.
    pub at: String,
    /// Who did it (`cli:…`, `panel:…`, `mcp:…`); absent in observed events.
    #[serde(default)]
    pub actor: Option<String>,
    /// Short text, without secrets.
    #[serde(default)]
    pub detail: Option<String>,
    /// Id of the record in the audit trail, when the event comes from an action.
    #[serde(default)]
    pub audit_id: Option<i64>,
    /// Release involved (deploy, rollback).
    #[serde(default)]
    pub release: Option<String>,
}

/// Page of events, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPage {
    pub events: Vec<EventView>,
    /// Pass it in `before_id` for the next page; absent on the last one.
    #[serde(default)]
    pub next_before_id: Option<i64>,
}

/// Last relevant event of an app, for the Fleet summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSummaryRow {
    pub app: String,
    pub last: EventView,
}

/// `GET /v1/events/summary`: the last relevant event of each app visible to the caller.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EventSummary {
    pub apps: Vec<EventSummaryRow>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_round_trips_through_its_text() {
        for kind in EventKind::ALL {
            assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(EventKind::parse("desconhecido"), None);
    }

    #[test]
    fn wire_text_matches_the_serde_name() {
        for kind in EventKind::ALL {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
        }
    }
}
