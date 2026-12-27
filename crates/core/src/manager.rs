//! Fachada que o daemon chama. Toda operação decide o acesso no servidor, antes de carregar o
//! recurso, e toda mutação termina na trilha de auditoria. Síncrona: o daemon a chama em
//! `spawn_blocking`.

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hephaestus_api::tr;
use hephaestus_api::{
    AppView, AuditPage, ControlAction, CreateAppRequest, DesiredState, ErrorCode, GrantChange,
    GrantList, ObservedState, VerifyReport, WhoAmI,
};
use strig::{Auditor, Effect, Explanation};

use crate::actor::{Actor, Caller};
use crate::app::{App, AppName, LinuxUser, NewApp, Slot};
use crate::audit::{self, Operation, OperationReport, access_meta};
use crate::authz::{
    Access, Authz, PERM_APP_CREATE, PERM_APP_MANAGE, PERM_APP_READ, PERM_AUDIT_READ,
    PERM_AUDIT_VERIFY, PERM_GRANTS_MANAGE, PERM_GRANTS_READ, PERM_SYSTEM_READ, app_resource,
    audit_resource, override_decision, system_resource,
};
use crate::daemon_metrics::DaemonInfo;
use crate::deploy::DeployRuntime;
use crate::env_history::EnvHistory;
use crate::error::CoreError;
use crate::host::UserProvisioner;
use crate::iso_utc;
use crate::layout::AppsRoot;
use crate::layout::{FILES_DIR_NAME, LOGS_DIR_NAME};
use crate::logs::{self, JournalctlSource, LogSource};
use crate::postgres::service::PostgresService;
use crate::store::Db;
use crate::systemd::{
    DEFAULT_STOP_TIMEOUT_SECS, ServiceManager, SlotUnit, app_instance_unit, observed_from,
    render_slot_unit, render_template_unit, render_unit, template_unit_name, unit_name,
};
use crate::{Clock, authz};

/// Override nomeado da decisão de acesso da reconciliação no start: o ator `system` não tem papel.
const RECONCILE_OVERRIDE: &str = "hephaestus-reconcile";

mod declarative;
mod deploy_options;
mod domains;
mod events;
mod headers;
mod instances;
mod limits;
#[path = "postgres/ops.rs"]
mod postgres_ops;
mod strategy;
pub use events::EventsQuery;
mod refusal;
mod remove;

/// Dependências do `Manager`: tudo que toca o mundo entra por aqui.
pub struct ManagerDeps {
    pub db: Db,
    pub clock: Clock,
    pub apps_root: AppsRoot,
    pub services: Arc<dyn ServiceManager>,
    pub users: Arc<dyn UserProvisioner>,
    /// Portas que um app não pode usar (a do próprio daemon).
    pub reserved_ports: Vec<u16>,
}

const PORT_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const PORT_POLL: Duration = Duration::from_millis(100);

/// Unidades de apoio mostradas na faixa de saúde: rótulo e nome da unit.
const HOST_UNITS: [(&str, &str); 2] = [
    ("Caddy", "caddy.service"),
    ("Postgres", "postgresql.service"),
];

pub struct Manager {
    pub(crate) db: Db,
    pub(crate) clock: Clock,
    pub(crate) apps_root: AppsRoot,
    pub(crate) services: Arc<dyn ServiceManager>,
    users: Arc<dyn UserProvisioner>,
    /// Uma criação de app por vez: conferir a conta Linux e criá-la não pode se intercalar.
    creating: std::sync::Mutex<()>,
    reserved_ports: Vec<u16>,
    pub(crate) logs: Arc<dyn LogSource>,
    pub(crate) log_read_timeout: Duration,
    /// Teto da espera pela porta do app depois de `restart` ou deploy; zero desliga a espera.
    pub(crate) port_wait: Duration,
    pub(crate) authz: Authz,
    pub(crate) auditor: Arc<Auditor>,
    pub(crate) deploy: Option<Arc<DeployRuntime>>,
    postgres: Option<Arc<PostgresService>>,
    pub(crate) env_history: Option<Arc<EnvHistory>>,
    /// Quanto tempo o histórico de disponibilidade vale (incidentes lidos das transições).
    availability_retention: Duration,
    /// Quem é este daemon: versão, pid e instante da subida.
    daemon_info: DaemonInfo,
    pub(crate) instance_limits: crate::instances::InstanceLimits,
    /// Portas temporárias do deploy azul/verde em uso agora; fora do banco porque só existem durante
    /// o deploy.
    pub(crate) staging_ports: Arc<Mutex<HashSet<u16>>>,
    /// Certificate checks in progress.
    certificate_checks: std::sync::atomic::AtomicUsize,
}

/// O que acontece com quem não passa na checagem.
#[derive(Clone, Copy)]
pub(crate) enum OnDeny {
    /// 403: o recurso existe para quem o enxerga, mas a ação não é permitida.
    Forbidden,
    /// 404: quem não enxerga o recurso não sabe se ele existe.
    Hidden,
}

pub(crate) struct Allowed {
    pub(crate) access: Access,
    pub(crate) explanation: Explanation,
}

impl Manager {
    /// Monta o auditor e a autorização e roda o bootstrap (grants iniciais e admin local).
    pub fn new(deps: ManagerDeps) -> Result<Self, CoreError> {
        let auditor = Arc::new(audit::new_auditor(&deps.db, &deps.clock)?);
        let authz = Authz::new(
            deps.db.clone(),
            Arc::clone(&auditor),
            Arc::clone(&deps.clock),
        )?;
        authz.bootstrap()?;
        let deps_clock = Arc::clone(&deps.clock);
        Ok(Self {
            db: deps.db,
            clock: deps.clock,
            apps_root: deps.apps_root,
            services: deps.services,
            users: deps.users,
            creating: std::sync::Mutex::default(),
            reserved_ports: deps.reserved_ports,
            logs: Arc::new(JournalctlSource::default()),
            log_read_timeout: Duration::from_secs(logs::DEFAULT_READ_TIMEOUT_SECS),
            port_wait: Duration::ZERO,
            authz,
            auditor,
            deploy: None,
            postgres: None,
            env_history: None,
            availability_retention: Duration::from_secs(
                crate::availability::DEFAULT_RETENTION_DAYS * 86_400,
            ),
            instance_limits: crate::instances::InstanceLimits::default(),
            staging_ports: Arc::default(),
            certificate_checks: std::sync::atomic::AtomicUsize::default(),
            daemon_info: DaemonInfo {
                version: env!("CARGO_PKG_VERSION").to_string(),
                pid: std::process::id(),
                started_at_ms: now_ms(&deps_clock)?,
            },
        })
    }

    /// Liga o ciclo de deploy. Sem isto, as operações de deploy e de domínio respondem indisponível.
    #[must_use]
    pub fn with_deploy(mut self, runtime: Arc<DeployRuntime>) -> Self {
        self.deploy = Some(runtime);
        self
    }

    /// Liga o histórico de versões do env. Sem isto, as mudanças de env seguem sem versão e as
    /// operações de histórico respondem conflito.
    #[must_use]
    pub fn with_env_history(mut self, history: Arc<EnvHistory>) -> Self {
        self.env_history = Some(history);
        self
    }

    /// Teto de instâncias, faixa de portas e teto de memória total para `scale`.
    #[must_use]
    pub fn with_instance_limits(mut self, limits: crate::instances::InstanceLimits) -> Self {
        self.instance_limits = limits;
        self
    }

    /// Retenção do histórico de disponibilidade, a mesma que o daemon usa para podar.
    #[must_use]
    pub const fn with_availability_retention(mut self, retention: Duration) -> Self {
        self.availability_retention = retention;
        self
    }

    /// Quanto esperar a porta do app aceitar conexão depois de `restart` ou deploy sem `health_url`.
    /// A unit fica `active` antes de o app abrir a porta; sem a espera, quem chega logo recebe recusa.
    #[must_use]
    pub const fn with_port_wait(mut self, timeout: Duration) -> Self {
        self.port_wait = timeout;
        self
    }

    /// Espera a porta do app aceitar conexão TCP em 127.0.0.1, até `port_wait`.
    pub(crate) fn await_port(&self, port: u16) -> Result<(), String> {
        if self.port_wait.is_zero() {
            return Ok(());
        }
        let deadline = Instant::now() + self.port_wait;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        loop {
            if TcpStream::connect_timeout(&addr, PORT_CONNECT_TIMEOUT).is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(tr(
                    "the app did not open its port in time",
                    "o app não abriu a porta a tempo",
                )
                .to_string());
            }
            std::thread::sleep(PORT_POLL);
        }
    }

    /// Limpa `failed` e o contador de limite de inicialização antes de o Hephaestus iniciar a unit.
    /// Melhor esforço: se falhar, o início que vem a seguir mostra o erro de verdade.
    pub(crate) fn reset_failed(&self, unit: &str) {
        if let Err(error) = self.services.reset_failed(unit) {
            tracing::warn!(%unit, %error, "could not clear the unit's failed state");
        }
    }

    /// Reinicia a unit e espera a instância nova e a porta do app, com o mesmo teto de `restart`
    /// e de deploy. Limite de inicialização do systemd vira erro próprio, nunca prazo estourado.
    pub(crate) fn restart_and_wait(&self, unit: &str, port: u16) -> Result<(), CoreError> {
        self.reset_failed(unit);
        let entered_before = self.services.details(unit).active_since_ms;
        self.services.restart(unit)?;
        self.await_new_instance(unit, entered_before)
            .and_then(|()| self.await_port(port))
            .map_err(|reason| {
                if self.services.details(unit).start_limit_hit {
                    CoreError::StartLimitHit
                } else {
                    CoreError::Unavailable(reason)
                }
            })
    }

    pub(crate) fn deploy_runtime(&self) -> Result<&Arc<DeployRuntime>, CoreError> {
        self.deploy.as_ref().ok_or_else(|| {
            CoreError::Unavailable(
                tr("deploy is not configured", "deploy não configurado").to_string(),
            )
        })
    }

    /// Liga o banco gerenciado; sem isto as operações de banco respondem conflito.
    pub fn with_postgres(mut self, postgres: Arc<PostgresService>) -> Self {
        self.postgres = Some(postgres);
        self
    }

    fn authorize(
        &self,
        caller: &Caller,
        access: Access,
        permission: &str,
        resource: &strig::Resource,
        on_deny: OnDeny,
    ) -> Result<Allowed, CoreError> {
        let explanation = access.explain(permission, resource);
        if explanation.decision.is_allowed() {
            return Ok(Allowed {
                access,
                explanation,
            });
        }
        let meta = access_meta(caller.actor.interface(), &caller.request_id);
        if let Err(error) = self.auditor.explained(&explanation, &meta) {
            tracing::error!(request_id = %caller.request_id, error = %error, "could not audit the denied access");
        }
        Err(match on_deny {
            OnDeny::Forbidden => CoreError::Forbidden,
            OnDeny::Hidden => CoreError::NotFound,
        })
    }

    fn guard(
        &self,
        caller: &Caller,
        permission: &str,
        resource: &strig::Resource,
        on_deny: OnDeny,
    ) -> Result<Allowed, CoreError> {
        let access = self.access_for(caller)?;
        self.authorize(caller, access, permission, resource, on_deny)
    }

    pub(crate) fn access_for(&self, caller: &Caller) -> Result<Access, CoreError> {
        self.authz.access(&caller.actor)
    }

    /// Visibilidade primeiro (`app.read`, negado = 404), depois a permissão da ação (negado = 403).
    pub(crate) fn guard_app(
        &self,
        caller: &Caller,
        name: &str,
        permission: &str,
    ) -> Result<(AppName, Allowed), CoreError> {
        let name = AppName::parse(name)?;
        let resource = app_resource(name.as_str());
        let visible = self.guard(caller, PERM_APP_READ, &resource, OnDeny::Hidden)?;
        if permission == PERM_APP_READ {
            return Ok((name, visible));
        }
        let allowed = self.authorize(
            caller,
            visible.access,
            permission,
            &resource,
            OnDeny::Forbidden,
        )?;
        Ok((name, allowed))
    }

    pub(crate) fn load_app(&self, name: &AppName) -> Result<App, CoreError> {
        self.db.get_app(name)?.ok_or(CoreError::NotFound)
    }

    pub(crate) fn view(&self, app: &App) -> AppView {
        let instances = self.instance_views(app);
        let observed_state = instances::aggregate_state(&instances);
        let memory_bytes = instances::sum_optional(instances.iter().map(|i| i.memory_bytes));
        let cpu_usage_usec = instances::sum_optional(instances.iter().map(|i| i.cpu_usage_usec));
        let details = self.services.details(&app_instance_unit(app, 0));
        // `.ok()` deliberado: raiz e nome já foram validados; se o layout não resolve, o app só
        // aparece sem versão atual.
        let current_release = self
            .apps_root
            .layout(&app.name)
            .ok()
            .and_then(|layout| layout.current_release())
            .map(|version| version.to_string());
        AppView {
            name: app.name.to_string(),
            port: app.port,
            linux_user: app.linux_user.to_string(),
            memory_max_mb: app.limits.memory_max_mb,
            cpu_quota_percent: app.limits.cpu_quota_percent,
            domain: app.domain.as_ref().map(ToString::to_string),
            aliases: app.aliases.iter().map(ToString::to_string).collect(),
            desired_state: app.desired,
            observed_state,
            current_release,
            created_at: iso_utc(app.created_at_ms),
            memory_bytes,
            cpu_usage_usec,
            restarts: instances::sum_optional(instances.iter().map(|i| i.restarts)),
            exit_code: details.exit_code,
            active_since: details.active_since_ms.map(iso_utc),
            instances,
        }
    }

    pub fn list_apps(&self, caller: &Caller) -> Result<Vec<AppView>, CoreError> {
        let access = self.access_for(caller)?;
        Ok(self
            .db
            .list_apps()?
            .iter()
            .filter(|app| access.allows(PERM_APP_READ, &app_resource(app.name.as_str())))
            .map(|app| self.view(app))
            .collect())
    }

    pub fn get_app(&self, caller: &Caller, name: &str) -> Result<AppView, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        Ok(self.view(&self.load_app(&name)?))
    }

    /// O próprio daemon: uptime, versão, memória, CPU e picos, com a série da janela pedida
    /// (`system.read`).
    pub fn daemon_status(
        &self,
        caller: &Caller,
        range: hephaestus_api::MetricsRange,
    ) -> Result<hephaestus_api::DaemonStatus, CoreError> {
        self.guard(
            caller,
            PERM_SYSTEM_READ,
            &system_resource(),
            OnDeny::Forbidden,
        )?;
        crate::daemon_metrics::daemon_status(
            &self.db,
            &self.daemon_info,
            range,
            now_ms(&self.clock)?,
        )
    }

    /// Série de métricas de um app (`app.read`; sem visibilidade responde como inexistente).
    pub fn app_metrics(
        &self,
        caller: &Caller,
        name: &str,
        range: hephaestus_api::MetricsRange,
    ) -> Result<hephaestus_api::MetricsSeries, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        crate::metrics::series_for(&self.db, &name, range, now_ms(&self.clock)?)
    }

    /// Disponibilidade de um app: estado, porcentagens, série, incidentes (`app.read`; sem
    /// visibilidade responde como inexistente).
    pub fn app_availability(
        &self,
        caller: &Caller,
        name: &str,
        range: hephaestus_api::AvailabilityRange,
    ) -> Result<hephaestus_api::AvailabilityReport, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_READ)?;
        let retention = i64::try_from(self.availability_retention.as_millis()).unwrap_or(i64::MAX);
        crate::availability::availability_report(
            &self.db,
            &name,
            range,
            now_ms(&self.clock)?,
            retention,
        )
    }

    /// Estado e porcentagens de todos os apps que o chamador pode ler, numa chamada só.
    pub fn availability_summary(
        &self,
        caller: &Caller,
    ) -> Result<hephaestus_api::AvailabilitySummary, CoreError> {
        let access = self.access_for(caller)?;
        let now = now_ms(&self.clock)?;
        let apps = self
            .db
            .list_apps()?
            .iter()
            .filter(|app| access.allows(PERM_APP_READ, &app_resource(app.name.as_str())))
            .map(|app| crate::availability::availability_summary_row(&self.db, &app.name, now))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(hephaestus_api::AvailabilitySummary { apps })
    }

    /// Resumo de 24 h (30 pontos) de todos os apps que o chamador pode ler, numa chamada só.
    pub fn metrics_summary(
        &self,
        caller: &Caller,
    ) -> Result<hephaestus_api::MetricsSummary, CoreError> {
        let access = self.access_for(caller)?;
        let now = now_ms(&self.clock)?;
        let apps = self
            .db
            .list_apps()?
            .iter()
            .filter(|app| access.allows(PERM_APP_READ, &app_resource(app.name.as_str())))
            .map(|app| crate::metrics::summary_for(&self.db, &app.name, now))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(hephaestus_api::MetricsSummary {
            step_secs: crate::metrics::SUMMARY_STEP_SECS,
            apps,
        })
    }

    /// Estado das unidades de apoio da máquina (Caddy e Postgres), lido do systemd, para a faixa
    /// de saúde do painel. Unit que não existe volta como `Unknown`.
    pub fn host_services(
        &self,
        caller: &Caller,
    ) -> Result<Vec<(&'static str, ObservedState)>, CoreError> {
        self.access_for(caller)?;
        Ok(HOST_UNITS
            .iter()
            .map(|(label, unit)| {
                let state = self
                    .services
                    .status(unit)
                    .map_or(ObservedState::Unknown, |status| observed_from(&status));
                (*label, state)
            })
            .collect())
    }

    pub fn create_app(
        &self,
        caller: &Caller,
        request: &CreateAppRequest,
    ) -> Result<AppView, CoreError> {
        let allowed = self.guard(
            caller,
            PERM_APP_CREATE,
            &system_resource(),
            OnDeny::Forbidden,
        )?;
        let params = serde_json::to_value(request)?;
        let app = self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::AppCreate,
            params,
            || self.register_and_install(request),
        )?;
        Ok(self.view(&app))
    }

    /// Insere a linha, prepara usuário, disco e unit; se a instalação falha, desfaz a linha.
    fn register_and_install(&self, request: &CreateAppRequest) -> Result<App, CoreError> {
        // `<app>-b` é o nome da unit do slot b de `<app>`: um app com esse nome colidiria com ela.
        if request.name.ends_with("-b") {
            return Err(CoreError::invalid(tr(
                "an app name cannot end in -b (reserved for the unit's slot b)",
                "nome de app não pode terminar em -b (reservado para o slot b da unit)",
            )));
        }
        if self.instance_limits.port_range.contains(&request.port) {
            return Err(CoreError::invalid(tr(
                "port inside the range reserved for extra instances",
                "porta dentro da faixa reservada às instâncias extras",
            )));
        }
        let new = NewApp::from_request(request, &self.reserved_ports)?;
        let _creating = self.creating.lock().unwrap_or_else(|p| p.into_inner());
        self.check_linux_user(&new.name, &new.linux_user)?;
        let had_dir = self.apps_root.layout(&new.name)?.app_dir.exists();
        let created_at_ms = now_ms(&self.clock)?;
        self.db
            .insert_app(&new, DesiredState::Stopped, created_at_ms)?;
        let app = App {
            name: new.name,
            port: new.port,
            linux_user: new.linux_user,
            limits: new.limits,
            domain: new.domain,
            aliases: Vec::new(),
            workdir_data: new.workdir_data,
            extra_ports: Vec::new(),
            active_slot: crate::app::Slot::A,
            desired: DesiredState::Stopped,
            created_at_ms,
        };
        if let Err(error) = self.install(&app, false) {
            if let Err(cleanup) = self.db.delete_app(&app.name) {
                tracing::error!(app = %app.name, error = %cleanup, "could not undo the app's record");
            }
            if !had_dir && let Err(cleanup) = self.remove_app_dir(&app.name) {
                tracing::error!(app = %app.name, error = %cleanup, "could not undo the app's directory");
            }
            // A conta própria não existia antes desta criação: deixá-la recusaria a nova tentativa.
            if !app.linux_user.is_default_for(&app.name)
                && let Err(cleanup) = self.users.remove_user(&app.linux_user)
            {
                tracing::error!(app = %app.name, error = %cleanup, "could not undo the app's account");
            }
            return Err(error);
        }
        Ok(app)
    }

    /// Uma conta escolhida no pedido precisa ser nova: a de outro app ou a de um serviço (o
    /// `postgres`, por exemplo) daria ao processo os arquivos e os acessos dela.
    fn check_linux_user(&self, name: &AppName, user: &LinuxUser) -> Result<(), CoreError> {
        if user.is_default_for(name) {
            return Ok(());
        }
        if user.is_reserved() {
            return Err(CoreError::invalid(tr(
                "reserved Linux user: hph-<name> is the default account of the app with that name",
                "usuário Linux reservado: hph-<nome> é a conta padrão do app de mesmo nome",
            )));
        }
        if self.users.exists(user)? {
            return Err(CoreError::Conflict(
                tr(
                    "the Linux user already exists; choose a new name or use the default",
                    "o usuário Linux já existe; escolha um nome novo ou use o padrão",
                )
                .to_string(),
            ));
        }
        Ok(())
    }

    /// `(uid, gid)` da conta da app, para processos que rodam como ela.
    pub(crate) fn app_credentials(&self, app: &App) -> Result<Option<(u32, u32)>, CoreError> {
        self.users.credentials(&app.linux_user)
    }

    fn install(&self, app: &App, with_database: bool) -> Result<(), CoreError> {
        self.users.ensure_user(&app.linux_user)?;
        let layout = self.apps_root.layout(&app.name)?;
        layout.create()?;
        let mut owned = vec![layout.data_dir.clone()];
        if app.workdir_data {
            for sub in [FILES_DIR_NAME, LOGS_DIR_NAME] {
                let dir = layout.data_dir.join(sub);
                std::fs::create_dir_all(&dir)?;
                owned.push(dir);
            }
        }
        for dir in &owned {
            self.users.own_dir(&app.linux_user, dir)?;
        }
        self.services.install_unit(
            &unit_name(&app.name),
            &render_unit(app, &layout, with_database),
        )
    }

    /// Reescreve as units do app (slot ativo ou unit principal, e o template com várias
    /// instâncias) a partir do estado atual: limites e ordem de boot do PostgreSQL. Só escreve os
    /// arquivos e recarrega o systemd; a unit em execução não reinicia.
    pub(crate) fn reinstall_units(&self, app: &App) -> Result<(), CoreError> {
        let with_database = self.has_database(&app.name)?;
        let layout = self.apps_root.layout(&app.name)?;
        match (app.active_slot, layout.current_release()) {
            (Slot::B, Some(current)) => self.services.install_unit(
                &app_instance_unit(app, 0),
                &render_slot_unit(
                    app,
                    &layout,
                    with_database,
                    &SlotUnit {
                        release_dir: &layout.release_dir(&current)?,
                        port: app.port,
                        stop_timeout_secs: DEFAULT_STOP_TIMEOUT_SECS,
                    },
                ),
            )?,
            _ => self.services.install_unit(
                &unit_name(&app.name),
                &render_unit(app, &layout, with_database),
            )?,
        }
        if app.instance_count() > 1 {
            self.services.install_unit(
                &template_unit_name(&app.name),
                &render_template_unit(app, &layout, with_database),
            )?;
        }
        Ok(())
    }

    /// Liga ou desliga a unit no boot conforme o estado desejado: `running` sobe com a máquina.
    pub(crate) fn sync_boot(&self, unit: &str, desired: DesiredState) -> Result<(), CoreError> {
        match desired {
            DesiredState::Running => self.services.enable(unit),
            DesiredState::Stopped => self.services.disable(unit),
            _ => Err(CoreError::invalid(tr(
                "unknown desired state",
                "estado desejado desconhecido",
            ))),
        }
    }

    /// Reconciliação na subida do daemon: app com desejado `running` e unit parada (ou falhada) é
    /// iniciado, e a unit é religada no boot (cobre instalações anteriores à habilitação). O ator é
    /// `system`; cada início fica na trilha como `app.start`. Devolve os apps iniciados.
    pub fn reconcile_desired(&self) -> Result<Vec<String>, CoreError> {
        let mut started = Vec::new();
        for app in self.db.list_apps()? {
            if app.desired != DesiredState::Running {
                continue;
            }
            let mut any_down = false;
            for (unit, _) in self.instance_targets(&app) {
                if let Err(error) = self.sync_boot(&unit, DesiredState::Running) {
                    tracing::warn!(app = %app.name, %unit, %error, "could not enable the unit at boot");
                }
                let observed = self
                    .services
                    .status(&unit)
                    .map(|status| observed_from(&status));
                any_down |= matches!(observed, Ok(ObservedState::Stopped | ObservedState::Failed));
            }
            if !any_down {
                continue;
            }
            match self.start_as_system(&app) {
                Ok(()) => {
                    tracing::info!(app = %app.name, "app with desired state running was stopped; started");
                    started.push(app.name.to_string());
                }
                Err(error) => {
                    tracing::error!(app = %app.name, %error, "could not start the app during reconciliation");
                }
            }
        }
        Ok(started)
    }

    fn start_as_system(&self, app: &App) -> Result<(), CoreError> {
        let now = now_ms(&self.clock)?;
        let caller = Caller {
            actor: Actor::System,
            request_id: format!("reconcile-{now}-{}", app.name),
        };
        let mut explanation = self
            .access_for(&caller)?
            .explain(PERM_APP_MANAGE, &app_resource(app.name.as_str()));
        explanation.decision =
            override_decision(explanation.decision, Effect::Allow, RECONCILE_OVERRIDE);
        let params = serde_json::json!({ "app": app.name.as_str(), "reason": "reconcile" });
        self.run_mutation(&caller, &explanation, Operation::AppStart, params, || {
            self.apply_control(&caller, app, ControlAction::Start, &mut Vec::new())
                .map(|_| ())
        })
    }

    pub fn control_app(
        &self,
        caller: &Caller,
        name: &str,
        action: ControlAction,
    ) -> Result<AppView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let app = self.load_app(&name)?;
        let params = serde_json::json!({ "app": name.as_str() });
        let desired = self.run_mutation_staged(
            caller,
            &allowed.explanation,
            Operation::from_control(action),
            params,
            |stages| self.apply_control(caller, &app, action, stages),
        )?;
        // A troca de slot muda unit e porta: a visão sai do estado depois da mutação.
        let mut app = self.load_app(&name)?;
        app.desired = desired;
        Ok(self.view(&app))
    }

    fn apply_control(
        &self,
        caller: &Caller,
        app: &App,
        action: ControlAction,
        stages: &mut Vec<String>,
    ) -> Result<DesiredState, CoreError> {
        self.apply_to_instances_staged(caller, app, action, stages)?;
        let desired = match action {
            ControlAction::Start | ControlAction::Restart => DesiredState::Running,
            ControlAction::Stop => DesiredState::Stopped,
            _ => {
                return Err(CoreError::invalid(tr(
                    "unknown action",
                    "ação desconhecida",
                )));
            }
        };
        if !self.db.set_desired(&app.name, desired)? {
            return Err(CoreError::NotFound);
        }
        Ok(desired)
    }

    /// Como `run_mutation`, para operação que troca de release sem downtime: as etapas da troca
    /// (subida, saúde, rota, drenagem) que `run` anotar entram em `params.stages`.
    pub(crate) fn run_mutation_staged<T>(
        &self,
        caller: &Caller,
        explanation: &Explanation,
        operation: Operation,
        mut params: serde_json::Value,
        run: impl FnOnce(&mut Vec<String>) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let started = Instant::now();
        let mut stages = Vec::new();
        let outcome = run(&mut stages);
        if !stages.is_empty() {
            params["stages"] = stages.into();
        }
        let result = outcome.as_ref().map(|_| ()).map_err(CoreError::code);
        let audit = self.record_operation(caller, explanation, operation, params, started, result);
        settle(outcome, audit)
    }

    /// Executa a operação, mede e grava o fato na trilha mesmo quando ela falha. Se a operação deu
    /// certo e a auditoria não gravou, o chamador recebe erro interno: sem registro, sem sucesso.
    pub(crate) fn run_mutation<T>(
        &self,
        caller: &Caller,
        explanation: &Explanation,
        operation: Operation,
        params: serde_json::Value,
        run: impl FnOnce() -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let started = Instant::now();
        let outcome = run();
        let result = outcome.as_ref().map(|_| ()).map_err(CoreError::code);
        let audit = self.record_operation(caller, explanation, operation, params, started, result);
        settle(outcome, audit)
    }

    /// Grava o fato de uma operação já executada. O erro devolvido é o da própria gravação.
    pub(crate) fn record_operation(
        &self,
        caller: &Caller,
        explanation: &Explanation,
        operation: Operation,
        params: serde_json::Value,
        started: Instant,
        result: Result<(), ErrorCode>,
    ) -> Result<(), CoreError> {
        let report = OperationReport {
            interface: caller.actor.interface(),
            operation,
            request_id: caller.request_id.clone(),
            params,
            result,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        let (event_params, event_result) = (report.params.clone(), report.result);
        self.auditor
            .explained(explanation, &report.into_meta())
            .map(|record| {
                self.record_event_of(
                    caller,
                    operation,
                    &event_params,
                    event_result,
                    record.hash.as_deref(),
                );
            })
            .map_err(|error| {
                tracing::error!(
                    request_id = %caller.request_id,
                    operation = operation.as_str(),
                    error = %error,
                    "could not write the audit record of the operation"
                );
                CoreError::Internal(
                    tr(
                        "could not write the audit record",
                        "falha ao gravar a auditoria",
                    )
                    .to_string(),
                )
            })
    }

    pub fn audit_page(
        &self,
        caller: &Caller,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<AuditPage, CoreError> {
        self.guard(
            caller,
            PERM_AUDIT_READ,
            &audit_resource(),
            OnDeny::Forbidden,
        )?;
        audit::page(&self.db, before_id, limit)
    }

    /// Página da trilha com filtro aplicado na consulta (ator, operação e resultado exatos).
    pub fn audit_page_filtered(
        &self,
        caller: &Caller,
        before_id: Option<i64>,
        limit: usize,
        filter: &audit::AuditFilter,
    ) -> Result<AuditPage, CoreError> {
        self.guard(
            caller,
            PERM_AUDIT_READ,
            &audit_resource(),
            OnDeny::Forbidden,
        )?;
        audit::page_filtered(&self.db, before_id, limit, filter)
    }

    pub fn audit_verify(&self, caller: &Caller) -> Result<VerifyReport, CoreError> {
        self.guard(
            caller,
            PERM_AUDIT_VERIFY,
            &audit_resource(),
            OnDeny::Forbidden,
        )?;
        audit::verify(&self.db)
    }

    pub fn list_grants(&self, caller: &Caller) -> Result<GrantList, CoreError> {
        self.guard(
            caller,
            PERM_GRANTS_READ,
            &system_resource(),
            OnDeny::Forbidden,
        )?;
        self.authz.list()
    }

    pub fn change_grants(&self, caller: &Caller, change: &GrantChange) -> Result<(), CoreError> {
        self.guard(
            caller,
            PERM_GRANTS_MANAGE,
            &system_resource(),
            OnDeny::Forbidden,
        )?;
        let meta = access_meta(caller.actor.interface(), &caller.request_id);
        self.authz.change(caller, change, &meta)
    }

    /// Na subida: cada nome que nunca teve papel vira `admin`, pela `Governance`, com o ator `system`
    /// (auditado). Devolve os nomes que receberam o papel agora.
    pub fn ensure_panel_roles(&self, names: &[String]) -> Result<Vec<String>, CoreError> {
        let mut assigned = Vec::new();
        for name in names {
            let subject = Actor::panel(name)?.to_string();
            if self.authz.ensure_first_role(&subject, authz::ROLE_ADMIN)? {
                assigned.push(name.clone());
            }
        }
        Ok(assigned)
    }

    pub fn whoami(&self, caller: &Caller) -> Result<WhoAmI, CoreError> {
        let access = self.access_for(caller)?;
        Ok(WhoAmI {
            actor: caller.actor.to_string(),
            interface: caller.actor.interface().as_str().to_string(),
            roles: access.roles().to_vec(),
        })
    }

    /// Para o daemon e os testes: a constante do admin inicial, documentada em `docs/decisions.md`.
    pub const BOOTSTRAP_ADMIN: &'static str = authz::BOOTSTRAP_ADMIN;
}

/// Junta o resultado da operação com o da auditoria: o erro da operação vale mais que o da
/// auditoria, e sucesso sem registro vira erro.
pub(crate) fn settle<T>(
    outcome: Result<T, CoreError>,
    audit: Result<(), CoreError>,
) -> Result<T, CoreError> {
    match (outcome, audit) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(audit_error)) => Err(audit_error),
        (Err(error), _) => Err(error),
    }
}

pub(crate) fn now_ms(clock: &Clock) -> Result<i64, CoreError> {
    i64::try_from(clock()).map_err(|_| {
        CoreError::Internal(tr("clock out of range", "relógio fora da faixa").to_string())
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::actor::Actor;
    use crate::app::LinuxUser;
    use crate::authz::{ROLE_ADMIN, ROLE_OPERATOR, ROLE_READER};
    use crate::store::tests::{fixed_clock, memory_db};
    use crate::systemd::{ResourceUsage, UnitStatus};

    #[derive(Default)]
    struct FakeServices {
        active: Mutex<HashMap<String, bool>>,
        installed: Mutex<Vec<String>>,
        unit_texts: Mutex<Vec<String>>,
        fail_install: Mutex<bool>,
        removed: Mutex<Vec<String>>,
        resets: Mutex<Vec<String>>,
        start_limit_hit: Mutex<bool>,
        enabled: Mutex<HashMap<String, bool>>,
    }

    impl ServiceManager for FakeServices {
        fn install_unit(&self, unit: &str, contents: &str) -> Result<(), CoreError> {
            if *self.fail_install.lock().unwrap() {
                return Err(CoreError::Unavailable("dbus fora".into()));
            }
            self.installed.lock().unwrap().push(unit.to_string());
            self.unit_texts.lock().unwrap().push(contents.to_string());
            Ok(())
        }
        fn start(&self, unit: &str) -> Result<(), CoreError> {
            self.active.lock().unwrap().insert(unit.to_string(), true);
            Ok(())
        }
        fn stop(&self, unit: &str) -> Result<(), CoreError> {
            self.active.lock().unwrap().insert(unit.to_string(), false);
            Ok(())
        }
        fn restart(&self, unit: &str) -> Result<(), CoreError> {
            self.start(unit)
        }
        fn status(&self, unit: &str) -> Result<UnitStatus, CoreError> {
            let active = self.active.lock().unwrap().get(unit).copied();
            Ok(UnitStatus {
                load_state: "loaded".into(),
                active_state: if active == Some(true) {
                    "active"
                } else {
                    "inactive"
                }
                .into(),
                sub_state: String::new(),
            })
        }
        fn usage(&self, _unit: &str) -> ResourceUsage {
            ResourceUsage::default()
        }
        fn reset_failed(&self, unit: &str) -> Result<(), CoreError> {
            self.resets.lock().unwrap().push(unit.to_string());
            Ok(())
        }
        fn enable(&self, unit: &str) -> Result<(), CoreError> {
            self.enabled.lock().unwrap().insert(unit.to_string(), true);
            Ok(())
        }
        fn disable(&self, unit: &str) -> Result<(), CoreError> {
            self.enabled.lock().unwrap().insert(unit.to_string(), false);
            Ok(())
        }
        fn remove_unit(&self, unit: &str) -> Result<(), CoreError> {
            self.enabled.lock().unwrap().insert(unit.to_string(), false);
            self.active.lock().unwrap().insert(unit.to_string(), false);
            self.removed.lock().unwrap().push(unit.to_string());
            Ok(())
        }
        fn details(&self, _unit: &str) -> crate::systemd::UnitDetails {
            crate::systemd::UnitDetails {
                start_limit_hit: *self.start_limit_hit.lock().unwrap(),
                ..Default::default()
            }
        }
    }

    #[derive(Default)]
    struct FakeUsers {
        removed: Mutex<Vec<String>>,
    }

    /// Conta de serviço que já existe na máquina de teste.
    const SERVICE_ACCOUNT: &str = "postgres";

    impl UserProvisioner for FakeUsers {
        fn ensure_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
            Ok(())
        }
        fn exists(&self, user: &LinuxUser) -> Result<bool, CoreError> {
            Ok(user.as_str() == SERVICE_ACCOUNT)
        }
        fn remove_user(&self, user: &LinuxUser) -> Result<(), CoreError> {
            self.removed.lock().unwrap().push(user.to_string());
            Ok(())
        }
    }

    struct Fixture {
        manager: Manager,
        services: Arc<FakeServices>,
        users: Arc<FakeUsers>,
        root: std::path::PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.root).ok();
        }
    }

    fn fixture() -> Fixture {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "hph-manager-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let services = Arc::new(FakeServices::default());
        let users = Arc::new(FakeUsers::default());
        let manager = Manager::new(ManagerDeps {
            db: memory_db(),
            clock: fixed_clock(),
            apps_root: AppsRoot::open(&root).unwrap(),
            services: services.clone(),
            users: users.clone(),
            reserved_ports: vec![9090],
        })
        .unwrap();
        Fixture {
            manager,
            services,
            users,
            root,
        }
    }

    fn caller(actor: &str) -> Caller {
        Caller {
            actor: Actor::parse(actor).unwrap(),
            request_id: "req-1".to_string(),
        }
    }

    fn root() -> Caller {
        caller(Manager::BOOTSTRAP_ADMIN)
    }

    fn request(name: &str, port: u16) -> CreateAppRequest {
        CreateAppRequest {
            name: name.to_string(),
            port,
            linux_user: None,
            memory_max_mb: 64,
            cpu_quota_percent: 50,
            domain: None,
            workdir_data: false,
        }
    }

    fn give_role(fx: &Fixture, subject: &str, role: &str) {
        fx.manager
            .change_grants(
                &root(),
                &GrantChange::AssignRole {
                    subject: subject.to_string(),
                    role: role.to_string(),
                },
            )
            .unwrap();
    }

    fn trail(fx: &Fixture) -> Vec<hephaestus_api::AuditEntryView> {
        fx.manager.audit_page(&root(), None, 200).unwrap().entries
    }

    #[test]
    fn host_services_lists_caddy_and_postgres_with_their_unit_state() {
        let fx = fixture();
        fx.services
            .active
            .lock()
            .unwrap()
            .insert("caddy.service".to_string(), true);
        let services = fx.manager.host_services(&root()).unwrap();
        assert_eq!(
            services,
            [
                ("Caddy", ObservedState::Running),
                ("Postgres", ObservedState::Stopped)
            ]
        );
    }

    #[test]
    fn admin_creates_an_app_stopped_with_unit_and_disk_layout() {
        let fx = fixture();
        let view = fx
            .manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        assert_eq!(view.name, "loja");
        assert_eq!(view.desired_state, DesiredState::Stopped);
        assert_eq!(view.observed_state, ObservedState::Stopped);
        assert_eq!(view.linux_user, "hph-loja");
        assert_eq!(
            fx.services.installed.lock().unwrap().as_slice(),
            ["hephaestus-loja.service"]
        );
        assert!(fx.root.join("loja").join("env").exists());
    }

    #[test]
    fn an_app_cannot_take_an_account_that_is_not_its_own() {
        let fx = fixture();
        for user in [SERVICE_ACCOUNT, "hph-outra"] {
            let mut req = request("loja", 8080);
            req.linux_user = Some(user.into());
            assert!(fx.manager.create_app(&root(), &req).is_err(), "{user}");
        }
        assert!(fx.users.removed.lock().unwrap().is_empty());
        let mut own = request("loja", 8080);
        own.linux_user = Some("hph-loja".into());
        fx.manager.create_app(&root(), &own).unwrap();
    }

    #[test]
    fn removing_an_app_keeps_an_account_chosen_in_the_request() {
        let fx = fixture();
        let mut req = request("loja", 8080);
        req.linux_user = Some("lojista".into());
        fx.manager.create_app(&root(), &req).unwrap();
        let confirm = hephaestus_api::RemoveAppRequest {
            confirm: "loja".into(),
            drop_database: false,
        };
        fx.manager.remove_app(&root(), "loja", &confirm).unwrap();
        assert!(fx.users.removed.lock().unwrap().is_empty());
    }

    #[test]
    fn create_is_audited_with_operation_interface_and_duration() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let entry = trail(&fx)
            .into_iter()
            .find(|e| e.operation.as_deref() == Some("app.create"))
            .unwrap();
        assert_eq!(entry.actor, "cli:root");
        assert_eq!(entry.interface.as_deref(), Some("cli"));
        assert_eq!(entry.result.as_deref(), Some("ok"));
        assert_eq!(entry.request_id.as_deref(), Some("req-1"));
        assert!(entry.duration_ms.is_some());
        assert_eq!(entry.params.as_ref().unwrap()["name"], "loja");
    }

    #[test]
    fn workdir_data_creates_files_and_logs_and_keeps_the_unit_there() {
        let fx = fixture();
        let mut spec = request("vps-a", 8081);
        spec.workdir_data = true;
        fx.manager.create_app(&root(), &spec).unwrap();
        let data = fx.root.join("vps-a/data");
        assert!(data.join("files").is_dir());
        assert!(data.join("logs").is_dir());
        let units = fx.services.unit_texts.lock().unwrap();
        let unit = units.last().unwrap();
        assert!(unit.contains("WorkingDirectory="), "{unit}");
        assert!(unit.contains("/vps-a/data\n"), "{unit}");
    }

    #[test]
    fn default_app_has_no_files_or_logs_dir() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        assert!(fx.root.join("loja/data").is_dir());
        assert!(!fx.root.join("loja/data/files").exists());
    }

    #[test]
    fn failed_create_is_audited_with_the_stable_error_code() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let error = fx
            .manager
            .create_app(&root(), &request("outra", 8080))
            .unwrap_err();
        assert!(matches!(error, CoreError::Conflict(_)));
        let failed = trail(&fx)
            .into_iter()
            .find(|e| {
                e.operation.as_deref() == Some("app.create") && e.result.as_deref() != Some("ok")
            })
            .unwrap();
        assert_eq!(failed.result.as_deref(), Some("conflict"));
    }

    #[test]
    fn reserved_port_and_invalid_name_are_invalid_requests() {
        let fx = fixture();
        for bad in [request("loja", 9090), request("Loja!", 8080)] {
            let error = fx.manager.create_app(&root(), &bad).unwrap_err();
            assert!(matches!(error, CoreError::Invalid(_)), "{error:?}");
        }
        assert!(fx.manager.list_apps(&root()).unwrap().is_empty());
    }

    #[test]
    fn failed_install_rolls_the_row_back() {
        let fx = fixture();
        *fx.services.fail_install.lock().unwrap() = true;
        let error = fx
            .manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap_err();
        assert!(matches!(error, CoreError::Unavailable(_)));
        assert!(fx.manager.list_apps(&root()).unwrap().is_empty());
        *fx.services.fail_install.lock().unwrap() = false;
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
    }

    #[test]
    fn reader_cannot_create_and_the_denial_is_recorded() {
        let fx = fixture();
        give_role(&fx, "cli:ana", ROLE_READER);
        let error = fx
            .manager
            .create_app(&caller("cli:ana"), &request("loja", 8080))
            .unwrap_err();
        assert!(matches!(error, CoreError::Forbidden));
        let denied = trail(&fx)
            .into_iter()
            .any(|e| e.actor == "cli:ana" && e.action == "decision" && e.outcome == "denied");
        assert!(denied);
    }

    fn scale(
        fx: &Fixture,
        name: &str,
        instances: u8,
        confirm: Option<&str>,
    ) -> Result<AppView, CoreError> {
        fx.manager.scale_app(
            &root(),
            name,
            &hephaestus_api::ScaleRequest {
                instances,
                confirm: confirm.map(str::to_string),
            },
        )
    }

    fn running_app(fx: &Fixture) {
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        fx.manager
            .control_app(&root(), "loja", ControlAction::Start)
            .unwrap();
    }

    #[test]
    fn scale_up_starts_template_instances_on_distinct_ports_and_is_audited() {
        let fx = fixture();
        running_app(&fx);
        let view = scale(&fx, "loja", 3, None).unwrap();
        assert_eq!(view.instances.len(), 3);
        let ports: std::collections::HashSet<u16> = view.instances.iter().map(|i| i.port).collect();
        assert_eq!(ports.len(), 3);
        assert_eq!(view.instances[0].port, 8080);
        assert!(
            view.instances
                .iter()
                .all(|i| i.observed_state == ObservedState::Running)
        );
        assert!(
            fx.services
                .installed
                .lock()
                .unwrap()
                .contains(&"hephaestus-loja@.service".to_string())
        );
        assert!(
            trail(&fx)
                .iter()
                .any(|e| e.operation.as_deref() == Some("app.scale"))
        );
    }

    #[test]
    fn scale_up_of_a_stopped_app_allocates_ports_without_starting_anything() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let view = scale(&fx, "loja", 2, None).unwrap();
        assert_eq!(view.instances.len(), 2);
        assert!(
            view.instances
                .iter()
                .all(|i| i.observed_state == ObservedState::Stopped)
        );
    }

    #[test]
    fn scale_down_stops_the_removed_instances_and_frees_their_ports() {
        let fx = fixture();
        running_app(&fx);
        let up = scale(&fx, "loja", 3, None).unwrap();
        let freed = up.instances[2].port;
        let down = scale(&fx, "loja", 1, Some("loja")).unwrap();
        assert_eq!(down.instances.len(), 1);
        assert_eq!(
            fx.services
                .active
                .lock()
                .unwrap()
                .get("hephaestus-loja@2.service"),
            Some(&false)
        );
        let again = scale(&fx, "loja", 3, None).unwrap();
        assert_eq!(again.instances[2].port, freed);
    }

    #[test]
    fn scale_down_without_confirmation_is_invalid_and_changes_nothing() {
        let fx = fixture();
        running_app(&fx);
        scale(&fx, "loja", 2, None).unwrap();
        let outcome = scale(&fx, "loja", 1, None);
        assert!(matches!(outcome, Err(CoreError::Invalid(_))), "{outcome:?}");
        assert_eq!(
            fx.manager.get_app(&root(), "loja").unwrap().instances.len(),
            2
        );
    }

    #[test]
    fn removing_an_app_scaled_back_to_one_instance_removes_the_template_unit() {
        let fx = fixture();
        running_app(&fx);
        scale(&fx, "loja", 3, None).unwrap();
        scale(&fx, "loja", 1, Some("loja")).unwrap();
        fx.manager
            .remove_app(&root(), "loja", &remove_request("loja", false))
            .unwrap();
        assert!(
            fx.services
                .removed
                .lock()
                .unwrap()
                .contains(&"hephaestus-loja@.service".to_string())
        );
    }

    #[test]
    fn creating_an_app_on_a_port_of_the_instance_range_is_invalid() {
        let fx = fixture();
        let port = *fx.manager.instance_limits.port_range.start();
        let outcome = fx.manager.create_app(&root(), &request("loja", port));
        assert!(matches!(outcome, Err(CoreError::Invalid(_))), "{outcome:?}");
    }

    #[test]
    fn scale_beyond_the_count_ceiling_or_to_zero_is_invalid() {
        let fx = fixture();
        running_app(&fx);
        for wanted in [0, fx.manager.instance_limits.max_instances + 1] {
            let outcome = scale(&fx, "loja", wanted, None);
            assert!(
                matches!(outcome, Err(CoreError::Invalid(_))),
                "{wanted}: {outcome:?}"
            );
        }
    }

    #[test]
    fn scale_that_passes_the_memory_ceiling_is_a_conflict() {
        let mut fx = fixture();
        fx.manager.instance_limits = crate::instances::InstanceLimits {
            memory_ceiling_mb: 64 * 2,
            ..Default::default()
        };
        running_app(&fx);
        assert!(scale(&fx, "loja", 2, None).is_ok());
        let outcome = scale(&fx, "loja", 3, None);
        assert!(
            matches!(outcome, Err(CoreError::Conflict(_))),
            "{outcome:?}"
        );
        assert_eq!(
            fx.manager.get_app(&root(), "loja").unwrap().instances.len(),
            2
        );
    }

    #[test]
    fn scale_is_denied_to_the_reader() {
        let fx = fixture();
        running_app(&fx);
        give_role(&fx, "panel:leitora", ROLE_READER);
        let outcome = fx.manager.scale_app(
            &caller("panel:leitora"),
            "loja",
            &hephaestus_api::ScaleRequest {
                instances: 2,
                confirm: None,
            },
        );
        assert!(outcome.is_err());
        assert_eq!(
            fx.manager.get_app(&root(), "loja").unwrap().instances.len(),
            1
        );
    }

    #[test]
    fn start_stop_restart_update_desired_state_and_are_audited() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let started = fx
            .manager
            .control_app(&root(), "loja", ControlAction::Start)
            .unwrap();
        assert_eq!(started.desired_state, DesiredState::Running);
        assert_eq!(started.observed_state, ObservedState::Running);
        let stopped = fx
            .manager
            .control_app(&root(), "loja", ControlAction::Stop)
            .unwrap();
        assert_eq!(stopped.desired_state, DesiredState::Stopped);
        fx.manager
            .control_app(&root(), "loja", ControlAction::Restart)
            .unwrap();
        let ops: Vec<_> = trail(&fx).into_iter().filter_map(|e| e.operation).collect();
        for expected in ["app.start", "app.stop", "app.restart"] {
            assert!(
                ops.iter().any(|op| op == expected),
                "{expected} ausente em {ops:?}"
            );
        }
    }

    fn is_enabled(fx: &Fixture, unit: &str) -> Option<bool> {
        fx.services.enabled.lock().unwrap().get(unit).copied()
    }

    #[test]
    fn start_enables_the_unit_at_boot_and_stop_disables_it() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let unit = "hephaestus-loja.service";
        assert_eq!(is_enabled(&fx, unit), None, "criar não habilita");
        fx.manager
            .control_app(&root(), "loja", ControlAction::Start)
            .unwrap();
        assert_eq!(is_enabled(&fx, unit), Some(true));
        fx.manager
            .control_app(&root(), "loja", ControlAction::Stop)
            .unwrap();
        assert_eq!(is_enabled(&fx, unit), Some(false));
        fx.manager
            .control_app(&root(), "loja", ControlAction::Restart)
            .unwrap();
        assert_eq!(is_enabled(&fx, unit), Some(true));
    }

    #[test]
    fn reconcile_starts_running_apps_whose_unit_is_down_and_audits_as_system() {
        let fx = fixture();
        for (name, port) in [("loja", 8080), ("blog", 8081), ("api", 8082)] {
            fx.manager
                .create_app(&root(), &request(name, port))
                .unwrap();
        }
        for name in ["loja", "api"] {
            fx.manager
                .control_app(&root(), name, ControlAction::Start)
                .unwrap();
        }
        // Reboot: as units de loja e blog caem; blog tinha desejado stopped, api segue de pé.
        fx.services
            .active
            .lock()
            .unwrap()
            .insert("hephaestus-loja.service".into(), false);
        fx.services.enabled.lock().unwrap().clear();
        let started = fx.manager.reconcile_desired().unwrap();
        assert_eq!(started, ["loja"]);
        let active = fx.services.active.lock().unwrap();
        assert_eq!(active.get("hephaestus-loja.service"), Some(&true));
        assert_eq!(
            active.get("hephaestus-blog.service"),
            None,
            "blog fica parado"
        );
        drop(active);
        assert_eq!(is_enabled(&fx, "hephaestus-loja.service"), Some(true));
        assert_eq!(is_enabled(&fx, "hephaestus-api.service"), Some(true));
        assert_eq!(is_enabled(&fx, "hephaestus-blog.service"), None);
        let system_starts = trail(&fx)
            .into_iter()
            .filter(|e| e.actor == "system" && e.operation.as_deref() == Some("app.start"))
            .count();
        assert_eq!(system_starts, 1);
        assert!(fx.manager.audit_verify(&root()).unwrap().ok);
    }

    #[test]
    fn reconcile_with_nothing_to_do_changes_nothing() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        assert!(fx.manager.reconcile_desired().unwrap().is_empty());
        assert!(
            trail(&fx)
                .iter()
                .all(|e| e.operation.as_deref() != Some("app.start"))
        );
    }

    fn closed_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn restart_waits_for_the_app_port_to_accept_connections() {
        let mut fx = fixture();
        let port = closed_port();
        fx.manager.port_wait = Duration::from_secs(5);
        fx.manager
            .create_app(&root(), &request("loja", port))
            .unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
            std::thread::sleep(Duration::from_secs(10));
            drop(listener);
        });
        let started = Instant::now();
        fx.manager
            .control_app(&root(), "loja", ControlAction::Restart)
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(500));
    }

    #[test]
    fn restart_fails_as_unavailable_when_the_port_never_opens() {
        let mut fx = fixture();
        fx.manager.port_wait = Duration::from_millis(300);
        fx.manager
            .create_app(&root(), &request("loja", closed_port()))
            .unwrap();
        let error = fx
            .manager
            .control_app(&root(), "loja", ControlAction::Restart)
            .unwrap_err();
        assert!(matches!(error, CoreError::Unavailable(_)), "{error:?}");
    }

    #[test]
    fn env_change_with_restart_waits_for_the_app_port_too() {
        let mut fx = fixture();
        let port = closed_port();
        fx.manager.port_wait = Duration::from_secs(5);
        fx.manager
            .create_app(&root(), &request("loja", port))
            .unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
            std::thread::sleep(Duration::from_secs(10));
            drop(listener);
        });
        let change = hephaestus_api::EnvChange {
            set: [("A".to_string(), "1".to_string())].into_iter().collect(),
            unset: Vec::new(),
            restart: true,
            import: false,
        };
        let started = Instant::now();
        fx.manager.change_env(&root(), "loja", &change).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(500));
    }

    #[test]
    fn env_change_with_restart_fails_when_the_port_never_opens() {
        let mut fx = fixture();
        fx.manager.port_wait = Duration::from_millis(300);
        fx.manager
            .create_app(&root(), &request("loja", closed_port()))
            .unwrap();
        let change = hephaestus_api::EnvChange {
            set: [("A".to_string(), "1".to_string())].into_iter().collect(),
            restart: true,
            ..Default::default()
        };
        let error = fx.manager.change_env(&root(), "loja", &change).unwrap_err();
        assert!(matches!(error, CoreError::Unavailable(_)), "{error:?}");
    }

    #[test]
    fn restart_clears_the_failed_state_before_restarting() {
        let mut fx = fixture();
        fx.manager.port_wait = Duration::from_millis(300);
        fx.manager
            .create_app(&root(), &request("loja", closed_port()))
            .unwrap();
        fx.manager
            .control_app(&root(), "loja", ControlAction::Restart)
            .ok();
        assert!(
            fx.services
                .resets
                .lock()
                .unwrap()
                .contains(&"hephaestus-loja.service".to_string())
        );
    }

    #[test]
    fn restart_blocked_by_the_start_limit_is_its_own_error_not_a_timeout() {
        let mut fx = fixture();
        fx.manager.port_wait = Duration::from_millis(300);
        fx.manager
            .create_app(&root(), &request("loja", closed_port()))
            .unwrap();
        *fx.services.start_limit_hit.lock().unwrap() = true;
        let error = fx
            .manager
            .control_app(&root(), "loja", ControlAction::Restart)
            .unwrap_err();
        assert!(matches!(error, CoreError::StartLimitHit), "{error:?}");
    }

    fn remove_request(app: &str, drop_database: bool) -> hephaestus_api::RemoveAppRequest {
        hephaestus_api::RemoveAppRequest {
            confirm: app.to_string(),
            drop_database,
        }
    }

    #[test]
    fn an_app_name_ending_in_b_is_refused_because_it_collides_with_a_slot_unit() {
        let fx = fixture();
        let result = fx.manager.create_app(&root(), &request("loja-b", 8081));
        assert!(matches!(result, Err(CoreError::Invalid(_))), "{result:?}");
    }

    #[test]
    fn remove_tears_everything_down_and_is_audited() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let report = fx
            .manager
            .remove_app(&root(), "loja", &remove_request("loja", false))
            .unwrap();
        assert_eq!(report.name, "loja");
        assert!(!report.database_dropped);
        assert!(matches!(
            fx.manager.get_app(&root(), "loja"),
            Err(CoreError::NotFound)
        ));
        assert!(!fx.root.join("loja").exists());
        assert_eq!(
            fx.services.removed.lock().unwrap().as_slice(),
            [
                "hephaestus-loja.service",
                "hephaestus-loja-b.service",
                "hephaestus-loja@.service"
            ],
            "remover apaga as units dos dois slots e o modelo"
        );
        assert_eq!(fx.users.removed.lock().unwrap().as_slice(), ["hph-loja"]);
        let entry = trail(&fx)
            .into_iter()
            .find(|e| e.operation.as_deref() == Some("app.remove"))
            .unwrap();
        assert_eq!(entry.result.as_deref(), Some("ok"));
        assert_eq!(entry.params.as_ref().unwrap()["app"], "loja");
    }

    #[test]
    fn remove_with_a_wrong_confirm_changes_nothing() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let error = fx
            .manager
            .remove_app(&root(), "loja", &remove_request("outra", false))
            .unwrap_err();
        assert!(matches!(error, CoreError::Invalid(_)), "{error:?}");
        assert!(fx.manager.get_app(&root(), "loja").is_ok());
        assert!(fx.root.join("loja").exists());
        assert!(fx.services.removed.lock().unwrap().is_empty());
    }

    #[test]
    fn remove_can_be_repeated_after_a_partial_removal() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        // Uma remoção interrompida deixou o diretório já apagado e a linha no banco.
        std::fs::remove_dir_all(fx.root.join("loja")).unwrap();
        fx.manager
            .remove_app(&root(), "loja", &remove_request("loja", false))
            .unwrap();
        assert!(matches!(
            fx.manager.get_app(&root(), "loja"),
            Err(CoreError::NotFound)
        ));
    }

    #[test]
    fn remove_with_drop_database_needs_the_database_service_before_touching_anything() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let error = fx
            .manager
            .remove_app(&root(), "loja", &remove_request("loja", true))
            .unwrap_err();
        assert!(matches!(error, CoreError::Conflict(_)), "{error:?}");
        assert!(fx.manager.get_app(&root(), "loja").is_ok());
        assert!(fx.services.removed.lock().unwrap().is_empty());
    }

    #[test]
    fn remove_deletes_the_apps_grants_and_a_recreated_app_does_not_get_them_back() {
        let fx = fixture();
        for (name, port) in [("loja", 8080), ("blog", 8081)] {
            fx.manager
                .create_app(&root(), &request(name, port))
                .unwrap();
        }
        let grant = |id: &str, app: &str| hephaestus_api::GrantView {
            id: id.to_string(),
            subject: hephaestus_api::GrantSubject::User {
                id: "cli:bob".to_string(),
            },
            permission: PERM_APP_READ.to_string(),
            target: hephaestus_api::GrantTarget {
                kind: "app".to_string(),
                id: Some(app.to_string()),
            },
            effect: hephaestus_api::EffectView::Allow,
        };
        for (id, app) in [("bob-loja", "loja"), ("bob-blog", "blog")] {
            fx.manager
                .change_grants(
                    &root(),
                    &GrantChange::AddGrant {
                        grant: grant(id, app),
                    },
                )
                .unwrap();
        }
        assert!(fx.manager.get_app(&caller("cli:bob"), "loja").is_ok());
        fx.manager
            .remove_app(&root(), "loja", &remove_request("loja", false))
            .unwrap();
        let listed = fx.manager.list_grants(&root()).unwrap();
        let ids: Vec<_> = listed.grants.iter().map(|g| g.id.as_str()).collect();
        assert!(!ids.contains(&"bob-loja"), "{ids:?}");
        assert!(ids.contains(&"bob-blog"), "grant de outro app deve ficar");
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        assert!(matches!(
            fx.manager.get_app(&caller("cli:bob"), "loja"),
            Err(CoreError::NotFound | CoreError::Forbidden)
        ));
        assert!(fx.manager.get_app(&caller("cli:bob"), "blog").is_ok());
        let mentions = |id: &str| {
            trail(&fx)
                .into_iter()
                .filter(|e| e.action == "grant_remove" && e.actor == "system" && e.object == id)
                .count()
        };
        assert_eq!(
            mentions("bob-loja"),
            1,
            "a remoção do grant deve estar na trilha"
        );
        assert_eq!(mentions("bob-blog"), 0);
    }

    #[test]
    fn remove_is_forbidden_for_an_operator_and_missing_outside_the_scope() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        give_role(&fx, "cli:op", ROLE_OPERATOR);
        let error = fx
            .manager
            .remove_app(&caller("cli:op"), "loja", &remove_request("loja", false))
            .unwrap_err();
        assert!(matches!(error, CoreError::Forbidden | CoreError::NotFound));
        assert!(fx.manager.get_app(&root(), "loja").is_ok());
        let error = fx
            .manager
            .remove_app(
                &caller("cli:ninguem"),
                "loja",
                &remove_request("loja", false),
            )
            .unwrap_err();
        assert!(matches!(error, CoreError::NotFound | CoreError::Forbidden));
    }

    #[test]
    fn operator_controls_but_reader_gets_forbidden_on_a_visible_app() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        give_role(&fx, "cli:op", ROLE_OPERATOR);
        give_role(&fx, "cli:ana", ROLE_READER);
        fx.manager
            .control_app(&caller("cli:op"), "loja", ControlAction::Start)
            .unwrap();
        let error = fx
            .manager
            .control_app(&caller("cli:ana"), "loja", ControlAction::Stop)
            .unwrap_err();
        assert!(matches!(error, CoreError::Forbidden));
        assert!(fx.manager.get_app(&caller("cli:ana"), "loja").is_ok());
    }

    #[test]
    fn app_outside_the_callers_reach_answers_as_missing_before_loading_it() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        let stranger = caller("cli:ninguem");
        for outcome in [
            fx.manager.get_app(&stranger, "loja").map(|_| ()),
            fx.manager
                .control_app(&stranger, "loja", ControlAction::Stop)
                .map(|_| ()),
            fx.manager.get_app(&stranger, "nao-existe").map(|_| ()),
        ] {
            assert!(matches!(outcome, Err(CoreError::NotFound)), "{outcome:?}");
        }
        assert!(fx.manager.list_apps(&stranger).unwrap().is_empty());
        assert_eq!(fx.services.active.lock().unwrap().len(), 0);
    }

    #[test]
    fn list_shows_only_apps_the_caller_may_read() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        fx.manager
            .create_app(&root(), &request("blog", 8081))
            .unwrap();
        let grant = hephaestus_api::GrantView {
            id: "bob-loja".to_string(),
            subject: hephaestus_api::GrantSubject::User {
                id: "cli:bob".to_string(),
            },
            permission: PERM_APP_READ.to_string(),
            target: hephaestus_api::GrantTarget {
                kind: "app".to_string(),
                id: Some("loja".to_string()),
            },
            effect: hephaestus_api::EffectView::Allow,
        };
        fx.manager
            .change_grants(&root(), &GrantChange::AddGrant { grant })
            .unwrap();
        let names: Vec<_> = fx
            .manager
            .list_apps(&caller("cli:bob"))
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["loja"]);
    }

    #[test]
    fn daemon_status_needs_system_read_and_reports_this_process() {
        let fx = fixture();
        give_role(&fx, "cli:ana", ROLE_READER);
        let status = fx
            .manager
            .daemon_status(&caller("cli:ana"), hephaestus_api::MetricsRange::Hour)
            .unwrap();
        assert_eq!(status.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(status.pid, std::process::id());
        assert!(matches!(
            fx.manager
                .daemon_status(&caller("cli:ninguem"), hephaestus_api::MetricsRange::Hour),
            Err(CoreError::Forbidden)
        ));
    }

    #[test]
    fn audit_endpoints_need_their_own_permissions() {
        let fx = fixture();
        give_role(&fx, "cli:ana", ROLE_READER);
        let ana = caller("cli:ana");
        assert!(fx.manager.audit_page(&ana, None, 10).is_ok());
        assert!(matches!(
            fx.manager.audit_verify(&ana),
            Err(CoreError::Forbidden)
        ));
        assert!(matches!(
            fx.manager.list_grants(&ana),
            Err(CoreError::Forbidden)
        ));
        assert!(matches!(
            fx.manager.audit_page(&caller("cli:ninguem"), None, 10),
            Err(CoreError::Forbidden)
        ));
    }

    #[test]
    fn audit_page_refuses_a_limit_above_the_cap() {
        let fx = fixture();
        let error = fx
            .manager
            .audit_page(&root(), None, audit::MAX_PAGE + 1)
            .unwrap_err();
        assert!(matches!(error, CoreError::Invalid(_)));
    }

    #[test]
    fn trail_verifies_after_a_mix_of_operations() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        fx.manager
            .control_app(&root(), "loja", ControlAction::Start)
            .unwrap();
        fx.manager
            .get_app(&caller("cli:ninguem"), "loja")
            .unwrap_err();
        let report = fx.manager.audit_verify(&root()).unwrap();
        assert!(report.ok, "{report:?}");
    }

    #[test]
    fn whoami_reports_actor_interface_and_roles() {
        let fx = fixture();
        give_role(&fx, "panel:ana", ROLE_OPERATOR);
        let me = fx.manager.whoami(&caller("panel:ana")).unwrap();
        assert_eq!(me.actor, "panel:ana");
        assert_eq!(me.interface, "panel");
        assert_eq!(me.roles, [ROLE_OPERATOR]);
        assert_eq!(fx.manager.whoami(&root()).unwrap().roles, [ROLE_ADMIN]);
    }

    #[test]
    fn operation_that_worked_is_reported_as_internal_error_when_the_audit_cannot_be_written() {
        let fx = fixture();
        fx.manager
            .create_app(&root(), &request("loja", 8080))
            .unwrap();
        fx.manager
            .db
            .with(|conn| {
                conn.execute_batch("DROP TABLE audit_log;")?;
                Ok(())
            })
            .unwrap();
        let error = fx
            .manager
            .control_app(&root(), "loja", ControlAction::Start)
            .unwrap_err();
        assert!(matches!(error, CoreError::Internal(_)), "{error:?}");
    }

    #[test]
    fn session_events_are_audited_and_chain_verifies() {
        use crate::panel::SessionEvent;

        let fx = fixture();
        fx.manager
            .record_session_event("ana", SessionEvent::Login, "r1")
            .unwrap();
        fx.manager
            .record_session_event("ana; DROP", SessionEvent::LoginFailed, "r2")
            .unwrap();
        fx.manager
            .record_session_event("ana", SessionEvent::Logout, "r3")
            .unwrap();
        let page = fx.manager.audit_page(&root(), None, 10).unwrap();
        let mut seen: Vec<(String, String, String, String)> = page
            .entries
            .iter()
            .filter(|entry| entry.actor.starts_with("panel:"))
            .map(|entry| {
                (
                    entry.actor.clone(),
                    entry.operation.clone().unwrap_or_default(),
                    entry.outcome.clone(),
                    entry.result.clone().unwrap_or_default(),
                )
            })
            .collect();
        seen.reverse();
        let expected = [
            ("panel:ana", "panel.login", "allowed", "ok"),
            (
                "panel:desconhecido",
                "panel.login_failed",
                "denied",
                "unauthorized",
            ),
            ("panel:ana", "panel.logout", "allowed", "ok"),
        ];
        assert_eq!(seen.len(), expected.len(), "{seen:?}");
        for (got, want) in seen.iter().zip(expected) {
            assert_eq!(
                (
                    got.0.as_str(),
                    got.1.as_str(),
                    got.2.as_str(),
                    got.3.as_str()
                ),
                want
            );
        }
        assert!(fx.manager.audit_verify(&root()).unwrap().ok);
    }
}
