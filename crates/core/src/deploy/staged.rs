//! Troca de release sem downtime de um app de uma instância, por slots alternados `a`/`b`: a release
//! sobe no slot parado (outra unit, outra porta), passa na saúde, a rota do Caddy muda numa única
//! atualização, o `current` anda e o slot antigo é drenado com `SIGTERM`. O slot que entrou vira o
//! ativo e a porta dele vira `apps.port`: não há segundo reinício. Serve ao deploy, ao rollback, ao
//! `restart` e ao `env set --restart`. A decisão (estratégia, memória) mora em `blue_green`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use hephaestus_api::tr;
use hephaestus_api::{DeployOutcome, DesiredState, DrainReport, EventKind};

use super::blue_green::{Plan, PlanInput, plan};
use super::install::{point_links, read_undo, restore_links};
use super::ops::Activation;
use super::{AppDeployConfig, DeployRuntime};
use crate::app::{App, AppName, Slot, Version};
use crate::error::CoreError;
use crate::events::{NewEvent, shorten};
use crate::layout::AppLayout;
use crate::manager::{Manager, now_ms};
use crate::systemd::{SlotUnit, render_slot_unit, slot_unit_name};

/// Passo entre duas sondas do slot novo depois da troca da rota, e da contagem de conexões.
const POLL: Duration = Duration::from_millis(250);
/// A última amostra de conexões sai a esta distância do fim do prazo (o systemd mata no prazo).
const FINAL_SAMPLE_MARGIN: Duration = Duration::from_millis(100);
/// Folga de `TimeoutStopSec` além da drenagem, para o systemd não matar antes do prazo medido.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Quem pediu a troca e a versão que vai ao ar, para os eventos de etapa.
pub(crate) struct Stage {
    pub(crate) version: Version,
    pub(crate) actor: Option<String>,
    /// `true`: o `current` anda para `version` quando a troca é confirmada (deploy e rollback).
    /// `false`: reinício da release atual (restart e env), com os links como estão.
    pub(crate) move_current: bool,
}

/// Etapas da troca, uma linha por etapa, para a trilha de auditoria.
#[derive(Default)]
pub(crate) struct Trail(Vec<String>);

impl Trail {
    fn step(&mut self, started: Instant, text: impl Into<String>) {
        self.0.push(format!(
            "{}ms {}",
            started.elapsed().as_millis(),
            text.into()
        ));
    }

    pub(crate) fn into_lines(self) -> Vec<String> {
        self.0
    }
}

impl Manager {
    /// Reúne os fatos do app e pergunta ao planejador puro como a troca deve ser feita.
    pub(crate) fn plan_deploy(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        layout: &AppLayout,
    ) -> Result<Plan, CoreError> {
        let chosen = self.db.get_deploy_strategy(&app.name)?;
        Ok(plan(&PlanInput {
            chosen,
            configured: config.strategy,
            has_health_url: config.health_url.is_some(),
            has_route: app.domain.is_some() && runtime.caddy.is_some(),
            instances: app.instance_count(),
            has_live_release: layout.current_release().is_some()
                && app.desired == DesiredState::Running,
            limits: &self.instance_limits,
            other_apps_mb: self.other_apps_memory_mb(&app.name)?,
            app_memory_mb: app.limits.memory_max_mb,
        }))
    }

    /// Porta do slot parado: a guardada, ou uma nova da faixa de instâncias, gravada de uma vez.
    fn standby_port(&self, app: &App) -> Result<u16, CoreError> {
        if let Some(port) = self.db.standby_port(&app.name)? {
            return Ok(port);
        }
        let port = {
            let _held = self
                .staging_ports
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let used = self.db.used_ports()?;
            let port = self.instance_limits.allocate_ports(&used, 1)?[0];
            self.db.reserve_standby_port(&app.name, port)?;
            port
        };
        Ok(port)
    }

    /// Sobe a release no slot parado, troca a rota, vigia, confirma (links, slot, boot) e drena o
    /// slot antigo. Falha em qualquer passo antes da confirmação deixa rota, `current`, slot e
    /// unit antiga como estavam; o resultado diz o motivo.
    pub(crate) fn switch_slot(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        layout: &AppLayout,
        stage: &Stage,
    ) -> Result<(Activation, Trail), CoreError> {
        let started = Instant::now();
        let mut trail = Trail::default();
        let drain = runtime.settings.drain_for(config);
        let (old_slot, new_slot) = (app.active_slot, app.active_slot.other());
        let (old_unit, new_unit) = (
            slot_unit_name(&app.name, old_slot),
            slot_unit_name(&app.name, new_slot),
        );
        let old_port = app.port;
        let new_port = self.standby_port(app)?;
        let old_release = layout.current_release();
        let release_dir = layout.release_dir(&stage.version)?;

        self.discard_slot(&app.name, &new_unit);
        if let Err(reason) = self.start_slot(
            runtime,
            config,
            app,
            layout,
            new_slot,
            &release_dir,
            new_port,
            drain,
        ) {
            self.discard_slot(&app.name, &new_unit);
            trail.step(
                started,
                tr!("start failed: {reason}", "subida falhou: {reason}"),
            );
            return Ok((self.untouched(layout, reason), trail));
        }
        trail.step(
            started,
            tr!(
                "start and health ok: slot {} on port {new_port}",
                "subida e saúde ok: slot {} na porta {new_port}",
                new_slot.as_str()
            ),
        );
        self.record_stage(
            app,
            stage,
            EventKind::DeployStaged,
            tr!(
                "started in slot {} (port {new_port}) and passed the health check",
                "subiu no slot {} (porta {new_port}) e passou na saúde",
                new_slot.as_str()
            ),
        );

        if let Err(error) = self.sync_route_to(app, &[new_port]) {
            tracing::warn!(app = %app.name, error = %error, "Caddy refused the route switch");
            self.discard_slot(&app.name, &new_unit);
            trail.step(
                started,
                tr(
                    "route switch refused by Caddy",
                    "troca de rota recusada pelo Caddy",
                ),
            );
            let reason = tr(
                "Caddy refused the route switch",
                "o Caddy recusou a troca da rota",
            )
            .to_string();
            return Ok((self.untouched(layout, reason), trail));
        }
        trail.step(
            started,
            tr!("route on port {new_port}", "rota na porta {new_port}"),
        );
        self.record_stage(
            app,
            stage,
            EventKind::DeploySwitched,
            tr(
                "the route moved to the new release",
                tr(
                    "the route moved to the new release",
                    "a rota passou para a release nova",
                ),
            )
            .to_string(),
        );

        if let Err(reason) = self.watch_slot(
            runtime,
            config,
            &new_unit,
            new_port,
            runtime.settings.switch_watch,
        ) {
            trail.step(
                started,
                tr!("watch failed: {reason}", "vigia falhou: {reason}"),
            );
            let activation = self.back_to_old(app, layout, &new_unit, reason);
            return Ok((activation, trail));
        }
        trail.step(started, tr("watch ok", "vigia ok"));

        if let Err(reason) = self.confirm(
            app,
            layout,
            stage,
            (old_slot, &old_unit),
            (new_slot, &new_unit),
        ) {
            trail.step(
                started,
                tr!(
                    "confirmation failed: {reason}",
                    "confirmação falhou: {reason}"
                ),
            );
            let activation = self.back_to_old(app, layout, &new_unit, reason);
            return Ok((activation, trail));
        }
        trail.step(
            started,
            tr(
                "slot, links and boot confirmed",
                "slot, links e boot confirmados",
            ),
        );

        let report = self.drain_slot(
            runtime,
            &DrainTarget {
                app,
                layout,
                slot: old_slot,
                unit: &old_unit,
                port: old_port,
                release: old_release.as_ref(),
                deadline: drain,
            },
        );
        trail.step(
            started,
            tr!(
                "drain: {} connections at the start, {} ms, {} cut; slot {} stopped",
                "drenagem: {} conexões no início, {} ms, {} cortadas; slot {} parado",
                count_text(report.connections_at_start),
                report.drained_ms,
                count_text(report.connections_cut),
                old_slot.as_str()
            ),
        );
        self.record_stage(
            app,
            stage,
            EventKind::DeployDrained,
            tr!(
                "the old release was drained in {} ms ({} connections at the start, {} cut by \
                 the limit)",
                "a release antiga foi drenada em {} ms ({} conexões no início, {} cortadas pelo \
                 prazo)",
                report.drained_ms,
                count_text(report.connections_at_start),
                count_text(report.connections_cut)
            ),
        );
        let activation = Activation {
            outcome: DeployOutcome::Activated,
            current: Some(stage.version.clone()),
            health_ok: true,
            reason: None,
            audit_rollback: false,
            drain: Some(report),
        };
        Ok((activation, trail))
    }

    /// Passo atômico da confirmação: os links andam, o banco troca o slot (e `apps.port`) e o
    /// boot passa para a unit nova. Qualquer falha desfaz o que já andou.
    fn confirm(
        &self,
        app: &App,
        layout: &AppLayout,
        stage: &Stage,
        old: (Slot, &str),
        new: (Slot, &str),
    ) -> Result<(), String> {
        let undo = read_undo(layout);
        if stage.move_current {
            let previous = undo
                .old_current
                .as_ref()
                .filter(|old| **old != stage.version);
            if let Err(error) = point_links(layout, &stage.version, previous) {
                tracing::warn!(app = %app.name, error = %error, "could not switch current");
                self.restore_links_if(stage.move_current, layout, &undo);
                return Err(
                    tr("could not switch current", "não consegui trocar o current").to_string(),
                );
            }
        }
        if let Err(error) = self.db.swap_slot(&app.name, old.0, new.0) {
            tracing::warn!(app = %app.name, error = %error, "could not write the slot");
            self.restore_links_if(stage.move_current, layout, &undo);
            return Err(tr(
                "could not write the active slot",
                "não consegui gravar o slot ativo",
            )
            .to_string());
        }
        if let Err(error) = self.sync_boot(new.1, DesiredState::Running) {
            tracing::warn!(app = %app.name, error = %error, "could not enable the new unit at boot");
            self.undo_swap(app, new.0, old.0);
            self.restore_links_if(stage.move_current, layout, &undo);
            return Err(tr(
                "could not enable the new unit at boot",
                "não consegui habilitar a unit nova no boot",
            )
            .to_string());
        }
        if let Err(error) = self.sync_boot(old.1, DesiredState::Stopped) {
            // A antiga vai parar de qualquer jeito; no boot a unit nova já está habilitada.
            tracing::warn!(app = %app.name, error = %error, "could not disable the old unit");
        }
        Ok(())
    }

    fn undo_swap(&self, app: &App, from: Slot, to: Slot) {
        if let Err(error) = self.db.swap_slot(&app.name, from, to) {
            tracing::error!(app = %app.name, error = %error, "could not undo the slot switch");
        }
    }

    fn restore_links_if(
        &self,
        move_current: bool,
        layout: &AppLayout,
        undo: &super::install::SwitchUndo,
    ) {
        if move_current {
            self.restore_links_logged(layout, undo);
        }
    }

    /// A release nova não chegou a receber tráfego: nada mudou para o usuário.
    fn untouched(&self, layout: &AppLayout, reason: String) -> Activation {
        Activation {
            outcome: DeployOutcome::RolledBack,
            current: layout.current_release(),
            health_ok: false,
            reason: Some(reason),
            audit_rollback: false,
            drain: None,
        }
    }

    /// A saúde do slot novo caiu depois da troca da rota (ou a confirmação falhou): a rota volta
    /// para o slot antigo, ainda de pé, e o novo para.
    fn back_to_old(
        &self,
        app: &App,
        layout: &AppLayout,
        new_unit: &str,
        reason: String,
    ) -> Activation {
        let restored = self.sync_route_to(app, &app.ports());
        let reason = match restored {
            Ok(()) => {
                self.discard_slot(&app.name, new_unit);
                reason
            }
            Err(error) => {
                // A rota segue no slot novo: parar a unit dele a deixaria sem resposta.
                tracing::error!(app = %app.name, error = %error, "could not give the route back to the previous release");
                tr!(
                    "{reason}; the route did not go back to the previous release",
                    "{reason}; a rota não voltou para a release anterior"
                )
            }
        };
        Activation {
            outcome: DeployOutcome::RolledBack,
            current: layout.current_release(),
            health_ok: false,
            reason: Some(reason),
            audit_rollback: true,
            drain: None,
        }
    }

    /// Grava a unit do slot e a inicia; espera porta (sem `health_url`) e saúde.
    #[allow(clippy::too_many_arguments)]
    fn start_slot(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        layout: &AppLayout,
        slot: Slot,
        release_dir: &Path,
        port: u16,
        drain: Duration,
    ) -> Result<(), String> {
        let unit = slot_unit_name(&app.name, slot);
        self.install_slot_unit(app, layout, slot, release_dir, port, drain)?;
        self.reset_failed(&unit);
        self.services.start(&unit).map_err(|error| {
            tracing::warn!(app = %app.name, error = %error, "the unit of the new slot did not start");
            tr("the unit of the new slot did not start", "a unit do slot novo não iniciou").to_string()
        })?;
        if config.health_url.is_none() {
            self.await_port(port)?;
        }
        self.await_healthy(runtime, config, &unit, Some(port))
    }

    pub(super) fn install_slot_unit(
        &self,
        app: &App,
        layout: &AppLayout,
        slot: Slot,
        release_dir: &Path,
        port: u16,
        drain: Duration,
    ) -> Result<(), String> {
        let with_database = self.has_database(&app.name).map_err(|error| {
            tracing::warn!(app = %app.name, error = %error, "app database unavailable");
            tr(
                "could not check the app's database",
                "não consegui conferir o banco do app",
            )
            .to_string()
        })?;
        let timeout = (drain + STOP_GRACE).as_secs().max(1);
        let contents = render_slot_unit(
            app,
            layout,
            with_database,
            &SlotUnit {
                release_dir,
                port,
                stop_timeout_secs: u32::try_from(timeout).unwrap_or(u32::MAX),
            },
        );
        self.services
            .install_unit(&slot_unit_name(&app.name, slot), &contents)
            .map_err(|error| {
                tracing::warn!(app = %app.name, error = %error, "could not write the slot's unit");
                tr(
                    "could not write the slot's unit",
                    "não consegui gravar a unit do slot",
                )
                .to_string()
            })
    }

    /// Sonda o slot novo a cada passo durante `window`; uma falha já conta. Ao menos uma sonda.
    fn watch_slot(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        unit: &str,
        port: u16,
        window: Duration,
    ) -> Result<(), String> {
        let policy = runtime.settings.health_for(config);
        let deadline = Instant::now() + window;
        loop {
            self.probe_once(runtime, config, unit, Some(port), policy.timeout)?;
            if Instant::now() >= deadline {
                return Ok(());
            }
            std::thread::sleep(POLL);
        }
    }

    /// Drena o slot antigo: refaz a unit com o `TimeoutStopSec` do prazo atual, conta as conexões,
    /// manda `SIGTERM` (`stop`) e espera a unit sair. O systemd mata no prazo; o que ainda estava
    /// aberto nesse instante é o que o prazo cortou.
    fn drain_slot(&self, runtime: &DeployRuntime, target: &DrainTarget<'_>) -> DrainReport {
        let DrainTarget {
            app,
            layout,
            slot,
            unit,
            port,
            release,
            deadline,
        } = *target;
        if let Some(release) = release
            && let Ok(dir) = layout.release_dir(release)
            && let Err(reason) = self.install_slot_unit(app, layout, slot, &dir, port, deadline)
        {
            tracing::warn!(app = %app.name, %reason, "old unit kept with the previous limit");
        }
        let at_start = runtime.connections.established(port);
        let latest = AtomicU32::new(at_start.unwrap_or(0));
        let done = AtomicBool::new(false);
        let begun = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    if let Some(open) = runtime.connections.established(port) {
                        latest.store(open, Ordering::Release);
                    }
                    std::thread::sleep(next_sample_wait(begun.elapsed(), deadline));
                }
            });
            if let Err(error) = self.services.stop(unit) {
                tracing::warn!(app = %app.name, error = %error, "could not stop the old unit");
            }
            if let Err(error) = self.await_stopped_within(unit, deadline + STOP_GRACE) {
                tracing::warn!(app = %app.name, error = %error, "the old unit did not confirm that it stopped");
            }
            done.store(true, Ordering::Release);
        });
        let drained = begun.elapsed();
        let timed_out = drained >= deadline;
        DrainReport {
            deadline_ms: millis(deadline),
            connections_at_start: at_start,
            drained_ms: millis(drained),
            connections_cut: at_start.map(|_| {
                if timed_out {
                    latest.load(Ordering::Acquire)
                } else {
                    0
                }
            }),
        }
    }

    fn await_stopped_within(&self, unit: &str, within: Duration) -> Result<(), CoreError> {
        let deadline = Instant::now() + within;
        loop {
            let stopped = self.services.status(unit).map_or(true, |status| {
                !matches!(
                    crate::systemd::observed_from(&status),
                    hephaestus_api::ObservedState::Running
                        | hephaestus_api::ObservedState::Transitioning
                )
            });
            if stopped {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(CoreError::Unavailable(
                    tr("the unit did not stop in time", "a unit não parou a tempo").to_string(),
                ));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Para a unit do slot (sobra de um deploy interrompido também sai). Melhor esforço, com log:
    /// nada aqui pode derrubar o deploy. O arquivo da unit fica: o próximo ciclo o regrava.
    fn discard_slot(&self, app: &AppName, unit: &str) {
        if let Err(error) = self.services.stop(unit) {
            tracing::warn!(app = %app, error = %error, "could not stop the slot's unit");
        }
    }

    fn restore_links_logged(&self, layout: &AppLayout, undo: &super::install::SwitchUndo) {
        if let Err(error) = restore_links(layout, undo) {
            tracing::error!(error = %error, "could not restore the links after the failure");
        }
    }

    /// Grava o evento de uma etapa na linha do tempo. Uma falha aqui vira log: o deploy segue.
    fn record_stage(&self, app: &App, stage: &Stage, kind: EventKind, detail: String) {
        let at_ms = match now_ms(&self.clock) {
            Ok(at_ms) => at_ms,
            Err(error) => {
                tracing::warn!(app = %app.name, error = %error, "stage event without a clock");
                return;
            }
        };
        let event = NewEvent {
            app: app.name.clone(),
            kind,
            at_ms,
            actor: stage.actor.clone(),
            detail: Some(shorten(&detail)),
            audit_id: None,
            release: Some(stage.version.to_string()),
            dedup: format!("stage:{}:{}:{at_ms}", stage.version, kind.as_str()),
        };
        if let Err(error) = self.db.insert_event(&event) {
            tracing::warn!(app = %app.name, error = %error, "could not write the stage event");
        }
    }
}

/// O slot que sai do ar e o prazo que ele tem.
struct DrainTarget<'a> {
    app: &'a App,
    layout: &'a AppLayout,
    slot: Slot,
    unit: &'a str,
    port: u16,
    release: Option<&'a Version>,
    deadline: Duration,
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn count_text(count: Option<u32>) -> String {
    count.map_or_else(|| "?".to_string(), |count| count.to_string())
}

/// Espera até a próxima amostra de conexões: o passo normal, mas encurtado para que uma amostra
/// caia pouco antes do fim do prazo, que é o que `connections_cut` conta.
fn next_sample_wait(elapsed: Duration, deadline: Duration) -> Duration {
    let final_at = deadline.saturating_sub(FINAL_SAMPLE_MARGIN);
    match final_at.checked_sub(elapsed) {
        Some(left) if !left.is_zero() => POLL.min(left),
        _ => POLL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_sample_lands_just_before_the_deadline() {
        let deadline = Duration::from_secs(1);
        assert_eq!(next_sample_wait(Duration::ZERO, deadline), POLL);
        assert_eq!(
            next_sample_wait(Duration::from_millis(800), deadline),
            Duration::from_millis(100)
        );
        assert_eq!(next_sample_wait(Duration::from_millis(900), deadline), POLL);
    }
}
