//! Declarative config per app: `hephaestus.toml` describes the desired state; [`diff`] compares it
//! with the current state (pure function) and [`export`] generates the file of the current state.
//! Applying the diff is in `manager::declarative`, which reuses the core's operations.

mod diff;
mod export;
mod spec;

use std::collections::{BTreeMap, BTreeSet};

use hephaestus_api::DeployStrategy;

pub use self::diff::{Change, Target, diff, env_warnings, plan_report};
pub use self::export::export;
pub use self::spec::{GithubSpec, MAX_SPEC_BYTES, Spec, SpecError};
use crate::app::{AppName, Domain};

/// The current state of an app, in the shape the file describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppState {
    pub name: AppName,
    pub port: u16,
    pub memory_max_mb: u32,
    pub cpu_quota_percent: u32,
    pub workdir_data: bool,
    pub instances: u8,
    /// The strategy the next deploy uses, and whether someone chose it (database) or it is the default/file.
    pub strategy: DeployStrategy,
    pub strategy_chosen: bool,
    pub drain_secs: u64,
    pub health_url: Option<String>,
    pub github: Option<GithubSpec>,
    pub database: bool,
    /// Only the names of the env variables; `None` when the actor has no `app.env` to see them.
    pub env_names: Option<BTreeSet<String>>,
    pub domain: Option<Domain>,
    pub aliases: BTreeSet<Domain>,
    pub headers: BTreeMap<Domain, BTreeMap<String, Option<String>>>,
}

#[cfg(test)]
mod tests;
