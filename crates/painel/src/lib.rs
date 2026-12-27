//! Painel web do Hephaestus: HTML no servidor (askama + htmx), embutido no binário.

pub mod app_screens;
pub mod auth;
pub mod availability_screens;
pub mod backend;
pub mod chart;
pub mod declarative_screens;
pub mod demo;
pub mod domain_screens;
mod env_history_screens;
pub mod error;
pub mod event_screens;
pub mod global_screens;
pub mod host;
pub mod hosts_screens;
pub mod manager_ops;
pub mod ops;
pub mod ops_screens;
pub mod router;
pub mod screens;
pub mod session;
pub mod state;

pub use hephaestus_api::tr;
pub use manager_ops::ManagerOps;
pub use ops::{AppOps, EnvEdit, EnvRow, LogRow, OpsError, ReleaseRow, Unavailable};
pub use router::router;
pub use state::{PanelConfig, PanelState, PanelUser};

/// A formatted number with the decimal mark of the language.
fn decimal(number: String) -> String {
    match hephaestus_api::lang() {
        hephaestus_api::Lang::En => number,
        hephaestus_api::Lang::PtBr => number.replace('.', ","),
    }
}
