//! Operações do banco gerenciado no `Manager`: decidem pelo Strig, delegam ao [`PostgresService`]
//! e gravam a auditoria. Incluído como filho de `manager` para usar seus itens privados.

use std::sync::Arc;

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
use crate::authz::override_decision;
use crate::iso_utc;
use crate::postgres::backups::{BackupEntry, BackupId};
use crate::postgres::offsite::OffsiteOutcome;
use crate::postgres::service::{BackupOutcome, PostgresService, RestoreTarget};
use crate::systemd::unit_name;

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
const SCHEDULER_OVERRIDE: &str = "hephaestus-scheduler";

fn backup_view(entry: &BackupEntry) -> BackupView {
    BackupView {
        id: entry.id.to_string(),
        kind: entry.id.kind(),
        created_at: iso_utc(entry.id.at_ms()),
        size_bytes: entry.size_bytes,
    }
}

/// Resultado da cópia externa como `Result`, para a trilha registrar êxito ou falha.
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

    /// Cria papel e banco do app e grava `DATABASE_URL` no env. `true` se criou algo.
    pub fn provision_database(
        &self,
        caller: &Caller,
        name: &str,
    ) -> Result<(DatabaseView, bool), CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let app = self.load_app(&name)?;
        let postgres = self.postgres()?;
        let env_file = self.apps_root.layout(&name)?.env_file;
        let created = self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DatabaseProvision,
            serde_json::json!({ "app": name.as_str() }),
            || {
                let created = self.track_env_change(caller, &name, EnvOrigin::Provision, || {
                    postgres.provision(&name, &env_file)
                })?;
                // A unit passa a esperar o PostgreSQL do host no boot, também num banco já existente.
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

    /// Faz o backup, registra o fato e, se houve cópia externa, registra o resultado dela à parte:
    /// falha da cópia não desfaz o backup local.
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
            // Falha da cópia já virou registro e não desfaz o backup local; só a falha de gravar a
            // trilha de uma cópia que deu certo sobe para quem chamou.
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
        let app = self.load_app(&name)?;
        let postgres = self.postgres()?;
        if app.instance_count() > 1 {
            return Err(CoreError::Conflict(
                msg_restore_needs_single_instance().to_string(),
            ));
        }
        let unit = unit_name(&name);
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
                let target = RestoreTarget {
                    name: &name,
                    port: app.port,
                    unit: &unit,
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

    /// Passada do agendador: faz o backup dos apps cujo horário venceu. O ator é `system`; o
    /// Strig não dá papel a ele, então a decisão é um override nomeado, registrado na trilha.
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
