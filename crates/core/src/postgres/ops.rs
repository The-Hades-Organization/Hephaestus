//! Managed database operations in the `Manager`: they decide through Strig, delegate to [`PostgresService`]
//! and write the audit record. Included as a child of `manager` to use its private items.

use std::sync::Arc;
use std::time::Duration;

use hephaestus_api::tr;
use hephaestus_api::{
    BackupKind, BackupList, BackupView, DatabaseView, EnvOrigin, RestoreRequest, RestoreView,
};
use strig::{Effect, Explanation};

use super::{
    AppName, Caller, CoreError, Manager, Operation, PERM_APP_MANAGE, PERM_APP_READ, app_resource,
    now_ms,
};
use crate::actor::Actor;
use crate::app::{DesiredState, ObservedState};
use crate::authz::override_decision;
use crate::iso_utc;
use crate::postgres::backups::{BackupEntry, BackupId};
use crate::postgres::offsite::OffsiteOutcome;
use crate::postgres::service::{BackupOutcome, PostgresService, RestoreTarget};
use crate::systemd::{app_instance_unit, observed_from, slot_unit_name, unit_name};

fn msg_not_configured() -> &'static str {
    tr(
        "managed database is not configured",
        "banco gerenciado não configurado",
    )
}
fn msg_restore_needs_single_instance() -> &'static str {
    tr(
        "restoring the database requires 1 instance: scale down with apps scale first",
        "restaurar o banco exige 1 instância: reduza com apps scale antes",
    )
}
fn msg_offsite_failed() -> &'static str {
    tr(
        "off-site copy of the backup failed",
        "cópia externa do backup falhou",
    )
}
/// Over systemd's own limit for any unit of an app (30 s and the longest drain), so that systemd is the one to end a
/// slow app.
const STOP_TIMEOUT: Duration = Duration::from_secs(40 + crate::deploy::overrides::MAX_DRAIN_SECS);
const SCHEDULER_OVERRIDE: &str = "hephaestus-scheduler";

fn backup_view(entry: &BackupEntry) -> BackupView {
    BackupView {
        id: entry.id.to_string(),
        kind: entry.id.kind(),
        created_at: iso_utc(entry.id.at_ms()),
        size_bytes: entry.size_bytes,
    }
}

/// Result of the offsite copy as a `Result`, so that the trail records success or failure.
fn offsite_result(outcome: &OffsiteOutcome) -> Result<(), CoreError> {
    match outcome {
        OffsiteOutcome::Copied | OffsiteOutcome::Skipped => Ok(()),
        OffsiteOutcome::Failed(_) => Err(CoreError::Internal(msg_offsite_failed().to_string())),
    }
}

impl Manager {
    fn postgres(&self) -> Result<&Arc<PostgresService>, CoreError> {
        self.postgres
            .as_ref()
            .ok_or_else(|| CoreError::Conflict(msg_not_configured().to_string()))
    }

    fn database_view(&self, name: &AppName) -> Result<DatabaseView, CoreError> {
        let (ident, size_bytes, last) = self.postgres()?.view(name)?;
        Ok(DatabaseView {
            name: ident.database().to_string(),
            role: ident.role().to_string(),
            size_bytes,
            last_backup: last.as_ref().map(backup_view),
        })
    }

    /// Creates the app's role and database and writes `DATABASE_URL` to the env. `true` if it created
    /// something.
    pub fn provision_database(
        &self,
        caller: &Caller,
        name: &str,
    ) -> Result<(DatabaseView, bool), CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        self.load_app(&name)?;
        let postgres = self.postgres()?;
        let env_file = self.apps_root.layout(&name)?.env_file;
        let created = self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DatabaseProvision,
            serde_json::json!({ "app": name.as_str() }),
            || {
                let _lock = self.lock_app(&name)?;
                let app = self.load_app(&name)?;
                let created = self.track_env_change(caller, &name, EnvOrigin::Provision, || {
                    postgres.provision(&name, &env_file)
                })?;
                // From now on the unit waits for the host's PostgreSQL at boot, also with a database that
                // already existed.
                self.reinstall_units(&app)?;
                Ok(created)
            },
        )?;
        Ok((self.database_view(&name)?, created))
    }

    pub fn get_database(&self, caller: &Caller, name: &str) -> Result<DatabaseView, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        self.load_app(&name)?;
        self.database_view(&name)
    }

    pub fn list_backups(&self, caller: &Caller, name: &str) -> Result<BackupList, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        self.load_app(&name)?;
        let entries = self.postgres()?.backups(&name)?;
        Ok(BackupList {
            backups: entries.iter().map(backup_view).collect(),
        })
    }

    pub fn create_backup(&self, caller: &Caller, name: &str) -> Result<BackupView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        self.load_app(&name)?;
        let entry = self.audited_backup(caller, &allowed.explanation, &name, BackupKind::Manual)?;
        Ok(backup_view(&entry))
    }

    /// Makes the backup, records the fact and, if there was an offsite copy, records its result separately: a
    /// failed copy does not undo the local backup.
    fn audited_backup(
        &self,
        caller: &Caller,
        explanation: &Explanation,
        name: &AppName,
        kind: BackupKind,
    ) -> Result<BackupEntry, CoreError> {
        let postgres = self.postgres()?;
        let now = now_ms(&self.clock)?;
        let params = serde_json::json!({ "app": name.as_str(), "kind": kind.as_str() });
        let BackupOutcome {
            entry,
            pruned,
            offsite,
        } = self.run_mutation(
            caller,
            explanation,
            Operation::DatabaseBackup,
            params,
            || postgres.backup(name, kind, now),
        )?;
        if !pruned.is_empty() {
            tracing::info!(app = %name, removed = pruned.len(), "retention deleted old backups");
        }
        if offsite != OffsiteOutcome::Skipped {
            let params =
                serde_json::json!({ "app": name.as_str(), "backup": entry.id.to_string() });
            let audited = self.run_mutation(
                caller,
                explanation,
                Operation::DatabaseOffsite,
                params,
                || offsite_result(&offsite),
            );
            // A failed copy is already recorded and does not undo the local backup; only a failure to write
            // the trail for a copy that worked goes up to the caller.
            if let (Err(error), false) = (audited, matches!(offsite, OffsiteOutcome::Failed(_))) {
                return Err(error);
            }
        }
        Ok(entry)
    }

    pub fn restore_database(
        &self,
        caller: &Caller,
        name: &str,
        request: &RestoreRequest,
    ) -> Result<RestoreView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let postgres = self.postgres()?;
        self.load_app(&name)?;
        let params = serde_json::json!({ "app": name.as_str(), "backup": request.backup });
        let outcome = self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DatabaseRestore,
            params,
            || {
                if request.confirm != name.as_str() {
                    return Err(CoreError::invalid(tr(
                        "confirm must be the app name",
                        "confirm deve ser o nome da app",
                    )));
                }
                let backup = BackupId::parse(&request.backup)?;
                // From here to the answer no deploy, restart or scaling can move the app to another unit.
                let _lock = self.lock_app(&name)?;
                let app = self.load_app(&name)?;
                if app.instance_count() > 1 {
                    return Err(CoreError::Conflict(
                        msg_restore_needs_single_instance().to_string(),
                    ));
                }
                let unit = app_instance_unit(&app, 0);
                let apps = self.db.list_apps()?;
                // An app from before the rule on names can have this unit as its own.
                let other_slot =
                    Some(slot_unit_name(&name, app.active_slot.other())).filter(|unit| {
                        !apps
                            .iter()
                            .any(|other| other.name != name && unit_name(&other.name) == *unit)
                    });
                if let Some(unit) = &other_slot
                    && observed_from(&self.services.status(unit)?) == ObservedState::Running
                {
                    // Caddy may have kept the route on a refused release. That one is about to stop.
                    self.sync_route(&app)?;
                }
                let target = RestoreTarget {
                    name: &name,
                    port: app.port,
                    unit: &unit,
                    other_slot: other_slot.as_deref(),
                    wanted_up: app.desired == DesiredState::Running,
                    stop_timeout: STOP_TIMEOUT,
                };
                postgres.restore(target, self.services.as_ref(), backup, now_ms(&self.clock)?)
            },
        )?;
        Ok(RestoreView {
            restored_backup: outcome.restored.to_string(),
            safety_backup: outcome.safety.to_string(),
            healthy: outcome.healthy,
        })
    }

    /// Scheduler pass: makes the backup of the apps whose hour is due. The actor is `system`; Strig gives it
    /// no role, so the decision is a named override, recorded in the trail.
    pub fn run_scheduled_backups(&self) -> Result<(), CoreError> {
        let Some(postgres) = &self.postgres else {
            return Ok(());
        };
        let now = now_ms(&self.clock)?;
        for app in self.db.list_apps()? {
            match postgres.claim_scheduled(&app.name, now) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    tracing::warn!(app = %app.name, %error, "the scheduler could not evaluate the app");
                    continue;
                }
            }
            if let Err(error) = self.scheduled_backup(&app.name, now) {
                tracing::warn!(app = %app.name, %error, "scheduled backup failed");
            }
        }
        Ok(())
    }

    fn scheduled_backup(&self, name: &AppName, now: i64) -> Result<(), CoreError> {
        let caller = Caller {
            actor: Actor::System,
            request_id: format!("scheduler-{now}-{name}"),
        };
        let mut explanation = self
            .access_for(&caller)?
            .explain(PERM_APP_MANAGE, &app_resource(name.as_str()));
        explanation.decision =
            override_decision(explanation.decision, Effect::Allow, SCHEDULER_OVERRIDE);
        self.audited_backup(&caller, &explanation, name, BackupKind::Scheduled)
            .map(|_| ())
    }
}
