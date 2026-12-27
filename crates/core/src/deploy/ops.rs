//! Operações de deploy do `Manager`: listar, receber e ativar uma release, voltar para outra e
//! ligar domínios. Cada mutação decide o acesso antes de ler o corpo e termina na auditoria.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hephaestus_api::tr;
use hephaestus_api::{
    AppView, DeployOutcome, DeployReport, DeployStrategy, DesiredState, DomainRequest, DrainReport,
    ErrorCode, ObservedState, ReleaseList, ReleaseView, RollbackRequest,
};
use strig::Explanation;

use super::blue_green::Plan;
use super::elf::elf_arch;
use super::install::{
    ReleaseMeta, SwitchUndo, ensure_incoming_dir, install_release, point_links, previous_link,
    read_meta, read_undo, remove_release, restore_links, retention_victims,
};
use super::migrate::{CheckOutcome, MigrationRun};
use super::staged::Stage;
use super::upload::Received;
use super::{AppDeployConfig, AppGuard, DeployRuntime};
use crate::actor::Caller;
use crate::app::{App, AppName, Arch, Domain, Release, Sha256Hex, Version};
use crate::audit::Operation;
use crate::authz::{PERM_APP_DEPLOY, PERM_APP_MANAGE, PERM_APP_READ};
use crate::error::CoreError;
use crate::iso_utc;
use crate::layout::AppLayout;
use crate::manager::{Manager, now_ms, settle};
use crate::systemd::observed_from;

/// Teto de aliases por app: a rota do Caddy cresce com eles.
const MAX_ALIASES: usize = 8;
const PART_SUFFIX: &str = ".part";
const HEALTH_OK_RANGE: std::ops::RangeInclusive<u16> = 200..=299;
/// Teto da espera até a unit reiniciada ser outra instância, e o passo da checagem.
const NEW_INSTANCE_TIMEOUT: Duration = Duration::from_secs(30);
const NEW_INSTANCE_POLL: Duration = Duration::from_millis(100);
fn msg_migration_two_versions() -> &'static str {
    tr(
        "the migration ran with the old release still up: the schema has to serve both \
 versions (expand, then contract)",
        "a migração rodou com a release antiga ainda no ar: o esquema precisa servir às \
 duas versões (expandir, depois contrair)",
    )
}
fn msg_start_limit() -> &'static str {
    tr(
        "systemd refused to start the unit: too many restarts in a short time",
        "o systemd recusou iniciar a unit: reinícios demais num intervalo curto",
    )
}

/// Cabeçalhos do upload, ainda como texto.
pub struct ReleaseHeaders<'a> {
    pub version: &'a str,
    pub sha256: &'a str,
    pub arch: &'a str,
}

/// Upload autorizado e em andamento. Segura o trava da app até o fim; o arquivo parcial some se o
/// bilhete é largado sem ser concluído.
pub struct UploadTicket {
    pub(super) app: AppName,
    pub(super) version: Version,
    pub(super) sha256: Sha256Hex,
    pub(super) arch: Arch,
    pub(super) caller: Caller,
    pub(super) explanation: Explanation,
    pub(super) started: Instant,
    pub(super) temp_path: PathBuf,
    pub(super) max_bytes: u64,
    pub(super) _guard: AppGuard,
    /// De onde veio o artefato, quando não é upload (`source`, `repo`, `tag`): entra na auditoria.
    pub(super) source: Option<serde_json::Value>,
}

impl UploadTicket {
    pub fn temp_path(&self) -> &Path {
        &self.temp_path
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    fn params(&self) -> serde_json::Value {
        let mut params = serde_json::json!({
            "app": self.app.as_str(),
            "version": self.version.as_str(),
            "sha256": self.sha256.as_str(),
            "arch": self.arch.as_str(),
        });
        if let Some(source) = &self.source {
            params["source"] = source.clone();
        }
        params
    }
}

impl Drop for UploadTicket {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.temp_path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(app = %self.app, error = %error, "could not delete the partial upload");
        }
    }
}

/// Saída da ativação de uma release, antes de virar `DeployReport`.
pub(crate) struct Activation {
    pub(crate) outcome: DeployOutcome,
    pub(crate) current: Option<Version>,
    pub(crate) health_ok: bool,
    pub(crate) reason: Option<String>,
    /// Há volta automática a registrar na auditoria (só o reinício a faz; no azul/verde a
    /// release antiga nunca saiu do ar).
    pub(crate) audit_rollback: bool,
    /// Medidas da drenagem da release antiga (só no deploy sem downtime que ficou).
    pub(crate) drain: Option<DrainReport>,
}

/// Fatos do deploy que só aparecem durante a ativação e entram na auditoria e no relatório.
#[derive(Default)]
struct DeployExtras {
    migration_output: Option<String>,
    migration_check: Vec<String>,
    audit_rollback: bool,
    /// Etapas da troca de slot, para a auditoria.
    stages: Vec<String>,
}

impl Manager {
    pub fn list_releases(&self, caller: &Caller, name: &str) -> Result<ReleaseList, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        self.load_app(&name)?;
        let layout = self.apps_root.layout(&name)?;
        let current = layout.current_release();
        let releases = self
            .db
            .list_releases(&name)?
            .iter()
            .map(|release| release_view(&layout, &name, release, current.as_ref()))
            .collect();
        Ok(ReleaseList { releases })
    }

    /// Autoriza e valida o pedido antes de qualquer byte do corpo ser lido.
    pub fn begin_release(
        &self,
        caller: &Caller,
        name: &str,
        headers: &ReleaseHeaders<'_>,
    ) -> Result<UploadTicket, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_DEPLOY)?;
        let started = Instant::now();
        let prepared = self.prepare_upload(caller, &name, headers, &allowed.explanation, started);
        if let Err(error) = &prepared {
            let params = serde_json::json!({ "app": name.as_str() });
            let audit = self.record_operation(
                caller,
                &allowed.explanation,
                Operation::DeployRelease,
                params,
                started,
                Err(error.code()),
            );
            return settle(prepared, audit);
        }
        prepared
    }

    fn prepare_upload(
        &self,
        caller: &Caller,
        name: &AppName,
        headers: &ReleaseHeaders<'_>,
        explanation: &Explanation,
        started: Instant,
    ) -> Result<UploadTicket, CoreError> {
        let runtime = self.deploy_runtime()?;
        let version = Version::parse(headers.version)?;
        let sha256 = Sha256Hex::parse(headers.sha256)?;
        let arch = Arch::parse(headers.arch)?;
        if arch != runtime.settings.host_arch {
            return Err(CoreError::invalid(tr(
                "architecture different from this machine's",
                "arquitetura diferente da desta máquina",
            )));
        }
        self.load_app(name)?;
        let guard = runtime.locks.acquire_queued(name, runtime.settings.queue)?;
        let layout = self.apps_root.layout(name)?;
        if layout.release_dir(&version)?.exists() {
            return Err(CoreError::Conflict(
                tr("version already published", "versão já publicada").to_string(),
            ));
        }
        let incoming = ensure_incoming_dir(&layout)?;
        let temp_path = incoming.join(format!("{version}{PART_SUFFIX}"));
        Ok(UploadTicket {
            app: name.clone(),
            version,
            sha256,
            arch,
            caller: caller.clone(),
            explanation: explanation.clone(),
            started,
            temp_path,
            max_bytes: runtime.settings.max_release_bytes,
            _guard: guard,
            source: None,
        })
    }

    /// O corpo foi recusado antes do fim (teto, conexão caída): grava o fato e solta o bilhete.
    pub fn abort_release(&self, ticket: UploadTicket, code: ErrorCode) -> Result<(), CoreError> {
        self.record_operation(
            &ticket.caller,
            &ticket.explanation,
            Operation::DeployRelease,
            ticket.params(),
            ticket.started,
            Err(code),
        )
    }

    /// Confere, instala, migra, troca e verifica a saúde; volta sozinho se a release não sobe.
    pub fn finish_release(
        &self,
        ticket: UploadTicket,
        received: &Received,
    ) -> Result<DeployReport, CoreError> {
        let mut extras = DeployExtras::default();
        let outcome = self.activate_upload(&ticket, received, &mut extras);
        let mut params = ticket.params();
        params["size_bytes"] = received.size_bytes.into();
        if !extras.stages.is_empty() {
            params["stages"] = extras.stages.clone().into();
        }
        if let Ok(report) = &outcome {
            params["outcome"] = serde_json::to_value(report.outcome)?;
            params["health_ok"] = report.health_ok.into();
            params["reason"] = report.reason.clone().into();
            params["strategy"] = serde_json::to_value(report.strategy)?;
            params["notice"] = report.notice.clone().into();
            params["drain"] = serde_json::to_value(report.drain)?;
        }
        let audit = self.record_operation(
            &ticket.caller,
            &ticket.explanation,
            Operation::DeployRelease,
            params,
            ticket.started,
            outcome.as_ref().map(|_| ()).map_err(CoreError::code),
        );
        let report = settle(outcome, audit)?;
        if report.outcome == DeployOutcome::RolledBack && extras.audit_rollback {
            self.audit_auto_rollback(&ticket, &report)?;
        }
        Ok(DeployReport {
            migration_output: extras.migration_output,
            migration_check: extras.migration_check,
            ..report
        })
    }

    fn audit_auto_rollback(
        &self,
        ticket: &UploadTicket,
        report: &DeployReport,
    ) -> Result<(), CoreError> {
        let mut params = ticket.params();
        params["restored"] = report.current.clone().into();
        params["reason"] = report.reason.clone().into();
        self.record_operation(
            &ticket.caller,
            &ticket.explanation,
            Operation::DeployAutoRollback,
            params,
            Instant::now(),
            Ok(()),
        )
    }

    fn activate_upload(
        &self,
        ticket: &UploadTicket,
        received: &Received,
        extras: &mut DeployExtras,
    ) -> Result<DeployReport, CoreError> {
        if received.sha256 != ticket.sha256.as_str() {
            return Err(CoreError::invalid(tr(
                "the body's sha256 differs from the one given",
                "sha256 do corpo diverge do informado",
            )));
        }
        if elf_arch(&ticket.temp_path)? != ticket.arch {
            return Err(CoreError::invalid(tr(
                "the binary is not of the given architecture",
                "o binário não é da arquitetura informada",
            )));
        }
        let runtime = Arc::clone(self.deploy_runtime()?);
        let app = self.load_app(&ticket.app)?;
        let layout = self.apps_root.layout(&app.name)?;
        let release = self.install_new_release(ticket, received, &layout)?;
        let config = self.deploy_config(&app.name)?;
        self.migrate_or_remove(&runtime, &config, &app, &layout, &release, extras)?;
        let plan = self.plan_deploy(&runtime, &config, &app, &layout)?;
        let mut notice = None;
        let mut migration_warning = None;
        let activation = match &plan {
            Plan::BlueGreen => {
                let stage = Stage {
                    version: release.version.clone(),
                    actor: Some(ticket.caller.actor.to_string()),
                    move_current: true,
                };
                let (activation, trail) =
                    self.switch_slot(&runtime, &config, &app, &layout, &stage)?;
                extras.stages = trail.into_lines();
                if config.migrate.is_some() && activation.outcome == DeployOutcome::Activated {
                    migration_warning = Some(msg_migration_two_versions().to_string());
                }
                activation
            }
            Plan::Restart { notice: text } => {
                notice.clone_from(text);
                self.activate(&runtime, &config, &app, &layout, &release.version)?
            }
        };
        extras.audit_rollback = activation.audit_rollback;
        if activation.outcome == DeployOutcome::Activated {
            self.apply_retention(&runtime, &layout, &app.name);
        }
        Ok(DeployReport {
            outcome: activation.outcome,
            release: release_view(&layout, &app.name, &release, activation.current.as_ref()),
            current: activation.current.map(|version| version.to_string()),
            health_ok: activation.health_ok,
            reason: activation.reason,
            migration_output: None,
            migration_check: Vec::new(),
            strategy: Some(plan.strategy()),
            notice,
            drain: activation.drain,
            migration_warning,
        })
    }

    fn install_new_release(
        &self,
        ticket: &UploadTicket,
        received: &Received,
        layout: &AppLayout,
    ) -> Result<Release, CoreError> {
        let meta = ReleaseMeta {
            size_bytes: received.size_bytes,
            published_by: Some(ticket.caller.actor.to_string()),
        };
        install_release(
            layout,
            &ticket.app,
            &ticket.version,
            &ticket.temp_path,
            &meta,
        )?;
        let release = Release {
            version: ticket.version.clone(),
            sha256: ticket.sha256.clone(),
            arch: ticket.arch,
            created_at_ms: now_ms(&self.clock)?,
        };
        if let Err(error) = self.db.insert_release(&ticket.app, &release) {
            self.discard_release(layout, &ticket.app, &release.version);
            return Err(error);
        }
        Ok(release)
    }

    /// Roda o comando de migração da app, se houver. Falhou: a release nova não fica instalada.
    fn migrate_or_remove(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        layout: &AppLayout,
        release: &Release,
        extras: &mut DeployExtras,
    ) -> Result<(), CoreError> {
        let Some(argv) = &config.migrate else {
            return Ok(());
        };
        let run_as = match self.app_credentials(app) {
            Ok(ids) => ids,
            Err(error) => {
                self.discard_release(layout, &app.name, &release.version);
                return Err(error);
            }
        };
        let run = MigrationRun {
            argv: argv.clone(),
            release_dir: layout.release_dir(&release.version)?,
            env_file: layout.env_file.clone(),
            port: app.port,
            timeout: runtime.settings.migration_timeout_for(config),
            run_as,
            lock_timeout: runtime.settings.migration_lock_timeout_for(config),
        };
        match check_migration(runtime, config, app, &run) {
            Ok(findings) => extras.migration_check = findings,
            Err(error) => {
                self.discard_release(layout, &app.name, &release.version);
                return Err(error);
            }
        }
        let report = match runtime.migrations.run(&run) {
            Ok(report) => report,
            Err(error) => {
                self.discard_release(layout, &app.name, &release.version);
                return Err(error);
            }
        };
        if !report.success {
            // A saída não entra na trilha, que todo `leitor` lê e que não pode ser corrigida depois.
            // Sem release não há relatório de deploy: ela só existe no log do daemon.
            tracing::warn!(app = %app.name, output = %report.output, "the migration failed");
            self.discard_release(layout, &app.name, &release.version);
            let reason = report.reason.as_deref().unwrap_or(tr("failed", "falhou"));
            return Err(CoreError::Conflict(tr!(
                "migration: {reason}",
                "migração {reason}"
            )));
        }
        extras.migration_output = (!report.output.is_empty()).then_some(report.output);
        Ok(())
    }

    fn discard_release(&self, layout: &AppLayout, app: &AppName, version: &Version) {
        if let Err(error) = remove_release(layout, &self.db, app, version) {
            tracing::error!(app = %app, version = %version, error = %error, "could not remove the discarded release");
        }
    }

    /// Troca os links, reinicia e confere a saúde. Falhou: restaura os links e reinicia.
    fn activate(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        layout: &AppLayout,
        version: &Version,
    ) -> Result<Activation, CoreError> {
        let undo = read_undo(layout);
        let previous = undo.old_current.as_ref().filter(|old| *old != version);
        if let Err(error) = point_links(layout, version, previous) {
            self.restore_after_failure(layout, &undo);
            return Err(error);
        }
        let failure = match self.restart_and_check(runtime, config, app) {
            Ok(()) => {
                return Ok(Activation {
                    outcome: DeployOutcome::Activated,
                    current: Some(version.clone()),
                    health_ok: true,
                    reason: None,
                    audit_rollback: false,
                    drain: None,
                });
            }
            Err(reason) => reason,
        };
        self.roll_back_automatically(app, layout, &undo, failure)
    }

    fn roll_back_automatically(
        &self,
        app: &App,
        layout: &AppLayout,
        undo: &SwitchUndo,
        reason: String,
    ) -> Result<Activation, CoreError> {
        restore_links(layout, undo)?;
        let current = undo.old_current.clone();
        if current.is_some() {
            for (unit, port) in self.instance_targets(app) {
                self.reset_failed(&unit);
                let entered_before = self.services.details(&unit).active_since_ms;
                self.services.restart(&unit)?;
                let ready = self
                    .await_new_instance(&unit, entered_before)
                    .and_then(|()| self.await_port(port));
                if let Err(reason) = ready {
                    tracing::warn!(app = %app.name, %unit, %reason, "previous release without confirmation of the restart");
                }
            }
        } else {
            for (unit, _) in self.instance_targets(app) {
                self.services.stop(&unit)?;
                self.sync_boot(&unit, DesiredState::Stopped)?;
            }
            self.set_desired_state(&app.name, DesiredState::Stopped)?;
        }
        Ok(Activation {
            outcome: DeployOutcome::RolledBack,
            current,
            health_ok: false,
            reason: Some(reason),
            audit_rollback: true,
            drain: None,
        })
    }

    fn restore_after_failure(&self, layout: &AppLayout, undo: &SwitchUndo) {
        if let Err(error) = restore_links(layout, undo) {
            tracing::error!(error = %error, "could not restore the links after the failure");
        }
    }

    fn set_desired_state(&self, name: &AppName, desired: DesiredState) -> Result<(), CoreError> {
        if self.db.set_desired(name, desired)? {
            Ok(())
        } else {
            Err(CoreError::NotFound)
        }
    }

    /// Reinicia as instâncias uma de cada vez e espera a saúde de cada uma antes de passar à
    /// próxima, para o balanceador nunca ficar sem instância boa. O erro é o motivo, sem detalhe
    /// interno.
    fn restart_and_check(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
    ) -> Result<(), String> {
        self.repin_active_unit(runtime, app)?;
        for (unit, port) in self.instance_targets(app) {
            self.restart_instance_and_check(runtime, config, app, &unit, port)?;
        }
        self.db
            .set_desired(&app.name, DesiredState::Running)
            .map_err(|error| {
                tracing::warn!(app = %app.name, error = %error, "could not write the desired state");
                tr("could not write the desired state", "não consegui gravar o estado desejado").to_string()
            })?;
        Ok(())
    }

    /// Depois de uma troca de slot a unit ativa roda `releases/<v>` fixa, não o link `current`.
    /// O reinício simples troca só o link: sem refazer a unit, ele subiria o binário antigo.
    fn repin_active_unit(&self, runtime: &DeployRuntime, app: &App) -> Result<(), String> {
        let slots_used = self.db.standby_port(&app.name).map_err(|error| {
            tracing::warn!(app = %app.name, error = %error, "could not read the app's slots");
            tr(
                "could not read the app's slots",
                "não consegui ler os slots do app",
            )
            .to_string()
        })?;
        if slots_used.is_none() {
            return Ok(());
        }
        let layout = self.apps_root.layout(&app.name).map_err(|error| {
            tracing::warn!(app = %app.name, error = %error, "app layout unavailable");
            tr("app layout unavailable", "layout do app indisponível").to_string()
        })?;
        let Some(current) = layout.current_release() else {
            return Ok(());
        };
        let dir = layout.release_dir(&current).map_err(|_| {
            tr("current release unavailable", "release atual indisponível").to_string()
        })?;
        self.install_slot_unit(
            app,
            &layout,
            app.active_slot,
            &dir,
            app.port,
            runtime.settings.drain,
        )
    }

    pub(super) fn restart_instance_and_check(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        app: &App,
        unit: &str,
        port: u16,
    ) -> Result<(), String> {
        self.reset_failed(unit);
        let entered_before = self.services.details(unit).active_since_ms;
        self.sync_boot(unit, DesiredState::Running)
            .map_err(|error| {
                tracing::warn!(app = %app.name, %unit, error = %error, "could not enable the unit at boot");
                tr("could not enable the unit at boot", "não consegui habilitar a unit no boot").to_string()
            })?;
        self.services.restart(unit).map_err(|error| {
            tracing::warn!(app = %app.name, %unit, error = %error, "restart failed during the deploy");
            tr("the unit failed to restart", "o reinício da unit falhou").to_string()
        })?;
        self.await_new_instance(unit, entered_before)?;
        if config.health_url.is_none() {
            self.await_port(port)?;
        }
        let health_port = (port != app.port).then_some(port);
        self.await_healthy(runtime, config, unit, health_port)
    }

    /// `RestartUnit` volta assim que o job entra na fila: até o processo antigo terminar, a unit
    /// ainda está `active` e a porta ainda responde com a release velha. A instância nova é a que
    /// entrou em `active` depois de `entered_before` (`ActiveEnterTimestamp`). Sem esse dado
    /// (supervisor que não o informa) não há o que esperar.
    pub(crate) fn await_new_instance(
        &self,
        unit: &str,
        entered_before: Option<i64>,
    ) -> Result<(), String> {
        let Some(before) = entered_before else {
            return Ok(());
        };
        let deadline = Instant::now() + NEW_INSTANCE_TIMEOUT;
        loop {
            let details = self.services.details(unit);
            if details.start_limit_hit {
                return Err(msg_start_limit().to_string());
            }
            let entered = details.active_since_ms;
            let active = matches!(
                self.services.status(unit),
                Ok(status) if observed_from(&status) == ObservedState::Running
            );
            if active && entered.is_some_and(|at| at > before) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(tr(
                    "the unit did not switch processes in time",
                    "a unit não trocou de processo a tempo",
                )
                .to_string());
            }
            std::thread::sleep(NEW_INSTANCE_POLL);
        }
    }

    pub(crate) fn await_healthy(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        unit: &str,
        health_port: Option<u16>,
    ) -> Result<(), String> {
        let policy = runtime.settings.health_for(config);
        let mut last = String::from(tr("no health attempts", "sem tentativas de saúde"));
        for attempt in 0..policy.attempts.max(1) {
            if attempt > 0 {
                std::thread::sleep(policy.interval);
            }
            match self.probe_once(runtime, config, unit, health_port, policy.timeout) {
                Ok(()) => return Ok(()),
                Err(reason) => last = reason,
            }
        }
        Err(last)
    }

    pub(super) fn probe_once(
        &self,
        runtime: &DeployRuntime,
        config: &AppDeployConfig,
        unit: &str,
        health_port: Option<u16>,
        timeout: Duration,
    ) -> Result<(), String> {
        if let Some(url) = &config.health_url {
            let url = health_port.map_or_else(|| url.clone(), |port| url.with_port(port));
            return match runtime.probe.get(&url, timeout) {
                Ok(status) if HEALTH_OK_RANGE.contains(&status) => Ok(()),
                Ok(status) => Err(tr!(
                    "the health check answered status {status}",
                    "a saúde respondeu o status {status}"
                )),
                Err(reason) => Err(reason),
            };
        }
        match self.services.status(unit) {
            Ok(status) if observed_from(&status) == ObservedState::Running => Ok(()),
            Ok(_) => {
                Err(tr("the unit did not become active", "a unit não ficou ativa").to_string())
            }
            Err(error) => {
                tracing::warn!(%unit, error = %error, "unit state unavailable");
                Err(tr("unit state unavailable", "estado da unit indisponível").to_string())
            }
        }
    }

    /// Mantém as últimas N releases; nunca apaga a atual nem a anterior.
    fn apply_retention(&self, runtime: &DeployRuntime, layout: &AppLayout, app: &AppName) {
        let releases = match self.db.list_releases(app) {
            Ok(releases) => releases,
            Err(error) => {
                tracing::warn!(app = %app, error = %error, "retention skipped: list unavailable");
                return;
            }
        };
        let newest_first: Vec<Version> = releases.into_iter().map(|r| r.version).collect();
        let current = layout.current_release();
        let previous = super::install::read_release_link(layout, &previous_link(layout));
        let protected: Vec<&Version> = current.iter().chain(previous.iter()).collect();
        for version in
            retention_victims(&newest_first, runtime.settings.retain_releases, &protected)
        {
            self.discard_release(layout, app, &version);
        }
    }

    /// Volta para a release pedida (ou a anterior, se `release` é nulo).
    pub fn rollback_release(
        &self,
        caller: &Caller,
        name: &str,
        request: &RollbackRequest,
    ) -> Result<DeployReport, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_DEPLOY)?;
        let started = Instant::now();
        let mut params = serde_json::json!({
            "app": name.as_str(),
            "requested": request.release,
        });
        let outcome = self.switch_back(caller, &name, request, &mut params);
        let audit = self.record_operation(
            caller,
            &allowed.explanation,
            Operation::DeployRollback,
            params,
            started,
            outcome.as_ref().map(|_| ()).map_err(CoreError::code),
        );
        settle(outcome, audit)
    }

    fn switch_back(
        &self,
        caller: &Caller,
        name: &AppName,
        request: &RollbackRequest,
        params: &mut serde_json::Value,
    ) -> Result<DeployReport, CoreError> {
        let runtime = Arc::clone(self.deploy_runtime()?);
        let _guard = runtime.locks.acquire_queued(name, runtime.settings.queue)?;
        let app = self.load_app(name)?;
        let layout = self.apps_root.layout(name)?;
        let undo = read_undo(&layout);
        let target = match &request.release {
            Some(text) => Version::parse(text)?,
            None => undo.old_previous.clone().ok_or_else(|| {
                CoreError::Conflict(
                    tr("there is no previous release", "não há release anterior").to_string(),
                )
            })?,
        };
        if undo.old_current.as_ref() == Some(&target) {
            return Err(CoreError::Conflict(
                tr(
                    "that release is already the current one",
                    "essa release já é a atual",
                )
                .to_string(),
            ));
        }
        let release = self
            .db
            .list_releases(name)?
            .into_iter()
            .find(|release| release.version == target)
            .ok_or(CoreError::NotFound)?;
        params["from"] = undo.old_current.as_ref().map(ToString::to_string).into();
        params["to"] = target.as_str().into();
        let config = self.deploy_config(name)?;
        if self.plan_deploy(&runtime, &config, &app, &layout)? == Plan::BlueGreen {
            let stage = Stage {
                version: target.clone(),
                actor: Some(caller.actor.to_string()),
                move_current: true,
            };
            let (activation, trail) = self.switch_slot(&runtime, &config, &app, &layout, &stage)?;
            params["stages"] = trail.into_lines().into();
            return Ok(DeployReport {
                outcome: activation.outcome,
                release: release_view(&layout, name, &release, activation.current.as_ref()),
                current: activation.current.map(|version| version.to_string()),
                health_ok: activation.health_ok,
                reason: activation.reason,
                migration_output: None,
                migration_check: Vec::new(),
                strategy: Some(DeployStrategy::BlueGreen),
                notice: None,
                drain: activation.drain,
                migration_warning: None,
            });
        }
        point_links(&layout, &target, undo.old_current.as_ref())?;
        let health = self.restart_and_check(&runtime, &config, &app);
        Ok(DeployReport {
            outcome: DeployOutcome::Activated,
            release: release_view(&layout, name, &release, Some(&target)),
            current: Some(target.to_string()),
            health_ok: health.is_ok(),
            reason: health.err(),
            migration_output: None,
            migration_check: Vec::new(),
            strategy: Some(DeployStrategy::Restart),
            notice: None,
            drain: None,
            migration_warning: None,
        })
    }

    /// Liga um domínio à app: grava no banco e cria a rota no Caddy; se o Caddy recusa, desfaz.
    pub fn set_domain(
        &self,
        caller: &Caller,
        name: &str,
        request: &DomainRequest,
    ) -> Result<AppView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let params = serde_json::json!({ "app": name.as_str(), "domain": request.domain });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DomainSet,
            params,
            || {
                let domain = Domain::parse(&request.domain)?;
                self.change_domain(&name, Some(&domain))
            },
        )?;
        Ok(self.view(&self.load_app(&name)?))
    }

    pub fn clear_domain(&self, caller: &Caller, name: &str) -> Result<AppView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let params = serde_json::json!({ "app": name.as_str() });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DomainClear,
            params,
            || self.change_domain(&name, None),
        )?;
        Ok(self.view(&self.load_app(&name)?))
    }

    /// Acrescenta um alias (outro host para o mesmo app). Exige o domínio principal; repetir um
    /// alias que já existe não muda nada.
    pub fn add_alias(
        &self,
        caller: &Caller,
        name: &str,
        request: &DomainRequest,
    ) -> Result<AppView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let params = serde_json::json!({ "app": name.as_str(), "domain": request.domain });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DomainAliasAdd,
            params,
            || {
                let alias = Domain::parse(&request.domain)?;
                let app = self.load_app(&name)?;
                let Some(primary) = app.domain.clone() else {
                    return Err(CoreError::Conflict(
                        tr(
                            "set the primary domain before adding an alias",
                            "defina o domínio principal antes de acrescentar um alias",
                        )
                        .to_string(),
                    ));
                };
                if alias == primary {
                    return Err(CoreError::invalid(tr(
                        "the alias is the primary domain itself",
                        "o alias é o próprio domínio principal",
                    )));
                }
                if app.aliases.contains(&alias) {
                    return Ok(());
                }
                if app.aliases.len() >= MAX_ALIASES {
                    return Err(CoreError::invalid(tr(
                        "too many aliases for this app",
                        "alias demais para este app",
                    )));
                }
                let mut aliases = app.aliases.clone();
                aliases.push(alias);
                self.change_hosts(&app, Some(primary), aliases)
            },
        )?;
        Ok(self.view(&self.load_app(&name)?))
    }

    /// Remove um alias; o que não existe não é erro.
    pub fn remove_alias(
        &self,
        caller: &Caller,
        name: &str,
        host: &str,
    ) -> Result<AppView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let params = serde_json::json!({ "app": name.as_str(), "domain": host });
        self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::DomainAliasRemove,
            params,
            || {
                let alias = Domain::parse(host)?;
                let app = self.load_app(&name)?;
                if !app.aliases.contains(&alias) {
                    return Ok(());
                }
                let aliases = app
                    .aliases
                    .iter()
                    .filter(|a| **a != alias)
                    .cloned()
                    .collect();
                self.change_hosts(&app, app.domain.clone(), aliases)
            },
        )?;
        Ok(self.view(&self.load_app(&name)?))
    }

    /// Troca o principal e mantém os aliases; `None` remove o principal e os aliases junto.
    fn change_domain(&self, name: &AppName, domain: Option<&Domain>) -> Result<(), CoreError> {
        let app = self.load_app(name)?;
        let aliases = match domain {
            Some(domain) => app
                .aliases
                .iter()
                .filter(|alias| *alias != domain)
                .cloned()
                .collect(),
            None => Vec::new(),
        };
        self.change_hosts(&app, domain.cloned(), aliases)
    }

    /// Grava os hosts no banco e refaz a rota no Caddy; se o Caddy recusa, desfaz o banco.
    fn change_hosts(
        &self,
        app: &App,
        primary: Option<Domain>,
        aliases: Vec<Domain>,
    ) -> Result<(), CoreError> {
        let runtime = self.deploy_runtime()?;
        let caddy = runtime.caddy.as_ref().ok_or_else(|| {
            CoreError::Unavailable(
                tr("Caddy is not configured", "Caddy não configurado").to_string(),
            )
        })?;
        for host in primary.iter().chain(&aliases) {
            if self.db.host_taken_by_other(&app.name, host)? {
                return Err(CoreError::Conflict(
                    tr(
                        "domain already used by another app",
                        "domínio já usado por outra app",
                    )
                    .to_string(),
                ));
            }
        }
        let now = now_ms(&self.clock)?;
        let saved_headers = self.db.list_headers(&app.name)?;
        self.db
            .replace_hosts(&app.name, primary.as_ref(), &aliases, now)?;
        let applied = match &primary {
            Some(primary) => {
                let hosts: Vec<Domain> = std::iter::once(primary.clone()).chain(aliases).collect();
                self.db.list_headers(&app.name).and_then(|headers| {
                    caddy.set_route(&app.name, &hosts, &self.upstreams_of(app), &headers)
                })
            }
            None => caddy.remove_route(&app.name),
        };
        if let Err(error) = applied {
            // Desfazer devolve também os cabeçalhos que a troca de hosts podou.
            let revert = self
                .db
                .replace_hosts(&app.name, app.domain.as_ref(), &app.aliases, now)
                .and_then(|()| self.db.replace_headers(&app.name, &saved_headers, now));
            if let Err(revert) = revert {
                tracing::error!(app = %app.name, error = %revert, "could not undo the domain");
            }
            return Err(error);
        }
        Ok(())
    }
}

/// What Eugene says about the pending SQL. In `block`, a finding refuses the deploy, and so does a
/// check that could not run: silence would read as approval.
fn check_migration(
    runtime: &DeployRuntime,
    config: &AppDeployConfig,
    app: &App,
    run: &MigrationRun,
) -> Result<Vec<String>, CoreError> {
    let Some(lint) = &config.migration_lint else {
        return Ok(Vec::new());
    };
    match runtime.migrations.check(run, &lint.check) {
        CheckOutcome::Checked(findings) => {
            if findings.is_empty() {
                return Ok(findings);
            }
            if !lint.block {
                // A webhook deploy has nobody to read the report.
                tracing::warn!(app = %app.name, ?findings, "the migration check found something");
                return Ok(findings);
            }
            tracing::warn!(app = %app.name, ?findings, "the migration check refused the deploy");
            Err(CoreError::Conflict(tr!(
                "the migration check refused the deploy: {}",
                "a checagem da migração recusou o deploy: {}",
                findings.join("; ")
            )))
        }
        CheckOutcome::Failed(reason) => {
            tracing::warn!(app = %app.name, %reason, "the migration was not checked");
            let text = tr!(
                "the migration was not checked: {reason}",
                "a migração não foi checada: {reason}"
            );
            if lint.block {
                Err(CoreError::Conflict(text))
            } else {
                Ok(vec![text])
            }
        }
    }
}

fn release_view(
    layout: &AppLayout,
    app: &AppName,
    release: &Release,
    current: Option<&Version>,
) -> ReleaseView {
    let meta = read_meta(layout, app, &release.version);
    ReleaseView {
        version: release.version.to_string(),
        sha256: release.sha256.to_string(),
        arch: release.arch.as_str().to_string(),
        size_bytes: meta.size_bytes,
        created_at: iso_utc(release.created_at_ms),
        published_by: meta.published_by,
        current: current == Some(&release.version),
    }
}
