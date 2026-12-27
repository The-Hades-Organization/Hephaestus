//! Deploy strategy per app: what the next deploy tries (blue/green or restart) and where that
//! choice comes from. The choice stored in the database wins over the configuration file.

use hephaestus_api::{DeployStrategyRequest, DeployStrategyView};

use super::Manager;
use crate::actor::Caller;
use crate::audit::Operation;
use crate::authz::{PERM_APP_DEPLOY, PERM_APP_READ};
use crate::deploy::blue_green::{PlanInput, blue_green_blocker, effective_strategy};
use crate::error::CoreError;

impl Manager {
    pub fn deploy_strategy(
        &self,
        caller: &Caller,
        name: &str,
    ) -> Result<DeployStrategyView, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        self.load_app(&name)?;
        self.strategy_view(&name)
    }

    /// `strategy: None` erases the choice and goes back to the configuration file or to the
    /// default.
    pub fn set_deploy_strategy(
        &self,
        caller: &Caller,
        name: &str,
        request: &DeployStrategyRequest,
    ) -> Result<DeployStrategyView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_DEPLOY)?;
        let params = serde_json::json!({
            "app": name.as_str(),
            "strategy": request.strategy.map(|strategy| strategy.as_str()),
        });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DeployStrategySet,
            params,
            || {
                self.load_app(&name)?;
                self.db.set_deploy_strategy(&name, request.strategy)
            },
        )?;
        self.strategy_view(&name)
    }

    fn strategy_view(&self, name: &crate::app::AppName) -> Result<DeployStrategyView, CoreError> {
        let chosen = self.db.get_deploy_strategy(name)?;
        let app = self.load_app(name)?;
        let (configured, has_health_url, has_route) = match self.deploy_runtime() {
            Ok(runtime) => {
                let config = self.deploy_config(name)?;
                (
                    config.strategy,
                    config.health_url.is_some(),
                    app.domain.is_some() && runtime.caddy.is_some(),
                )
            }
            Err(_) => (None, false, false),
        };
        let (strategy, source) = effective_strategy(chosen, configured, has_health_url);
        let layout = self.apps_root.layout(name)?;
        let reason = blue_green_blocker(&PlanInput {
            chosen,
            configured,
            has_health_url,
            has_route,
            instances: app.instance_count(),
            has_live_release: layout.current_release().is_some()
                && app.desired == hephaestus_api::DesiredState::Running,
            limits: &self.instance_limits,
            other_apps_mb: self.other_apps_memory_mb(name)?,
            app_memory_mb: app.limits.memory_max_mb,
        });
        let effective = if reason.is_some() {
            hephaestus_api::DeployStrategy::Restart
        } else {
            strategy
        };
        Ok(DeployStrategyView {
            strategy,
            source,
            effective: Some(effective),
            reason,
        })
    }
}
