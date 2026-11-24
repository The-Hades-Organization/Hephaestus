//! Config declarativa por app: `hephaestus.toml` descreve o estado desejado; [`diff`] compara com o
//! estado atual (função pura) e [`export`] gera o arquivo do estado atual. A aplicação do diff
//! está em `manager::declarative`, que reusa as operações do core.

mod diff;
mod export;
mod spec;

use std::collections::{BTreeMap, BTreeSet};

use hephaestus_api::DeployStrategy;

pub use self::diff::{Change, Target, diff, env_warnings, plan_report};
pub use self::export::export;
pub use self::spec::{GithubSpec, MAX_SPEC_BYTES, Spec, SpecError};
use crate::app::{AppName, Domain};

/// O estado atual de um app, na forma que o arquivo descreve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppState {
    pub name: AppName,
    pub port: u16,
    pub memory_max_mb: u32,
    pub cpu_quota_percent: u32,
    pub workdir_data: bool,
    pub instances: u8,
    /// A estratégia que o próximo deploy usa, e se alguém a escolheu (banco) ou é padrão/arquivo.
    pub strategy: DeployStrategy,
    pub strategy_chosen: bool,
    pub drain_secs: u64,
    pub health_url: Option<String>,
    pub github: Option<GithubSpec>,
    pub database: bool,
    /// Só os nomes das variáveis de env; `None` quando o ator não tem `app.env` para vê-las.
    pub env_names: Option<BTreeSet<String>>,
    pub domain: Option<Domain>,
    pub aliases: BTreeSet<Domain>,
    pub headers: BTreeMap<Domain, BTreeMap<String, Option<String>>>,
}

#[cfg(test)]
mod tests;
