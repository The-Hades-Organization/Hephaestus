//! Several instances per app: scaling, and running start/stop/restart on all of them. Instance 0 is
//! the original unit `hephaestus-<app>.service`; the others are `hephaestus-<app>@<i>.service` from
//! the template.

use hephaestus_api::tr;
use hephaestus_api::{ControlAction, DesiredState, InstanceView, ObservedState, ScaleRequest};

use super::Manager;
use crate::actor::Caller;
use crate::app::{App, AppName};
use crate::audit::Operation;
use crate::authz::PERM_APP_SCALE;
use crate::caddy::Upstreams;
use crate::error::CoreError;
use crate::layout::AppLayout;
use crate::systemd::{
    INSTANCE_ENV_DIR, app_instance_unit, instance_env, observed_from, render_template_unit,
    template_unit_name,
};

/// State of the app from its instances: the same when they all agree; with a transition in
/// progress, `Transitioning`; any other mix (some up, some not) is `Failed`, because the app is
/// serving below what was asked. The detail per instance goes in `AppView::instances`.
pub(crate) fn aggregate_state(instances: &[InstanceView]) -> ObservedState {
    let Some(first) = instances.first() else {
        return ObservedState::Unknown;
    };
    if instances
        .iter()
        .all(|i| i.observed_state == first.observed_state)
    {
        return first.observed_state;
    }
    if instances
        .iter()
        .any(|i| i.observed_state == ObservedState::Transitioning)
    {
        return ObservedState::Transitioning;
    }
    ObservedState::Failed
}

/// Sums only what was reported: if no instance reported, `None`.
pub(crate) fn sum_optional<T>(values: impl Iterator<Item = Option<T>>) -> Option<T>
where
    T: std::iter::Sum<T>,
{
    let known: Vec<T> = values.flatten().collect();
    (!known.is_empty()).then(|| known.into_iter().sum())
}

impl Manager {
    /// Unit and port of each instance of the app, in index order.
    pub(crate) fn instance_targets(&self, app: &App) -> Vec<(String, u16)> {
        app.ports()
            .into_iter()
            .enumerate()
            .map(|(index, port)| (app_instance_unit(app, index), port))
            .collect()
    }

    pub(crate) fn instance_views(&self, app: &App) -> Vec<InstanceView> {
        self.instance_targets(app)
            .into_iter()
            .enumerate()
            .map(|(index, (unit, port))| {
                let observed_state = self
                    .services
                    .status(&unit)
                    .map_or(ObservedState::Unknown, |status| observed_from(&status));
                let usage = self.services.usage(&unit);
                InstanceView {
                    index: u8::try_from(index).unwrap_or(u8::MAX),
                    port,
                    observed_state,
                    memory_bytes: usage.memory_bytes,
                    cpu_usage_usec: usage.cpu_usage_usec,
                    restarts: self.services.details(&unit).restarts,
                }
            })
            .collect()
    }

    /// Memory that the other apps reserve (instances × `MemoryMax`), in MiB.
    pub(crate) fn other_apps_memory_mb(&self, name: &AppName) -> Result<u64, CoreError> {
        Ok(self
            .db
            .list_apps()?
            .iter()
            .filter(|other| other.name != *name)
            .map(|other| u64::from(other.limits.memory_max_mb) * other.instance_count() as u64)
            .sum())
    }

    pub fn scale_app(
        &self,
        caller: &Caller,
        name: &str,
        request: &ScaleRequest,
    ) -> Result<hephaestus_api::AppView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_SCALE)?;
        // The lock comes before reading the app: two simultaneous scalings cannot start from the
        // same state.
        let _guard = match &self.deploy {
            Some(runtime) => Some(runtime.locks.acquire(&name)?),
            None => None,
        };
        let app = self.load_app(&name)?;
        let reducing = usize::from(request.instances) < app.instance_count();
        if reducing && request.confirm.as_deref() != Some(name.as_str()) {
            return Err(CoreError::invalid(tr(
                "scaling down requires confirm equal to the app name",
                "reduzir instâncias exige confirm igual ao nome do app",
            )));
        }
        let params = serde_json::json!({
            "app": name.as_str(),
            "from": app.instance_count(),
            "to": request.instances,
        });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::AppScale,
            params,
            || self.scale(&app, request.instances),
        )?;
        Ok(self.view(&self.load_app(&name)?))
    }

    fn scale(&self, app: &App, wanted: u8) -> Result<(), CoreError> {
        self.instance_limits.check_count(wanted)?;
        let target = usize::from(wanted);
        match target.cmp(&app.instance_count()) {
            std::cmp::Ordering::Equal => Ok(()),
            std::cmp::Ordering::Greater => {
                self.instance_limits.check_memory(
                    self.other_apps_memory_mb(&app.name)?,
                    app.limits.memory_max_mb,
                    wanted,
                )?;
                self.scale_up(app, target)
            }
            std::cmp::Ordering::Less => self.scale_down(app, target),
        }
    }

    /// Starts the new instances, waits for health and only then puts them in Caddy.
    fn scale_up(&self, app: &App, target: usize) -> Result<(), CoreError> {
        let layout = self.apps_root.layout(&app.name)?;
        let missing = target - app.instance_count();
        // The lock holds from the reading of the used ports to the writing of the new ones: without
        // it, the blue/green deploy of another app would reserve the same port in between
        // (`standby_port`).
        let ports = {
            let held = self
                .staging_ports
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut used = self.db.used_ports()?;
            used.extend(held.iter().copied());
            let fresh = self.instance_limits.allocate_ports(&used, missing)?;
            let mut ports = app.extra_ports.clone();
            ports.extend(&fresh);
            self.write_instance_files(app, &layout, &ports)?;
            self.db.replace_extra_ports(&app.name, &ports)?;
            ports
        };
        let mut scaled = app.clone();
        scaled.extra_ports = ports;
        if app.desired == DesiredState::Running {
            let first_new = app.instance_count();
            let started = self.start_new_instances(&scaled, first_new);
            if let Err(error) = started {
                self.stop_instances(&scaled, first_new);
                self.db.replace_extra_ports(&app.name, &app.extra_ports)?;
                return Err(error);
            }
        }
        if let Err(error) = self.sync_route(&scaled) {
            self.stop_instances(&scaled, app.instance_count());
            self.db.replace_extra_ports(&app.name, &app.extra_ports)?;
            return Err(error);
        }
        Ok(())
    }

    fn start_new_instances(&self, app: &App, first_new: usize) -> Result<(), CoreError> {
        for (unit, port) in self.instance_targets(app).into_iter().skip(first_new) {
            self.reset_failed(&unit);
            self.sync_boot(&unit, DesiredState::Running)?;
            self.services.start(&unit)?;
            self.await_port(port).map_err(CoreError::Unavailable)?;
            self.await_instance_health(app, &unit, port)?;
        }
        Ok(())
    }

    /// With `health_url` configured, the instance only enters the load balancer after answering
    /// healthy.
    fn await_instance_health(&self, app: &App, unit: &str, port: u16) -> Result<(), CoreError> {
        let Some(runtime) = &self.deploy else {
            return Ok(());
        };
        let Some(config) = self.deploy_config_lenient(&app.name) else {
            return Ok(());
        };
        if config.health_url.is_none() {
            return Ok(());
        }
        self.await_healthy(runtime, &config, unit, Some(port))
            .map_err(CoreError::Unavailable)
    }

    /// Takes the outgoing instances out of Caddy first and only then stops them.
    fn scale_down(&self, app: &App, target: usize) -> Result<(), CoreError> {
        let mut kept = app.clone();
        kept.extra_ports.truncate(target - 1);
        self.sync_route(&kept)?;
        self.stop_instances(app, target);
        self.db.replace_extra_ports(&app.name, &kept.extra_ports)?;
        Ok(())
    }

    /// Stops and disables the instances from index `from` on; best effort, with a log.
    fn stop_instances(&self, app: &App, from: usize) {
        for (unit, _) in self.instance_targets(app).into_iter().skip(from) {
            if let Err(error) = self.services.stop(&unit) {
                tracing::warn!(app = %app.name, %unit, %error, "could not stop the instance");
            }
            if let Err(error) = self.services.disable(&unit) {
                tracing::warn!(app = %app.name, %unit, %error, "could not disable the instance at boot");
            }
        }
    }

    /// Writes the unit template and the port file of each instance from 1 on.
    fn write_instance_files(
        &self,
        app: &App,
        layout: &AppLayout,
        extra_ports: &[u16],
    ) -> Result<(), CoreError> {
        let dir = layout.app_dir.join(INSTANCE_ENV_DIR);
        std::fs::create_dir_all(&dir)?;
        for (position, port) in extra_ports.iter().enumerate() {
            let file = dir.join(format!("{}.env", position + 1));
            std::fs::write(file, instance_env(*port))?;
        }
        self.services.install_unit(
            &template_unit_name(&app.name),
            &render_template_unit(app, layout, self.has_database(&app.name)?),
        )
    }

    /// The template waits for the host's PostgreSQL at boot when the app has a managed database.
    pub(crate) fn has_database(&self, name: &AppName) -> Result<bool, CoreError> {
        let Some(postgres) = &self.postgres else {
            return Ok(false);
        };
        match postgres.view(name) {
            Ok(_) => Ok(true),
            Err(CoreError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Rebuilds the Caddy route with all instances; without a domain or without Caddy there is
    /// nothing to do.
    pub(crate) fn sync_route(&self, app: &App) -> Result<(), CoreError> {
        self.sync_route_to(app, &app.ports())
    }

    /// Like `sync_route`, but pointing to the given ports. Caddy replaces the route in place (PATCH
    /// on the `@id`), so there is no moment without a route.
    pub(crate) fn sync_route_to(&self, app: &App, ports: &[u16]) -> Result<(), CoreError> {
        let Some(primary) = &app.domain else {
            return Ok(());
        };
        let Some(caddy) = self
            .deploy
            .as_ref()
            .and_then(|runtime| runtime.caddy.as_ref())
        else {
            return Ok(());
        };
        let hosts: Vec<_> = std::iter::once(primary.clone())
            .chain(app.aliases.iter().cloned())
            .collect();
        let headers = self.db.list_headers(&app.name)?;
        caddy.set_route(
            &app.name,
            &hosts,
            &self.upstreams_with(app, ports),
            &headers,
        )
    }

    pub(crate) fn upstreams_of(&self, app: &App) -> Upstreams {
        self.upstreams_with(app, &app.ports())
    }

    fn upstreams_with(&self, app: &App, ports: &[u16]) -> Upstreams {
        let config = self.deploy_config_lenient(&app.name);
        Upstreams {
            ports: ports.to_vec(),
            policy: config
                .as_ref()
                .map(|config| config.lb_policy)
                .unwrap_or_default(),
            health_uri: config
                .as_ref()
                .and_then(|config| config.health_url.as_ref())
                .map(|url| url.path().to_string()),
        }
    }

    /// Start and stop on all instances; restart one at a time, waiting for each one.
    pub(crate) fn apply_to_instances_staged(
        &self,
        caller: &Caller,
        app: &App,
        action: ControlAction,
        stages: &mut Vec<String>,
    ) -> Result<(), CoreError> {
        if action == ControlAction::Restart && self.restart_without_downtime(caller, app, stages)? {
            return Ok(());
        }
        let mut first_error = None;
        for (unit, port) in self.instance_targets(app) {
            let outcome = self.apply_to_instance(&unit, port, action);
            if let Err(error) = outcome {
                if action != ControlAction::Stop {
                    return Err(error);
                }
                // Stopping is best effort: the other instances go down even if one fails.
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Restart through the same flow as the deploy (idle slot, health, route, drain) when the plan
    /// is without downtime. `Ok(false)`: the plan says to restart the unit the usual way.
    fn restart_without_downtime(
        &self,
        caller: &Caller,
        app: &App,
        stages: &mut Vec<String>,
    ) -> Result<bool, CoreError> {
        let Some(runtime) = self.deploy.as_ref() else {
            return Ok(false);
        };
        let _guard = runtime.locks.acquire(&app.name)?;
        // The caller's `app` was read before the lock: a deploy in between may have switched the
        // slot.
        let app = &self.load_app(&app.name)?;
        let layout = self.apps_root.layout(&app.name)?;
        let config = self.deploy_config(&app.name)?;
        if self.plan_deploy(runtime, &config, app, &layout)?
            != crate::deploy::blue_green::Plan::BlueGreen
        {
            return Ok(false);
        }
        let Some(current) = layout.current_release() else {
            return Ok(false);
        };
        let stage = crate::deploy::Stage {
            version: current,
            actor: Some(caller.actor.to_string()),
            move_current: false,
        };
        let (activation, trail) = self.switch_slot(runtime, &config, app, &layout, &stage)?;
        stages.extend(trail.into_lines());
        match activation.reason {
            Some(reason) => Err(CoreError::Unavailable(reason)),
            None => Ok(true),
        }
    }

    fn apply_to_instance(
        &self,
        unit: &str,
        port: u16,
        action: ControlAction,
    ) -> Result<(), CoreError> {
        match action {
            ControlAction::Start => {
                self.reset_failed(unit);
                self.sync_boot(unit, DesiredState::Running)?;
                self.services.start(unit)
            }
            ControlAction::Restart => {
                self.sync_boot(unit, DesiredState::Running)?;
                self.restart_and_wait(unit, port)
            }
            ControlAction::Stop => {
                self.services.stop(unit)?;
                self.sync_boot(unit, DesiredState::Stopped)
            }
            _ => Err(CoreError::invalid(tr(
                "unknown action",
                "ação desconhecida",
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn views(states: &[ObservedState]) -> Vec<InstanceView> {
        states
            .iter()
            .enumerate()
            .map(|(index, state)| InstanceView {
                index: index as u8,
                port: 20_000 + index as u16,
                observed_state: *state,
                memory_bytes: Some(1),
                cpu_usage_usec: None,
                restarts: None,
            })
            .collect()
    }

    #[test]
    fn aggregate_state_follows_a_single_instance() {
        assert_eq!(
            aggregate_state(&views(&[ObservedState::Stopped])),
            ObservedState::Stopped
        );
    }

    #[test]
    fn aggregate_state_is_unknown_without_instances() {
        assert_eq!(aggregate_state(&[]), ObservedState::Unknown);
    }

    #[test]
    fn aggregate_state_agrees_when_all_instances_agree() {
        assert_eq!(
            aggregate_state(&views(&[ObservedState::Running, ObservedState::Running])),
            ObservedState::Running
        );
    }

    #[test]
    fn aggregate_state_is_failed_when_only_part_runs() {
        assert_eq!(
            aggregate_state(&views(&[ObservedState::Running, ObservedState::Stopped])),
            ObservedState::Failed
        );
    }

    #[test]
    fn aggregate_state_is_transitioning_while_one_instance_restarts() {
        assert_eq!(
            aggregate_state(&views(&[
                ObservedState::Running,
                ObservedState::Transitioning
            ])),
            ObservedState::Transitioning
        );
    }

    #[test]
    fn sum_optional_ignores_missing_and_is_none_when_all_missing() {
        assert_eq!(
            sum_optional([Some(2_u64), None, Some(3)].into_iter()),
            Some(5)
        );
        assert_eq!(sum_optional([None::<u64>, None].into_iter()), None);
    }
}
