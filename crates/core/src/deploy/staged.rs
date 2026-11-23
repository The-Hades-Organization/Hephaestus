//! Deploy azul/verde de um app de uma instância: a release nova sobe numa porta temporária, passa
//! na saúde e só então a rota do Caddy muda; a antiga é drenada e a nova volta para a porta oficial.
//! A decisão (qual estratégia, se cabe na memória) mora em `blue_green`; aqui só se executa.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hephaestus_api::{DeployOutcome, DesiredState, EventKind};

use super::blue_green::{Plan, PlanInput, plan};
use super::install::{point_links, read_undo, restore_links};
use super::ops::Activation;
use super::{AppDeployConfig, DeployRuntime};
use crate::app::{App, AppName, Version};
use crate::error::CoreError;
use crate::events::{NewEvent, shorten};
use crate::layout::AppLayout;
use crate::manager::{Manager, now_ms};
use crate::systemd::{candidate_unit_name, render_candidate_unit, unit_name};

/// Passo entre duas sondas da release nova depois da troca da rota.
const WATCH_POLL: Duration = Duration::from_secs(1);

/// Quem fez o deploy e qual versão, para os eventos de etapa.
pub(super) struct Stage {
    pub(super) version: Version,
    pub(super) actor: String,
}

/// Porta temporária reservada em memória; libera ao sair de escopo, com sucesso ou falha.
pub(crate) struct StagingPort {
    held: Arc<Mutex<HashSet<u16>>>,
    port: u16,
    /// A candidata segue de pé nesta porta: não liberar até o daemon reiniciar.
    kept: bool,
}

impl StagingPort {
    pub(crate) const fn port(&self) -> u16 {
        self.port
    }

    /// Mantém a porta reservada depois do deploy, porque a candidata continua servindo nela.
    fn keep(&mut self) {
        self.kept = true;
    }
}

impl Drop for StagingPort {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        self.held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.port);
    }
}

impl Manager {
    /// Reúne os fatos do app e pergunta ao planejador puro como este deploy deve ser feito.
    pub(super) fn plan_deploy(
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

    fn reserve_staging_port(&self) -> Result<StagingPort, CoreError> {
        let mut held = self
            .staging_ports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut used = self.db.used_ports()?;
        used.extend(held.iter().copied());
        let port = self.instance_limits.allocate_ports(&used, 1)?[0];
        held.insert(port);
        Ok(StagingPort {
            held: Arc::clone(&self.staging_ports),
            port,
            kept: false,
        })
    }

    /// Troca a release sem janela de erro: sobe a nova ao lado, confere a saúde, troca a rota,
    /// vigia, drena a antiga e leva a nova para a porta oficial. Falha antes da troca não muda
    /// nada para o usuário; falha depois dela devolve a rota para a antiga, ainda viva.
    pub(super) fn activate_blue_green(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        layout: &AppLayout,
        stage: &Stage,
    ) -> Result<Activation, CoreError> {
        let candidate = candidate_unit_name(&app.name);
        let release_dir = layout.release_dir(&stage.version)?;
        let mut staging = self.reserve_staging_port()?;
        self.discard_candidate(&app.name, &candidate);
        if let Err(reason) = self.start_candidate(
            runtime,
            config,
            app,
            layout,
            &release_dir,
            &candidate,
            &staging,
        ) {
            self.discard_candidate(&app.name, &candidate);
            return Ok(self.untouched(layout, reason));
        }
        self.record_stage(
            app,
            stage,
            EventKind::DeployStaged,
            format!(
                "subiu na porta temporária {} e passou na saúde",
                staging.port()
            ),
        );

        let undo = read_undo(layout);
        let previous = undo
            .old_current
            .as_ref()
            .filter(|old| **old != stage.version);
        if let Err(error) = point_links(layout, &stage.version, previous) {
            self.restore_links_logged(layout, &undo);
            self.discard_candidate(&app.name, &candidate);
            return Err(error);
        }
        if let Err(error) = self.sync_route_to(app, &[staging.port()]) {
            tracing::warn!(app = %app.name, error = %error, "o Caddy recusou a troca da rota");
            self.restore_links_logged(layout, &undo);
            self.discard_candidate(&app.name, &candidate);
            return Ok(self.untouched(layout, "o Caddy recusou a troca da rota".to_string()));
        }
        self.record_stage(
            app,
            stage,
            EventKind::DeploySwitched,
            "a rota passou para a release nova".to_string(),
        );

        if let Err(reason) = self.watch_candidate(
            runtime,
            config,
            &candidate,
            staging.port(),
            runtime.settings.switch_watch,
        ) {
            let activation = self.back_to_old(app, layout, &undo, &candidate, reason);
            self.keep_port_if_alive(&mut staging, &candidate);
            return Ok(activation);
        }

        let drain = runtime.settings.drain_for(config);
        std::thread::sleep(drain);
        let activation = self.fold_back(runtime, config, app, stage, &candidate, drain);
        self.keep_port_if_alive(&mut staging, &candidate);
        Ok(activation)
    }

    /// Candidata ainda ativa (a unit oficial ou a volta da rota falhou): a porta não pode ir
    /// para outro app ou instância.
    fn keep_port_if_alive(&self, staging: &mut StagingPort, candidate: &str) {
        let alive = self
            .services
            .status(candidate)
            .is_ok_and(|status| status.active_state == "active");
        if alive {
            staging.keep();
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
        }
    }

    /// A saúde da release nova caiu depois da troca: a rota volta para a antiga, ainda de pé.
    fn back_to_old(
        &self,
        app: &App,
        layout: &AppLayout,
        undo: &super::install::SwitchUndo,
        candidate: &str,
        reason: String,
    ) -> Activation {
        let restored = self.sync_route_to(app, &app.ports());
        self.restore_links_logged(layout, undo);
        let reason = match restored {
            Ok(()) => {
                self.discard_candidate(&app.name, candidate);
                reason
            }
            Err(error) => {
                // A rota segue na release nova: parar a candidata a deixaria sem resposta.
                tracing::error!(app = %app.name, error = %error, "não consegui devolver a rota à release anterior");
                format!("{reason}; a rota não voltou para a release anterior")
            }
        };
        Activation {
            outcome: DeployOutcome::RolledBack,
            current: undo.old_current.clone(),
            health_ok: false,
            reason: Some(reason),
            audit_rollback: true,
        }
    }

    /// Reinicia a unit oficial já na release nova, devolve a rota à porta oficial e para a
    /// candidata. Se algo falha aqui, a release nova continua servindo pela porta temporária.
    fn fold_back(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        stage: &Stage,
        candidate: &str,
        drain: Duration,
    ) -> Activation {
        let activated = |reason: Option<String>| Activation {
            outcome: DeployOutcome::Activated,
            current: Some(stage.version.clone()),
            health_ok: true,
            reason,
            audit_rollback: false,
        };
        let official = unit_name(&app.name);
        if let Err(reason) =
            self.restart_instance_and_check(runtime, config, app, &official, app.port)
        {
            return activated(Some(format!(
                "a release nova segue na porta temporária: a unit oficial não voltou ({reason})"
            )));
        }
        if let Err(error) = self.sync_route(app) {
            tracing::warn!(app = %app.name, error = %error, "não consegui devolver a rota à porta oficial");
            return activated(Some(
                "a release nova segue na porta temporária: o Caddy recusou a volta à porta oficial"
                    .to_string(),
            ));
        }
        std::thread::sleep(drain);
        self.discard_candidate(&app.name, candidate);
        self.record_stage(
            app,
            stage,
            EventKind::DeployDrained,
            format!(
                "a release antiga foi drenada ({}s) e parada",
                drain.as_secs()
            ),
        );
        activated(None)
    }

    #[allow(clippy::too_many_arguments)]
    fn start_candidate(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        layout: &AppLayout,
        release_dir: &Path,
        candidate: &str,
        staging: &StagingPort,
    ) -> Result<(), String> {
        let with_database = self.has_database(&app.name).map_err(|error| {
            tracing::warn!(app = %app.name, error = %error, "banco do app indisponível");
            "não consegui conferir o banco do app".to_string()
        })?;
        let contents =
            render_candidate_unit(app, layout, with_database, release_dir, staging.port());
        self.services.install_unit(candidate, &contents).map_err(|error| {
            tracing::warn!(app = %app.name, error = %error, "não consegui gravar a unit candidata");
            "não consegui gravar a unit candidata".to_string()
        })?;
        self.reset_failed(candidate);
        self.services.start(candidate).map_err(|error| {
            tracing::warn!(app = %app.name, error = %error, "a unit candidata não iniciou");
            "a unit candidata não iniciou".to_string()
        })?;
        if config.health_url.is_none() {
            self.await_port(staging.port())?;
        }
        self.await_healthy(runtime, config, candidate, Some(staging.port()))
    }

    /// Sonda a candidata a cada segundo durante `window`; uma falha já conta. Ao menos uma sonda.
    fn watch_candidate(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        candidate: &str,
        port: u16,
        window: Duration,
    ) -> Result<(), String> {
        let policy = runtime.settings.health_for(config);
        let deadline = Instant::now() + window;
        loop {
            self.probe_once(runtime, config, candidate, Some(port), policy.timeout)?;
            if Instant::now() >= deadline {
                return Ok(());
            }
            std::thread::sleep(WATCH_POLL);
        }
    }

    /// Para e remove a unit temporária; sobra de um deploy interrompido também sai. Melhor
    /// esforço, com log: nada aqui pode derrubar o deploy.
    fn discard_candidate(&self, app: &AppName, candidate: &str) {
        if let Err(error) = self.services.stop(candidate) {
            tracing::warn!(app = %app, error = %error, "não consegui parar a unit candidata");
        }
        if let Err(error) = self.services.remove_unit(candidate) {
            tracing::warn!(app = %app, error = %error, "não consegui remover a unit candidata");
        }
    }

    fn restore_links_logged(&self, layout: &AppLayout, undo: &super::install::SwitchUndo) {
        if let Err(error) = restore_links(layout, undo) {
            tracing::error!(error = %error, "não consegui restaurar os links depois da falha");
        }
    }

    /// Grava o evento de uma etapa na linha do tempo. Uma falha aqui vira log: o deploy segue.
    fn record_stage(&self, app: &App, stage: &Stage, kind: EventKind, detail: String) {
        let at_ms = match now_ms(&self.clock) {
            Ok(at_ms) => at_ms,
            Err(error) => {
                tracing::warn!(app = %app.name, error = %error, "evento de etapa sem relógio");
                return;
            }
        };
        let event = NewEvent {
            app: app.name.clone(),
            kind,
            at_ms,
            actor: Some(stage.actor.clone()),
            detail: Some(shorten(&detail)),
            audit_id: None,
            release: Some(stage.version.to_string()),
            dedup: format!("stage:{}:{}", stage.version, kind.as_str()),
        };
        if let Err(error) = self.db.insert_event(&event) {
            tracing::warn!(app = %app.name, error = %error, "não consegui gravar o evento de etapa");
        }
    }
}
