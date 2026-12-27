//! Per-app deploy options stored in SQLite (`health_url`, `drain_secs`, GitHub source). The effective config
//! of an app is the `[deploy.apps.<app>]` of the daemon's file with SQLite on top.

use hephaestus_api::{
    DeployOptionsRequest, DeployOptionsView, GithubOptions, OptionValue, StrategySource,
};

use super::Manager;
use crate::actor::Caller;
use crate::app::AppName;
use crate::audit::Operation;
use crate::authz::{PERM_APP_DEPLOY, PERM_APP_READ};
use crate::deploy::overrides::DeployOverrides;
use crate::deploy::{AppDeployConfig, DEFAULT_DRAIN};
use crate::error::CoreError;

impl Manager {
    /// Effective deploy config of the app. Without deploy configured in the daemon, it is an unavailable
    /// error (like the other deploy operations).
    pub(crate) fn deploy_config(&self, name: &AppName) -> Result<AppDeployConfig, CoreError> {
        let file = self.deploy_runtime()?.settings.app(name);
        self.db.get_deploy_overrides(name)?.over(file)
    }

    /// For callers that cannot propagate the error (Caddy route, webhook): `None` without deploy; if SQLite
    /// fails, logs it and goes on with the file, which is the earlier behaviour.
    pub(crate) fn deploy_config_lenient(&self, name: &AppName) -> Option<AppDeployConfig> {
        let runtime = self.deploy.as_ref()?;
        let file = runtime.settings.app(name);
        match self
            .db
            .get_deploy_overrides(name)
            .and_then(|o| o.over(file.clone()))
        {
            Ok(config) => Some(config),
            Err(error) => {
                tracing::warn!(app = %name, %error, "unreadable deploy options in the database; using the file");
                Some(file)
            }
        }
    }

    pub fn deploy_options(
        &self,
        caller: &Caller,
        name: &str,
    ) -> Result<DeployOptionsView, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        self.load_app(&name)?;
        self.options_view(&name)
    }

    pub fn set_deploy_options(
        &self,
        caller: &Caller,
        name: &str,
        request: &DeployOptionsRequest,
    ) -> Result<DeployOptionsView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_DEPLOY)?;
        let params = serde_json::json!({
            "app": name.as_str(),
            "health_url": request.health_url,
            "drain_secs": request.drain_secs,
            "github": request.github,
            "clear": request.clear.iter().map(|o| o.as_str()).collect::<Vec<_>>(),
        });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DeployOptionsSet,
            params,
            || {
                let _lock = self.lock_app(&name)?;
                let app = self.load_app(&name)?;
                self.db
                    .update_deploy_overrides(&name, |stored| stored.apply(request))?;
                // The `health_uri` of the Caddy route follows the `health_url`.
                self.sync_route(&app)
            },
        )?;
        self.options_view(&name)
    }

    fn options_view(&self, name: &AppName) -> Result<DeployOptionsView, CoreError> {
        let stored = self.db.get_deploy_overrides(name)?;
        let file = self
            .deploy
            .as_ref()
            .map(|runtime| runtime.settings.app(name))
            .unwrap_or_default();
        Ok(view_of(&stored, &file, self.deploy_drain_default()))
    }

    fn deploy_drain_default(&self) -> std::time::Duration {
        self.deploy
            .as_ref()
            .map_or(DEFAULT_DRAIN, |runtime| runtime.settings.drain)
    }
}

fn view_of(
    stored: &DeployOverrides,
    file: &AppDeployConfig,
    default_drain: std::time::Duration,
) -> DeployOptionsView {
    let pick = |chosen: bool, in_file: bool| match (chosen, in_file) {
        (true, _) => StrategySource::Chosen,
        (false, true) => StrategySource::Config,
        (false, false) => StrategySource::Default,
    };
    DeployOptionsView {
        health_url: OptionValue {
            value: stored
                .health_url
                .clone()
                .or_else(|| file.health_url.as_ref().map(|url| url.as_text())),
            source: pick(stored.health_url.is_some(), file.health_url.is_some()),
        },
        drain_secs: OptionValue {
            value: Some(
                stored
                    .drain_secs
                    .unwrap_or_else(|| file.drain.unwrap_or(default_drain).as_secs()),
            ),
            source: pick(stored.drain_secs.is_some(), file.drain.is_some()),
        },
        github: OptionValue {
            value: stored.github.clone().or_else(|| {
                file.github.as_ref().map(|g| GithubOptions {
                    repo: g.repo.clone(),
                    asset_pattern: g.asset_pattern.clone(),
                    checksums_name: Some(g.checksums_name.clone()),
                })
            }),
            source: pick(stored.github.is_some(), file.github.is_some()),
        },
    }
}
