//! Declarative config per app (`hephaestus.toml`): the plan and the result of `apply`.
//!
//! The body of `POST /v1/declarative/plan` and `/apply` is the TOML itself (`text/plain`); only the
//! responses are JSON, and these types are their contract.

use serde::{Deserialize, Serialize};

/// Version of the file format that this server understands (`version = 1`).
pub const DECLARATIVE_FORMAT_VERSION: u32 = 1;

/// What the plan does with a field. The enum only gains variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ChangeAction {
    /// The field (or the app) does not exist yet.
    Create,
    /// The current value is a different one.
    Change,
    /// The field exists and the file no longer wants it (domain, alias, header).
    Remove,
    /// Already as the file describes.
    Unchanged,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

impl ChangeAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Change => "change",
            Self::Remove => "remove",
            Self::Unchanged => "unchanged",
            Self::Unknown => "unknown",
        }
    }

    /// `true` when `apply` would have something to do.
    pub const fn is_pending(self) -> bool {
        !matches!(self, Self::Unchanged)
    }
}

/// A line of the plan: a field of the file against the current state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChange {
    /// Path of the field, as in the file (`app.instances`, `domains.aliases`,
    /// `domains.headers.<host>.<name>`).
    pub field: String,
    pub action: ChangeAction,
    /// Current value; absent when the field does not exist. Never carries a secret.
    #[serde(default)]
    pub from: Option<String>,
    /// Requested value; absent when the field goes away.
    #[serde(default)]
    pub to: Option<String>,
    /// `false` when no API operation changes the field (it comes from the daemon's configuration
    /// file, or the app already exists and the field is only set at creation).
    pub applicable: bool,
    /// Why the field is not applicable, or a warning about it.
    #[serde(default)]
    pub note: Option<String>,
}

/// Result of `POST /v1/declarative/plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanReport {
    pub version: u32,
    pub app: String,
    /// `false` when the app does not exist yet: `apply` creates it.
    pub app_exists: bool,
    /// SHA-256 (hex) of the received text.
    pub file_sha256: String,
    pub changes: Vec<FieldChange>,
    /// How many fields `apply` would change (the pending ones that are applicable).
    pub pending: usize,
    /// How many fields differ but no API operation changes (see `FieldChange::applicable`).
    #[serde(default)]
    pub not_applicable: usize,
    /// How many of these changes take something down (they require confirmation in `apply`).
    pub removals: usize,
    /// Warnings that are not a change: a declared env variable that is missing, for example.
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl PlanReport {
    /// `true` when the file differs from the current state in some field, applicable or not.
    pub fn has_changes(&self) -> bool {
        self.changes.iter().any(|change| change.action.is_pending())
    }
}

/// How a step of `apply` ended. The enum only gains variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StepStatus {
    Applied,
    /// Not applicable through the API (see `FieldChange::note`) or stopped by an earlier step.
    Skipped,
    Failed,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyStep {
    pub field: String,
    pub status: StepStatus,
    /// Error (stable code and message) or the reason for the skip.
    #[serde(default)]
    pub detail: Option<String>,
}

/// Result of `POST /v1/declarative/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyReport {
    /// The plan that `apply` started from.
    pub plan: PlanReport,
    pub steps: Vec<ApplyStep>,
    /// `true` when no step failed or was left undone.
    pub complete: bool,
    /// The steps ran, but the audit record of `apply` was not written. The applied steps still hold
    /// (each one was already audited by its own operation).
    #[serde(default)]
    pub audit_failed: bool,
}

/// Result of `GET /v1/apps/{name}/export`: the file of the current state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportView {
    pub toml: String,
}
