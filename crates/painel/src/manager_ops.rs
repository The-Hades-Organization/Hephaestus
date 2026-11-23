//! Implementação real do [`AppOps`] sobre o `Manager`: env, logs, releases, rollback e domínio.
//! O acesso é decidido pelo `Manager` (leitura `app.read`, env `app.env`, logs `app.logs`,
//! rollback `app.deploy`, domínio `app.manage`), com o ator do chamador; o painel não decide nada.

use std::sync::Arc;

use hephaestus_api::{
    DomainRequest, EnvChange, LogPage, PullReleaseRequest, ReleaseView, RollbackRequest,
};
use hephaestus_core::CoreError;
use hephaestus_core::actor::Caller;
use hephaestus_core::logs::{LogQuery, parse_since};
use hephaestus_core::manager::Manager;

use crate::ops::{
    AppOps, ENV_MASK, EnvEdit, EnvRow, LogRow, OpsError, ReleaseRow, RemoteReleaseRow,
    RemoteReleases,
};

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
    fn env(&self, caller: &Caller, app: &str) -> Result<Vec<EnvRow>, OpsError> {
        let view = self.manager.get_env(caller, app)?;
        // O `Manager` já entrega os valores redigidos; a máscara do painel vale mesmo assim.
        Ok(view
            .vars
            .into_iter()
            .map(|var| EnvRow {
                name: var.name,
                value: ENV_MASK.to_string(),
            })
            .collect())
    }

    fn edit_env(
        &self,
        caller: &Caller,
        app: &str,
        edit: EnvEdit,
        restart: bool,
    ) -> Result<(), OpsError> {
        let mut change = EnvChange {
            restart,
            ..EnvChange::default()
        };
        match edit {
            EnvEdit::Set { name, value } => {
                change.set.insert(name, value);
            }
            EnvEdit::Unset { name } => change.unset.push(name),
        }
        self.manager.change_env(caller, app, &change)?;
        Ok(())
    }

    fn logs(
        &self,
        caller: &Caller,
        app: &str,
        lines: usize,
        since: Option<&str>,
    ) -> Result<Vec<LogRow>, OpsError> {
        let query = log_query(lines, since)?;
        let page = self.manager.read_logs(caller, app, &query)?;
        Ok(rows_after(page, since))
    }

    fn poll_logs(
        &self,
        caller: &Caller,
        app: &str,
        lines: usize,
        since: Option<&str>,
    ) -> Result<Vec<LogRow>, OpsError> {
        let query = log_query(lines, since)?;
        let page = self.manager.poll_logs(caller, app, &query)?;
        Ok(rows_after(page, since))
    }

    fn releases(&self, caller: &Caller, app: &str) -> Result<Vec<ReleaseRow>, OpsError> {
        let list = self
            .manager
            .list_releases(caller, app)
            .map_err(OpsError::Core)?;
        Ok(list.releases.into_iter().map(release_row).collect())
    }

    fn remote_releases(&self, caller: &Caller, app: &str) -> Result<RemoteReleases, OpsError> {
        let list = self
            .manager
            .list_remote_releases(caller, app)
            .map_err(unit_error)?;
        Ok(RemoteReleases {
            repo: list.repo,
            rows: list
                .releases
                .into_iter()
                .map(|release| RemoteReleaseRow {
                    tag: release.tag,
                    published_at: release.published_at.unwrap_or_default(),
                    prerelease: release.prerelease,
                    asset: release.asset,
                    installed: release.installed,
                })
                .collect(),
        })
    }

    fn pull_release(&self, caller: &Caller, app: &str, tag: &str) -> Result<(), OpsError> {
        let request = PullReleaseRequest {
            release: tag.to_string(),
        };
        self.manager
            .pull_release(caller, app, &request)
            .map(|_| ())
            .map_err(unit_error)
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

fn log_query(lines: usize, since: Option<&str>) -> Result<LogQuery, OpsError> {
    Ok(LogQuery {
        lines,
        since: since.map(parse_since).transpose()?,
        follow: false,
    })
}

/// O journal filtra por segundo: a linha do cursor volta junto. Fica só o que é mais novo.
fn rows_after(page: LogPage, since: Option<&str>) -> Vec<LogRow> {
    page.lines
        .into_iter()
        .filter(|line| since.is_none_or(|cursor| line.at.as_str() > cursor))
        .map(|line| LogRow {
            at: line.at,
            message: line.message,
        })
        .collect()
}
