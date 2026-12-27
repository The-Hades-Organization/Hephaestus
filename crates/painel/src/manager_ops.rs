//! Real implementation of [`AppOps`] over the `Manager`: env, logs, releases, rollback and domain.
//! Access is decided by the `Manager` (read `app.read`, env `app.env`, logs `app.logs`, rollback
//! `app.deploy`, domain `app.manage`), with the caller's actor; the panel decides nothing.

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
use crate::screens::parse_time;

pub struct ManagerOps {
    manager: Arc<Manager>,
}

impl ManagerOps {
    pub fn new(manager: Arc<Manager>) -> Self {
        Self { manager }
    }
}

/// Deploy or Caddy without configuration means "the module is not in this version" for the screen;
/// any other error goes on as it is.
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
        // The `Manager` already hands over redacted values; the panel's mask applies anyway.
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

/// The journal filters by second: the cursor's line comes back too. Keep only what is newer.
fn rows_after(page: LogPage, since: Option<&str>) -> Vec<LogRow> {
    // As instants, not as text: the final zeros are left out, and `.18Z` sorts after `.183Z`.
    let cursor = since.and_then(parse_time);
    page.lines
        .into_iter()
        .filter(|line| {
            cursor.is_none_or(|cursor| parse_time(&line.at).is_none_or(|at| at > cursor))
        })
        .map(|line| LogRow {
            at: line.at,
            message: line.message,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use hephaestus_api::LogLine;

    use super::*;

    #[test]
    fn the_cursor_compares_instants_whatever_the_number_of_decimals() {
        let after = |cursor: &str| -> Vec<String> {
            let lines = ["16.18Z", "16.183Z", "17Z", "17.1Z"]
                .map(|end| LogLine {
                    at: format!("2026-12-27T07:58:{end}"),
                    message: end.to_string(),
                })
                .to_vec();
            let page = LogPage { lines };
            rows_after(page, Some(&format!("2026-12-27T07:58:{cursor}")))
                .into_iter()
                .map(|row| row.message)
                .collect()
        };
        assert_eq!(after("16.18Z"), ["16.183Z", "17Z", "17.1Z"]);
        assert_eq!(after("16.183Z"), ["17Z", "17.1Z"]);
        assert_eq!(after("17Z"), ["17.1Z"]);
        assert!(after("17.1Z").is_empty());
    }
}
