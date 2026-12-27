//! Remoção de app: desfaz, em ordem e de forma repetível, tudo que `create_app`, os deploys e o
//! domínio criaram. A linha do app sai por último: uma remoção interrompida volta a aparecer e
//! pode ser repetida.

use std::time::{Duration, Instant};

use hephaestus_api::tr;
use hephaestus_api::{ObservedState, RemoveAppReport, RemoveAppRequest};

use super::{Caller, CoreError, Manager, Operation, PERM_APP_CREATE, access_meta, now_ms};
use crate::app::Slot;
use crate::app::{App, AppName};
use crate::systemd::{observed_from, slot_unit_name, template_unit_name};

const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const STOP_POLL: Duration = Duration::from_millis(100);
fn msg_confirm() -> &'static str {
    tr(
        "confirm must be the app name",
        "confirm deve ser o nome da app",
    )
}
fn msg_no_database_service() -> &'static str {
    tr(
        "managed database is not configured",
        "banco gerenciado não configurado",
    )
}

impl Manager {
    /// Remove o app (`app.create`, só o admin: criar e remover são o mesmo ciclo de vida). O banco só sai com `drop_database`, depois de um backup final.
    pub fn remove_app(
        &self,
        caller: &Caller,
        name: &str,
        request: &RemoveAppRequest,
    ) -> Result<RemoveAppReport, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_CREATE)?;
        let app = self.load_app(&name)?;
        let params = serde_json::json!({
            "app": name.as_str(),
            "drop_database": request.drop_database,
        });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::AppRemove,
            params,
            || {
                if request.confirm != name.as_str() {
                    return Err(CoreError::invalid(msg_confirm()));
                }
                self.tear_down(caller, &app, request.drop_database)
            },
        )
    }

    fn tear_down(
        &self,
        caller: &Caller,
        app: &App,
        drop_database: bool,
    ) -> Result<RemoveAppReport, CoreError> {
        let name = &app.name;
        if drop_database && self.postgres.is_none() {
            return Err(CoreError::Conflict(msg_no_database_service().to_string()));
        }
        let _guard = match &self.deploy {
            Some(runtime) => Some(runtime.locks.acquire(name)?),
            None => None,
        };
        let targets = self.instance_targets(app);
        for (instance, _) in &targets {
            self.stop_if_loaded(instance)?;
        }
        let final_backup = if drop_database {
            self.drop_app_database(name)?
        } else {
            None
        };
        for (instance, _) in targets.iter().skip(1) {
            self.services.disable(instance)?;
        }
        for slot in [Slot::A, Slot::B] {
            let unit = slot_unit_name(name, slot);
            self.stop_if_loaded(&unit)?;
            self.services.disable(&unit)?;
            self.services.remove_unit(&unit)?;
        }
        // Um app reduzido de volta a 1 instância ainda deixa o template em disco.
        self.services.remove_unit(&template_unit_name(name))?;
        if app.domain.is_some()
            && let Some(caddy) = self
                .deploy
                .as_ref()
                .and_then(|runtime| runtime.caddy.as_ref())
        {
            caddy.remove_route(name)?;
        }
        self.remove_app_dir(name)?;
        // Só a conta padrão é certamente do app: uma escolhida no pedido pode ser de outro dono.
        if app.linux_user.is_default_for(name) {
            self.users.remove_user(&app.linux_user)?;
        } else {
            tracing::warn!(app = %name, user = %app.linux_user, "the Linux account chosen for the app stayed on the system");
        }
        let meta = access_meta(caller.actor.interface(), &caller.request_id);
        self.authz.remove_app_grants(name.as_str(), &meta)?;
        self.db.delete_app(name)?;
        Ok(RemoveAppReport {
            name: name.to_string(),
            database_dropped: drop_database,
            final_backup: final_backup.map(|id| id.to_string()),
        })
    }

    /// Remoção repetida: a unit pode já ter saído do systemd, e parar o que não existe é erro.
    fn stop_if_loaded(&self, unit: &str) -> Result<(), CoreError> {
        let loaded = match self.services.status(unit) {
            Ok(status) => status.load_state != "not-found",
            Err(_) => false,
        };
        if loaded {
            self.services.stop(unit)?;
            self.await_stopped(unit)?;
        }
        Ok(())
    }

    fn drop_app_database(
        &self,
        name: &AppName,
    ) -> Result<Option<crate::postgres::backups::BackupId>, CoreError> {
        let postgres = self
            .postgres
            .as_ref()
            .ok_or_else(|| CoreError::Conflict(msg_no_database_service().to_string()))?;
        Ok(postgres
            .drop_database(name, now_ms(&self.clock)?)?
            .map(|entry| entry.id))
    }

    pub(crate) fn remove_app_dir(&self, name: &AppName) -> Result<(), CoreError> {
        let layout = self.apps_root.layout(name)?;
        match std::fs::remove_dir_all(&layout.app_dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// `StopUnit` volta com o job na fila; sem esperar, o `userdel` encontraria o processo vivo.
    pub(crate) fn await_stopped(&self, unit: &str) -> Result<(), CoreError> {
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            let stopped = match self.services.status(unit) {
                Ok(status) => !matches!(
                    observed_from(&status),
                    ObservedState::Running | ObservedState::Transitioning
                ),
                // Unit já sem arquivo: nada a esperar.
                Err(_) => true,
            };
            if stopped {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(CoreError::Unavailable(
                    tr("the unit did not stop in time", "a unit não parou a tempo").to_string(),
                ));
            }
            std::thread::sleep(STOP_POLL);
        }
    }
}
