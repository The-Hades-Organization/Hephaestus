//! `app.limits.set`: muda memória e CPU de um app que já existe. Reescreve as units e reinicia
//! pelo mesmo fluxo do `restart` (sem downtime quando o plano é azul/verde).

use hephaestus_api::tr;
use hephaestus_api::{AppView, ControlAction, DesiredState, LimitsRequest};

use super::Manager;
use crate::actor::Caller;
use crate::app::Limits;
use crate::audit::Operation;
use crate::authz::PERM_APP_LIMITS;
use crate::error::CoreError;

impl Manager {
    pub fn set_limits(
        &self,
        caller: &Caller,
        name: &str,
        request: &LimitsRequest,
    ) -> Result<AppView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_LIMITS)?;
        if request.memory_max_mb.is_none() && request.cpu_quota_percent.is_none() {
            return Err(CoreError::invalid(tr(
                "pass memory_max_mb, cpu_quota_percent or both",
                "informe memory_max_mb, cpu_quota_percent ou os dois",
            )));
        }
        let app = self.load_app(&name)?;
        let limits = Limits::new(
            request.memory_max_mb.unwrap_or(app.limits.memory_max_mb),
            request
                .cpu_quota_percent
                .unwrap_or(app.limits.cpu_quota_percent),
        )?;
        if limits == app.limits {
            return Ok(self.view(&app));
        }
        let params = serde_json::json!({
            "app": name.as_str(),
            "memory_max_mb": { "from": app.limits.memory_max_mb, "to": limits.memory_max_mb },
            "cpu_quota_percent": {
                "from": app.limits.cpu_quota_percent,
                "to": limits.cpu_quota_percent,
            },
        });
        self.instance_limits.check_memory(
            self.other_apps_memory_mb(&name)?,
            limits.memory_max_mb,
            u8::try_from(app.instance_count()).unwrap_or(u8::MAX),
        )?;
        self.run_mutation_staged(
            caller,
            &allowed.explanation,
            Operation::AppLimitsSet,
            params,
            |stages| self.apply_limits(caller, &app, limits, stages),
        )?;
        Ok(self.view(&self.load_app(&name)?))
    }

    /// Grava, reescreve as units e, se o app deve estar no ar, reinicia para valer. Falha no
    /// reinício deixa os limites gravados e as units novas: a próxima partida já usa os dois.
    fn apply_limits(
        &self,
        caller: &Caller,
        app: &crate::app::App,
        limits: Limits,
        stages: &mut Vec<String>,
    ) -> Result<(), CoreError> {
        if !self.db.set_limits(&app.name, limits)? {
            return Err(CoreError::NotFound);
        }
        let updated = self.load_app(&app.name)?;
        self.reinstall_units(&updated)?;
        if updated.desired == DesiredState::Running {
            self.apply_to_instances_staged(caller, &updated, ControlAction::Restart, stages)?;
        }
        Ok(())
    }
}
