//! Contrato HTTP do Hephaestus, versão `/v1`.
//!
//! Regras de evolução (`docs/arquitetura.md`): campo novo é opcional (`#[serde(default)]`), enum só
//! ganha variantes, e remover ou mudar o sentido de algo exige `/v2`. Os tipos não dependem do
//! domínio: o daemon converte.

mod apps;
mod audit;
mod authz;
mod error;
pub mod mcp;

pub use apps::{
    AppList, AppView, ControlAction, CreateAppRequest, DesiredState, Health, ObservedState,
};
pub use audit::{AuditEntryView, AuditPage, VerifyReport};
pub use authz::{
    EffectView, GrantChange, GrantList, GrantSubject, GrantTarget, GrantView, RoleAssignmentView,
    WhoAmI,
};
pub use error::{ErrorBody, ErrorCode};

/// Prefixo de todas as rotas desta versão.
pub const API_PREFIX: &str = "/v1";
