//! Declarative config: `plan`, `apply` and `export` on top of the operations the core already has.
//! Each step of `apply` goes through the authorization and the audit of its own operation; the
//! `declarative.apply` record closes the run with the file's hash and the summary of the diff.

use std::collections::BTreeSet;
use std::time::Instant;

use hephaestus_api::tr;
use hephaestus_api::{
    ApplyReport, ApplyStep, CreateAppRequest, DeployOption, DeployOptionsRequest, DomainRequest,
    ExportView, GithubOptions, HeaderRequest, LimitsRequest, PlanReport, ScaleRequest, StepStatus,
};
use sha2::{Digest, Sha256};

use super::{Manager, OnDeny};
use crate::actor::Caller;
use crate::app::AppName;
use crate::audit::Operation;
use crate::authz::{PERM_APP_CREATE, PERM_APP_ENV, PERM_APP_READ, app_resource, system_resource};
use crate::declarative::{self, AppState, Change, GithubSpec, Spec, Target, diff, plan_report};
use crate::deploy::blue_green::{PlanInput, effective_strategy, memory_warning};
use crate::error::CoreError;

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The `deploy.options_set` request that takes the file's field to SQLite.
fn options_request(spec: &Spec, option: DeployOption) -> Result<DeployOptionsRequest, CoreError> {
    let missing = || {
        CoreError::invalid(tr!(
            "the file does not define {}",
            "o arquivo não define {}",
            option.as_str()
        ))
    };
    let mut request = DeployOptionsRequest::default();
    match option {
        DeployOption::HealthUrl => {
            request.health_url = Some(spec.health_url.clone().ok_or_else(missing)?)
        }
        DeployOption::DrainSecs => request.drain_secs = Some(spec.drain_secs.ok_or_else(missing)?),
        DeployOption::Github => {
            let github = spec.github.as_ref().ok_or_else(missing)?;
            request.github = Some(GithubOptions {
                repo: github.repo.clone(),
                asset_pattern: github.asset_pattern.clone(),
                checksums_name: github.checksums_name.clone(),
            });
        }
    }
    Ok(request)
}

/// What `plan` and `apply` need from the app before comparing.
struct Resolved {
    spec: Spec,
    state: Option<AppState>,
    changes: Vec<Change>,
    sha256: String,
    explanation: strig::Explanation,
}

impl Manager {
    /// Shows what the file would change. Read only: it writes nothing and does not go to the mutation trail.
    pub fn plan_config(&self, caller: &Caller, text: &str) -> Result<PlanReport, CoreError> {
        let resolved = self.resolve_config(caller, text)?;
        self.report_of(&resolved)
    }

    fn report_of(&self, resolved: &Resolved) -> Result<PlanReport, CoreError> {
        let mut report = plan_report(
            &resolved.spec,
            resolved.state.as_ref(),
            &resolved.changes,
            resolved.sha256.clone(),
        );
        report
            .warnings
            .extend(self.memory_warning(&resolved.spec, resolved.state.as_ref())?);
        Ok(report)
    }

    /// Whether the app that the file describes would lose blue/green to the memory ceiling.
    fn memory_warning(
        &self,
        spec: &Spec,
        state: Option<&AppState>,
    ) -> Result<Option<String>, CoreError> {
        let Ok(runtime) = self.deploy_runtime() else {
            return Ok(None);
        };
        let Some(app_memory_mb) = spec.memory_max_mb.or(state.map(|s| s.memory_max_mb)) else {
            return Ok(None);
        };
        let config = self.deploy_config(&spec.name)?;
        let has_domain = spec.domain.is_some() || state.is_some_and(|s| s.domain.is_some());
        let instances = spec.instances.or(state.map(|s| s.instances)).unwrap_or(1);
        Ok(memory_warning(&PlanInput {
            chosen: spec.strategy.or(self.db.get_deploy_strategy(&spec.name)?),
            configured: config.strategy,
            has_health_url: spec.health_url.is_some() || config.health_url.is_some(),
            has_route: has_domain && runtime.caddy.is_some(),
            instances: usize::from(instances),
            // The warning is about the deploys to come: there will be a release to keep up.
            has_live_release: true,
            limits: &self.instance_limits,
            other_apps_mb: self.other_apps_memory_mb(&spec.name)?,
            app_memory_mb,
        }))
    }

    /// The file of an app's current state (the way back from `plan`).
    pub fn export_config(&self, caller: &Caller, name: &str) -> Result<ExportView, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        let state = self.app_state(caller, &name)?.ok_or(CoreError::NotFound)?;
        Ok(ExportView {
            toml: declarative::export(&state),
        })
    }

    /// Applies the diff in the safe order. Removing something (instance, domain, alias, header)
    /// requires `confirm`. A step that fails stops the run; what was already applied stays (no
    /// rollback) and running it again converges.
    pub fn apply_config(
        &self,
        caller: &Caller,
        text: &str,
        confirm: bool,
    ) -> Result<ApplyReport, CoreError> {
        let started = Instant::now();
        let resolved = self.resolve_config(caller, text)?;
        let plan = self.report_of(&resolved)?;
        if plan.removals > 0 && !confirm {
            return Err(CoreError::invalid(tr!(
                "the plan takes {} item(s) offline; confirm to apply",
                "o plano tira {} item(ns) do ar; confirme para aplicar",
                plan.removals
            )));
        }
        let (steps, permissions) = self.run_steps(caller, &resolved, confirm);
        let all_applied = steps.iter().all(|step| step.status == StepStatus::Applied);
        let failed = steps.iter().find(|s| s.status == StepStatus::Failed);
        let result = match failed {
            Some(_) => Err(hephaestus_api::ErrorCode::Conflict),
            None => Ok(()),
        };
        let params = serde_json::json!({
            "app": resolved.spec.name.as_str(),
            "file_sha256": resolved.sha256,
            "pending": plan.pending,
            "not_applicable": plan.not_applicable,
            "removals": plan.removals,
            "permissions": permissions,
            "applied": steps.iter().filter(|s| s.status == StepStatus::Applied).count(),
            "fields": plan
                .changes
                .iter()
                .filter(|c| c.action.is_pending())
                .map(|c| format!("{} {}", c.action.as_str(), c.field))
                .collect::<Vec<_>>(),
        });
        // An audit that fails does not undo steps already applied: the report carries both facts.
        let audit_failed = self
            .record_operation(
                caller,
                &resolved.explanation,
                Operation::DeclarativeApply,
                params,
                started,
                result,
            )
            .is_err();
        Ok(ApplyReport {
            complete: all_applied && plan.not_applicable == 0 && !audit_failed,
            plan,
            steps,
            audit_failed,
        })
    }

    /// The steps and the permissions they exercised (those of the operations called, without repeats).
    fn run_steps(
        &self,
        caller: &Caller,
        resolved: &Resolved,
        confirm: bool,
    ) -> (Vec<ApplyStep>, BTreeSet<&'static str>) {
        let name = resolved.spec.name.as_str();
        let mut ordered: Vec<&Change> = resolved
            .changes
            .iter()
            .filter(|change| change.view.action.is_pending())
            .collect();
        ordered.sort_by_key(|change| change.target.rank());
        let mut steps = Vec::with_capacity(ordered.len());
        let mut permissions = BTreeSet::new();
        let mut stopped = false;
        for change in ordered {
            let field = change.view.field.clone();
            if change.target == Target::NotApplicable {
                steps.push(ApplyStep {
                    field,
                    status: StepStatus::Skipped,
                    detail: change.view.note.clone(),
                });
                continue;
            }
            if stopped {
                steps.push(ApplyStep {
                    field,
                    status: StepStatus::Skipped,
                    detail: Some(
                        tr(
                            "stopped: a previous step failed",
                            "parado: um passo anterior falhou",
                        )
                        .to_string(),
                    ),
                });
                continue;
            }
            permissions.extend(change.target.permission());
            match self.apply_target(caller, &resolved.spec, name, &change.target, confirm) {
                Ok(()) => steps.push(ApplyStep {
                    field,
                    status: StepStatus::Applied,
                    detail: None,
                }),
                Err(error) => {
                    stopped = true;
                    steps.push(ApplyStep {
                        field,
                        status: StepStatus::Failed,
                        detail: Some(format!("{}: {error}", error.code().as_str())),
                    });
                }
            }
        }
        (steps, permissions)
    }

    /// One core operation per step, with the request's `caller`: the authorization is the operation's.
    fn apply_target(
        &self,
        caller: &Caller,
        spec: &Spec,
        name: &str,
        target: &Target,
        confirm: bool,
    ) -> Result<(), CoreError> {
        match target {
            Target::CreateApp => {
                let (Some(port), Some(memory_max_mb), Some(cpu_quota_percent)) =
                    (spec.port, spec.memory_max_mb, spec.cpu_quota_percent)
                else {
                    return Err(CoreError::invalid(tr(
                        "port and limits are missing to create the app",
                        "faltam port e limites para criar o app",
                    )));
                };
                self.create_app(
                    caller,
                    &CreateAppRequest {
                        name: name.to_string(),
                        port,
                        linux_user: None,
                        memory_max_mb,
                        cpu_quota_percent,
                        domain: None,
                        workdir_data: spec.workdir_data.unwrap_or(false),
                    },
                )
                .map(|_| ())
            }
            Target::Instances(instances) => self
                .scale_app(
                    caller,
                    name,
                    &ScaleRequest {
                        instances: *instances,
                        confirm: confirm.then(|| name.to_string()),
                    },
                )
                .map(|_| ()),
            Target::Database => self.provision_database(caller, name).map(|_| ()),
            Target::Domain(domain) => match domain {
                Some(domain) => self
                    .set_domain(
                        caller,
                        name,
                        &DomainRequest {
                            domain: domain.to_string(),
                        },
                    )
                    .map(|_| ()),
                None => self.clear_domain(caller, name).map(|_| ()),
            },
            Target::AliasAdd(alias) => self
                .add_alias(
                    caller,
                    name,
                    &DomainRequest {
                        domain: alias.to_string(),
                    },
                )
                .map(|_| ()),
            Target::AliasRemove(alias) => {
                self.remove_alias(caller, name, alias.as_str()).map(|_| ())
            }
            Target::HeaderSet {
                host,
                name: header,
                value,
            } => self
                .set_header(
                    caller,
                    name,
                    &HeaderRequest {
                        host: host.to_string(),
                        name: header.clone(),
                        value: value.clone(),
                    },
                )
                .map(|_| ()),
            Target::HeaderUnset { host, name: header } => self
                .unset_header(caller, name, host.as_str(), header)
                .map(|_| ()),
            Target::Strategy(strategy) => self
                .set_deploy_strategy(
                    caller,
                    name,
                    &hephaestus_api::DeployStrategyRequest {
                        strategy: Some(*strategy),
                    },
                )
                .map(|_| ()),
            Target::Limits => self
                .set_limits(
                    caller,
                    name,
                    &LimitsRequest {
                        memory_max_mb: spec.memory_max_mb,
                        cpu_quota_percent: spec.cpu_quota_percent,
                    },
                )
                .map(|_| ()),
            Target::Options(option) => self
                .set_deploy_options(caller, name, &options_request(spec, *option)?)
                .map(|_| ()),
            Target::NotApplicable | Target::WithCreate => Ok(()),
        }
    }

    /// Reads the file, checks access and compares with the current state.
    fn resolve_config(&self, caller: &Caller, text: &str) -> Result<Resolved, CoreError> {
        let spec = Spec::parse(text)?;
        let exists = self.db.get_app(&spec.name)?.is_some();
        let (state, explanation) = if exists {
            let (name, allowed) = self.guard_app(caller, spec.name.as_str(), PERM_APP_READ)?;
            (self.app_state(caller, &name)?, allowed.explanation)
        } else {
            // For a caller who cannot see this name, the answer is that of an app that exists and
            // is hidden: a 403 would say that the name is free.
            let visible = self
                .access_for(caller)?
                .allows(PERM_APP_READ, &app_resource(spec.name.as_str()));
            let on_deny = if visible {
                OnDeny::Forbidden
            } else {
                OnDeny::Hidden
            };
            let allowed = self.guard(caller, PERM_APP_CREATE, &system_resource(), on_deny)?;
            (None, allowed.explanation)
        };
        let changes = diff(&spec, state.as_ref())?;
        Ok(Resolved {
            sha256: sha256_hex(text),
            spec,
            state,
            changes,
            explanation,
        })
    }

    /// The app's current state in the shape of the file. `None` when the app does not exist.
    fn app_state(&self, caller: &Caller, name: &AppName) -> Result<Option<AppState>, CoreError> {
        let Some(app) = self.db.get_app(name)? else {
            return Ok(None);
        };
        let chosen = self.db.get_deploy_strategy(name)?;
        let (config, drain_secs, strategy_config) = match self.deploy_runtime() {
            Ok(runtime) => {
                let config = self.deploy_config(name)?;
                let drain = runtime.settings.drain_for(&config).as_secs();
                (Some(config.clone()), drain, config.strategy)
            }
            Err(_) => (None, crate::deploy::DEFAULT_DRAIN.as_secs(), None),
        };
        let has_health = config.as_ref().is_some_and(|c| c.health_url.is_some());
        let (strategy, _) = effective_strategy(chosen, strategy_config, has_health);
        let env_allowed = self.guard_app(caller, name.as_str(), PERM_APP_ENV).is_ok();
        let mut headers = std::collections::BTreeMap::new();
        for rule in self.db.list_headers(name)? {
            headers
                .entry(rule.host)
                .or_insert_with(std::collections::BTreeMap::new)
                .insert(rule.name, rule.value);
        }
        Ok(Some(AppState {
            name: app.name.clone(),
            port: app.port,
            memory_max_mb: app.limits.memory_max_mb,
            cpu_quota_percent: app.limits.cpu_quota_percent,
            workdir_data: app.workdir_data,
            instances: u8::try_from(app.instance_count()).unwrap_or(u8::MAX),
            strategy,
            strategy_chosen: chosen.is_some(),
            drain_secs,
            health_url: config
                .as_ref()
                .and_then(|c| c.health_url.as_ref())
                .map(|url| url.as_text()),
            github: config
                .as_ref()
                .and_then(|c| c.github.as_ref())
                .map(|g| GithubSpec {
                    repo: g.repo.clone(),
                    asset_pattern: g.asset_pattern.clone(),
                    checksums_name: Some(g.checksums_name.clone()),
                }),
            database: self.has_database(name)?,
            env_names: if env_allowed {
                Some(self.env_names(name)?)
            } else {
                None
            },
            domain: app.domain.clone(),
            aliases: app.aliases.iter().cloned().collect::<BTreeSet<_>>(),
            headers,
        }))
    }
}

#[cfg(test)]
mod tests {
    use hephaestus_api::ChangeAction;

    use super::*;

    #[test]
    fn sha256_is_lowercase_hex() {
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn unchanged_actions_are_not_pending() {
        assert!(!ChangeAction::Unchanged.is_pending());
        assert!(ChangeAction::Remove.is_pending());
    }
}
