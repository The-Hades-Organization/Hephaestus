//! Implementação real do [`AppOps`] sobre o `Manager`: releases, rollback e domínio, que a unidade
//! de deploy já entrega. Env e logs ficam no padrão "indisponível nesta versão" até a unidade `cli`.
//! O acesso é decidido pelo `Manager` (leitura `app.read`, rollback `app.deploy`, domínio
//! `app.manage`), com o ator do chamador; o painel não decide nada.

use std::sync::Arc;

use hephaestus_api::{DomainRequest, ReleaseView, RollbackRequest};
use hephaestus_core::CoreError;
use hephaestus_core::actor::Caller;
use hephaestus_core::manager::Manager;

use crate::ops::{AppOps, OpsError, ReleaseRow};

pub struct ManagerOps {
    manager: Arc<Manager>,
}

impl ManagerOps {
    pub fn new(manager: Arc<Manager>) -> Self {
        Self { manager }
    }
}

/// Deploy ou Caddy sem configuração é "a unidade não está nesta versão" para a tela; o resto do
/// erro segue como está.
fn unit_error(error: CoreError) -> OpsError {
    match error {
        CoreError::Unavailable(_) => OpsError::NotInstalled,
        other => OpsError::Core(other),
    }
}

fn release_row(view: ReleaseView) -> ReleaseRow {
    ReleaseRow {
        version: view.version,
        created_at: view.created_at,
        published_by: view.published_by,
        current: view.current,
    }
}

impl AppOps for ManagerOps {
    fn releases(&self, caller: &Caller, app: &str) -> Result<Vec<ReleaseRow>, OpsError> {
        let list = self
            .manager
            .list_releases(caller, app)
            .map_err(OpsError::Core)?;
        Ok(list.releases.into_iter().map(release_row).collect())
    }

    fn rollback(&self, caller: &Caller, app: &str, release: Option<&str>) -> Result<(), OpsError> {
        let request = RollbackRequest {
            release: release.map(str::to_string),
        };
        self.manager
            .rollback_release(caller, app, &request)
            .map(|_| ())
            .map_err(unit_error)
    }

    fn set_domain(&self, caller: &Caller, app: &str, domain: Option<&str>) -> Result<(), OpsError> {
        let outcome = match domain {
            Some(domain) => self.manager.set_domain(
                caller,
                app,
                &DomainRequest {
                    domain: domain.to_string(),
                },
            ),
            None => self.manager.clear_domain(caller, app),
        };
        outcome.map(|_| ()).map_err(unit_error)
    }
}
