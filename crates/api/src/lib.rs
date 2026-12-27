//! Hephaestus HTTP contract, version `/v1`.
//!
//! Evolution rules (`docs/architecture.md`): a new field is optional (`#[serde(default)]`), an enum
//! only gains variants, and removing something or changing its meaning requires `/v2`. The types do
//! not depend on the domain: the daemon converts.

mod apps;
mod audit;
mod authz;
mod availability;
mod daemon;
mod declarative;
mod deploy;
mod domains;
mod env;
mod error;
mod events;
mod lang;
mod logs;
pub mod mcp;
mod metrics;
mod postgres;

pub use apps::{
    AppList, AppView, ControlAction, CreateAppRequest, DesiredState, Health, InstanceView,
    LimitsRequest, ObservedState, RemoveAppReport, RemoveAppRequest, ScaleRequest,
};
pub use audit::{AuditEntryView, AuditPage, VerifyReport};
pub use authz::{
    EffectView, GrantChange, GrantList, GrantSubject, GrantTarget, GrantView, RoleAssignmentView,
    WhoAmI,
};
pub use availability::{
    AvailabilityPercent, AvailabilityPoint, AvailabilityRange, AvailabilityReport,
    AvailabilityState, AvailabilitySummary, AvailabilitySummaryRow, CheckResult, CheckView,
    Incident, MAX_INCIDENTS, MAX_RECENT_CHECKS, ProbeKind, StateTransition,
};
pub use daemon::{DaemonSampleView, DaemonStatus, PEAK_WARNING_RATIO};
pub use declarative::{
    ApplyReport, ApplyStep, ChangeAction, DECLARATIVE_FORMAT_VERSION, ExportView, FieldChange,
    PlanReport, StepStatus,
};
pub use deploy::{
    DeployOption, DeployOptionsRequest, DeployOptionsView, DeployOutcome, DeployReport,
    DeployStrategy, DeployStrategyRequest, DeployStrategyView, DomainRequest, DrainReport,
    GithubOptions, HEADER_ARCH, HEADER_SHA256, HEADER_VERSION, HeaderList, HeaderRequest,
    HeaderView, OptionValue, PullReleaseRequest, ReleaseList, ReleaseView, RemoteReleaseList,
    RemoteReleaseView, RollbackRequest, StrategySource, header_value_has_braces,
};
pub use domains::{CertificateState, CertificateView, DomainList, DomainView};
pub use env::{
    ENV_REDACTED, EnvChange, EnvDiffView, EnvHistoryView, EnvOrigin, EnvRollbackRequest,
    EnvRollbackView, EnvVarView, EnvVersionView, EnvView,
};
pub use error::{ErrorBody, ErrorCode};
pub use events::{
    DEFAULT_EVENTS_PAGE, EventKind, EventPage, EventSummary, EventSummaryRow, EventView,
    MAX_EVENTS_PAGE,
};
pub use lang::{Lang, lang, set_lang, tr};
pub use logs::{LogLine, LogPage};
pub use metrics::{HealthResult, MetricPoint, MetricsRange, MetricsSeries, MetricsSummary};
pub use postgres::{BackupKind, BackupList, BackupView, DatabaseView, RestoreRequest, RestoreView};

/// Prefix of all routes of this version.
pub const API_PREFIX: &str = "/v1";
