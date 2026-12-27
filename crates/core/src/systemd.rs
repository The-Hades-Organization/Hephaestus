//! Driver systemd atrás de um trait, para testar sem systemd. O driver D-Bus fica no daemon; aqui
//! ficam o contrato, a geração da unit e a leitura da cgroup.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::app::{App, ObservedState};
use crate::error::CoreError;
use crate::layout::AppLayout;
use hephaestus_api::tr;

const UNIT_PREFIX: &str = "hephaestus-";
const CGROUP_READ_CAP: u64 = 4096;
/// Janela e teto de inicializações da unit: os mesmos valores padrão do systemd, escritos na unit
/// para não depender do `DefaultStartLimit*` do host (`docs/decisions.md`).
const START_LIMIT_INTERVAL_SECS: u32 = 10;
const START_LIMIT_BURST: u32 = 5;
/// `TimeoutStopSec` das units que não são de slot: o app recebe `SIGTERM` e tem este prazo.
pub const DEFAULT_STOP_TIMEOUT_SECS: u32 = 30;
/// Unit guarda-chuva do PostgreSQL do host (pacote Debian/Ubuntu): `Wants=` a liga e `After=` ordena depois
/// dos clusters, porque `postgresql@<versão>-<cluster>.service` declara `Before=postgresql.service`. Assim
/// não se fixa o nome do cluster (`16-main`).
pub const DATABASE_SERVICE: &str = "postgresql.service";

pub fn unit_name(app: &crate::app::AppName) -> String {
    format!("{UNIT_PREFIX}{app}.service")
}

/// Template das instâncias 1.. do app (`hephaestus-<app>@.service`). A instância 0 segue na unit
/// original, então um app de uma instância só nunca depende do template.
pub fn template_unit_name(app: &crate::app::AppName) -> String {
    format!("{UNIT_PREFIX}{app}@.service")
}

/// Unit da instância `index`: a 0 é `hephaestus-<app>.service`, as demais são `hephaestus-<app>@<i>.service`.
pub fn instance_unit_name(app: &crate::app::AppName, index: usize) -> String {
    if index == 0 {
        unit_name(app)
    } else {
        format!("{UNIT_PREFIX}{app}@{index}.service")
    }
}

/// Unit do slot: o `a` é a unit original, o `b` é `hephaestus-<app>-b.service`. O deploy sem
/// downtime sobe a release nova no slot parado e a rota passa para ele.
pub fn slot_unit_name(app: &crate::app::AppName, slot: crate::app::Slot) -> String {
    match slot {
        crate::app::Slot::A => unit_name(app),
        crate::app::Slot::B => format!("{UNIT_PREFIX}{app}-b.service"),
    }
}

/// Unit da instância `index` do app, seguindo o slot ativo na instância 0.
pub fn app_instance_unit(app: &App, index: usize) -> String {
    if index == 0 {
        slot_unit_name(&app.name, app.active_slot)
    } else {
        instance_unit_name(&app.name, index)
    }
}

/// Subdiretório do app com um arquivo `<i>.env` por instância 1.., que leva só `PORT=`.
pub const INSTANCE_ENV_DIR: &str = "instances";

/// Conteúdo do arquivo de porta de uma instância.
pub fn instance_env(port: u16) -> String {
    format!("PORT={port}\n")
}

/// Estado cru de uma unit, como o systemd o devolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitStatus {
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
}

/// Estado observado a partir do `ActiveState`. Unit que não carregou fica `Unknown`.
pub fn observed_from(status: &UnitStatus) -> ObservedState {
    if status.load_state != "loaded" {
        return ObservedState::Unknown;
    }
    match status.active_state.as_str() {
        "active" | "reloading" => ObservedState::Running,
        "inactive" => ObservedState::Stopped,
        "failed" => ObservedState::Failed,
        "activating" | "deactivating" | "maintenance" => ObservedState::Transitioning,
        _ => ObservedState::Unknown,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResourceUsage {
    pub memory_bytes: Option<u64>,
    pub cpu_usage_usec: Option<u64>,
}

/// Detalhes opcionais de uma unit: o que o painel mostra além do estado. Cada campo ausente é
/// "indisponível", nunca zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnitDetails {
    /// `NRestarts` do systemd.
    pub restarts: Option<u32>,
    /// `ExecMainStatus`: código de saída do processo principal.
    pub exit_code: Option<i32>,
    /// `ActiveEnterTimestamp`, em milissegundos desde a época; ausente se a unit nunca ficou ativa.
    pub active_since_ms: Option<i64>,
    /// O systemd recusou iniciar a unit por reinícios demais (`Result=start-limit-hit`).
    pub start_limit_hit: bool,
}

/// Contrato com o supervisor. Chamadas são síncronas e com timeout dentro do driver.
pub trait ServiceManager: Send + Sync {
    /// Grava a unit (atomicamente) e pede `daemon-reload`.
    fn install_unit(&self, unit: &str, contents: &str) -> Result<(), CoreError>;
    fn start(&self, unit: &str) -> Result<(), CoreError>;
    fn stop(&self, unit: &str) -> Result<(), CoreError>;
    fn restart(&self, unit: &str) -> Result<(), CoreError>;
    fn status(&self, unit: &str) -> Result<UnitStatus, CoreError>;
    fn usage(&self, unit: &str) -> ResourceUsage;
    /// Limpa o estado `failed` e o contador de limite de inicialização da unit (`reset-failed`).
    /// Unit que não existe ou não falhou não é erro. Implementação padrão: nada a limpar.
    fn reset_failed(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    /// Para a unit já parada por `stop`, remove o arquivo e recarrega o systemd. Idempotente: unit
    /// sem arquivo não é erro. Implementação padrão: nada a remover.
    fn remove_unit(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    /// Liga a unit no boot (`systemctl enable`). Idempotente. Implementação padrão: nada a ligar.
    fn enable(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    /// Tira a unit do boot (`systemctl disable`). Idempotente, e unit sem arquivo não é erro.
    /// Implementação padrão: nada a desligar.
    fn disable(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    /// Contador `oom_kill` da cgroup da unit (`memory.events`); `None` se não dá para ler.
    /// Implementação padrão: nada disponível.
    fn oom_kills(&self, _unit: &str) -> Option<u64> {
        None
    }
    /// Reinícios, código de saída e "ativa desde". Implementação padrão: nada disponível.
    fn details(&self, _unit: &str) -> UnitDetails {
        UnitDetails::default()
    }
}

/// Texto da unit de um app. Todos os valores interpolados vêm de tipos validados; os caminhos vêm da
/// raiz da configuração, que rejeita espaço, `%`, `$`, `"` e `\` na subida.
/// `with_database`: o app tem banco gerenciado, então a unit espera o PostgreSQL do host no boot.
pub fn render_unit(app: &App, layout: &AppLayout, with_database: bool) -> String {
    render(app, layout, with_database, &UnitKind::Main)
}

/// Texto do template `hephaestus-<app>@.service`: o mesmo da unit do app (usuário, limites por
/// instância e hardening), com a porta vinda de `instances/%i.env` em vez de `Environment=PORT`.
pub fn render_template_unit(app: &App, layout: &AppLayout, with_database: bool) -> String {
    render(app, layout, with_database, &UnitKind::Template)
}

/// O que muda numa unit de slot: o binário é o da release dada (sem passar pelo link `current`,
/// que só anda depois da troca), a porta é a do slot e `TimeoutStopSec` acompanha a drenagem.
pub struct SlotUnit<'a> {
    pub release_dir: &'a Path,
    pub port: u16,
    pub stop_timeout_secs: u32,
}

/// Texto da unit de um slot: usuário, limites e hardening do app, com `[Install]` (o slot ativo
/// sobe no boot; o parado só é habilitado depois da troca).
pub fn render_slot_unit(
    app: &App,
    layout: &AppLayout,
    with_database: bool,
    slot: &SlotUnit<'_>,
) -> String {
    render(app, layout, with_database, &UnitKind::Slot(slot))
}

enum UnitKind<'a> {
    Main,
    Template,
    Slot(&'a SlotUnit<'a>),
}

fn render(app: &App, layout: &AppLayout, with_database: bool, kind: &UnitKind<'_>) -> String {
    let name = &app.name;
    let app_dir = layout.app_dir.display();
    let data_dir = layout.data_dir.display();
    let exec_dir = match kind {
        UnitKind::Slot(slot) => slot.release_dir.display().to_string(),
        UnitKind::Main | UnitKind::Template => format!("{app_dir}/current"),
    };
    let workdir = if app.workdir_data {
        data_dir.to_string()
    } else {
        exec_dir.clone()
    };
    let ordering = if with_database {
        format!("After=network.target {DATABASE_SERVICE}\nWants={DATABASE_SERVICE}\n")
    } else {
        "After=network.target\n".to_string()
    };
    let (description, port_lines) = match kind {
        UnitKind::Template => (
            tr!(
                "Hephaestus app {name} (instance %i)",
                "Hephaestus app {name} (instância %i)"
            ),
            format!(
                "EnvironmentFile={app_dir}/{INSTANCE_ENV_DIR}/%i.env\n\
                 Environment=HEPHAESTUS_INSTANCE=%i\n"
            ),
        ),
        UnitKind::Main => (
            format!("Hephaestus app {name}"),
            format!("Environment=PORT={}\n", app.port),
        ),
        UnitKind::Slot(slot) => (
            format!("Hephaestus app {name} (slot)"),
            format!("Environment=PORT={}\n", slot.port),
        ),
    };
    let stop_timeout = match kind {
        UnitKind::Slot(slot) => slot.stop_timeout_secs,
        UnitKind::Main | UnitKind::Template => DEFAULT_STOP_TIMEOUT_SECS,
    };
    let install = "\n[Install]\nWantedBy=multi-user.target\n";
    format!(
        "[Unit]\n\
         Description={description}\n\
         {ordering}\
         StartLimitIntervalSec={limit_interval}\n\
         StartLimitBurst={limit_burst}\n\
         \n\
         [Service]\n\
         Type=simple\n\
         User={user}\n\
         WorkingDirectory={workdir}\n\
         ExecStart={exec_dir}/{name}\n\
         EnvironmentFile={env}\n\
         {port_lines}\
         Environment=HEPHAESTUS_DATA_DIR={data_dir}\n\
         Environment=HOME={data_dir}\n\
         Restart=on-failure\n\
         RestartSec=2\n\
         KillSignal=SIGTERM\n\
         TimeoutStopSec={stop_timeout}\n\
         MemoryMax={memory}M\n\
         CPUQuota={cpu}%\n\
         ProtectSystem=strict\n\
         ProtectHome=true\n\
         NoNewPrivileges=true\n\
         PrivateTmp=true\n\
         PrivateDevices=true\n\
         ReadWritePaths={data_dir}\n\
         {install}",
        user = app.linux_user,
        env = layout.env_file.display(),
        memory = app.limits.memory_max_mb,
        cpu = app.limits.cpu_quota_percent,
        limit_interval = START_LIMIT_INTERVAL_SECS,
        limit_burst = START_LIMIT_BURST,
    )
}

/// Lê uso de memória e CPU da cgroup da unit (cgroup v2).
#[derive(Debug, Clone)]
pub struct CgroupReader {
    root: PathBuf,
}

impl CgroupReader {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn usage(&self, unit: &str) -> ResourceUsage {
        let dir = self.root.join("system.slice").join(unit);
        ResourceUsage {
            memory_bytes: read_small(&dir.join("memory.current"))
                .and_then(|t| t.trim().parse().ok()),
            cpu_usage_usec: read_small(&dir.join("cpu.stat"))
                .and_then(|t| parse_cpu_usage_usec(&t)),
        }
    }
}

impl CgroupReader {
    /// Contador `oom_kill` do `memory.events` da cgroup da unit.
    pub fn oom_kills(&self, unit: &str) -> Option<u64> {
        let dir = self.root.join("system.slice").join(unit);
        read_small(&dir.join("memory.events")).and_then(|text| parse_oom_kills(&text))
    }
}

/// Extrai `oom_kill` de um `memory.events`.
pub fn parse_oom_kills(events: &str) -> Option<u64> {
    events
        .lines()
        .find_map(|line| line.strip_prefix("oom_kill "))
        .and_then(|value| value.trim().parse().ok())
}

pub(crate) fn read_small(path: &std::path::Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(CGROUP_READ_CAP)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Extrai `usage_usec` de um `cpu.stat`.
pub fn parse_cpu_usage_usec(stat: &str) -> Option<u64> {
    stat.lines()
        .find_map(|line| line.strip_prefix("usage_usec "))
        .and_then(|value| value.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppName, Domain, Limits, LinuxUser};
    use crate::layout::AppsRoot;
    use hephaestus_api::DesiredState;

    fn status(load: &str, active: &str) -> UnitStatus {
        UnitStatus {
            load_state: load.into(),
            active_state: active.into(),
            sub_state: String::new(),
        }
    }

    #[test]
    fn oom_kill_counter_is_read_from_memory_events() {
        let events = "low 0\nhigh 0\nmax 3\noom 2\noom_kill 1\noom_group_kill 0\n";
        assert_eq!(parse_oom_kills(events), Some(1));
        assert_eq!(parse_oom_kills("low 0\nmax 3\n"), None);
    }

    #[test]
    fn active_states_map_to_observed() {
        let cases = [
            ("active", ObservedState::Running),
            ("inactive", ObservedState::Stopped),
            ("failed", ObservedState::Failed),
            ("activating", ObservedState::Transitioning),
            ("deactivating", ObservedState::Transitioning),
            ("surprise", ObservedState::Unknown),
        ];
        for (active, expected) in cases {
            assert_eq!(
                observed_from(&status("loaded", active)),
                expected,
                "{active}"
            );
        }
    }

    #[test]
    fn unit_that_did_not_load_is_unknown() {
        assert_eq!(
            observed_from(&status("not-found", "inactive")),
            ObservedState::Unknown
        );
    }

    #[test]
    fn rendered_unit_has_limits_and_hardening() {
        let dir = std::env::temp_dir().join(format!("hephaestus-unit-{}", std::process::id()));
        let root = AppsRoot::open(&dir).unwrap();
        let name = AppName::parse("api").unwrap();
        let app = App {
            linux_user: LinuxUser::default_for(&name).unwrap(),
            name: name.clone(),
            port: 8080,
            limits: Limits::new(64, 50).unwrap(),
            domain: Some(Domain::parse("api.example.com").unwrap()),
            aliases: Vec::new(),
            workdir_data: false,
            extra_ports: Vec::new(),
            active_slot: crate::app::Slot::A,
            desired: DesiredState::Stopped,
            created_at_ms: 0,
        };
        let unit = render_unit(&app, &root.layout(&name).unwrap(), false);
        for needle in [
            "User=hph-api",
            "MemoryMax=64M",
            "CPUQuota=50%",
            "ProtectSystem=strict",
            "NoNewPrivileges=true",
            "StartLimitIntervalSec=10",
            "StartLimitBurst=5",
            "PrivateTmp=true",
            "EnvironmentFile=",
            "Environment=PORT=8080",
            "Environment=HEPHAESTUS_DATA_DIR=",
            "Environment=HOME=",
            "ReadWritePaths=",
            "/data\n",
            "/current/api\n",
        ] {
            assert!(unit.contains(needle), "faltou {needle}");
        }
    }

    #[test]
    fn instance_units_keep_the_original_unit_for_index_zero() {
        let name = AppName::parse("api").unwrap();
        assert_eq!(instance_unit_name(&name, 0), "hephaestus-api.service");
        assert_eq!(instance_unit_name(&name, 2), "hephaestus-api@2.service");
        assert_eq!(template_unit_name(&name), "hephaestus-api@.service");
    }

    #[test]
    fn template_unit_takes_the_port_from_the_instance_file_with_the_same_limits() {
        let dir = std::env::temp_dir().join(format!("hephaestus-unit-tpl-{}", std::process::id()));
        let root = AppsRoot::open(&dir).unwrap();
        let name = AppName::parse("api").unwrap();
        let app = App {
            linux_user: LinuxUser::default_for(&name).unwrap(),
            name: name.clone(),
            port: 8080,
            limits: Limits::new(64, 50).unwrap(),
            domain: None,
            aliases: Vec::new(),
            workdir_data: false,
            extra_ports: vec![20001],
            active_slot: crate::app::Slot::A,
            desired: DesiredState::Stopped,
            created_at_ms: 0,
        };
        let layout = root.layout(&name).unwrap();
        let unit = render_template_unit(&app, &layout, false);
        for needle in [
            "instance %i",
            "/instances/%i.env\n",
            "MemoryMax=64M",
            "CPUQuota=50%",
            "ProtectSystem=strict",
            "NoNewPrivileges=true",
            "User=hph-api",
        ] {
            assert!(unit.contains(needle), "faltou {needle}");
        }
        assert!(!unit.contains("Environment=PORT="), "{unit}");
    }

    #[test]
    fn slot_unit_runs_the_pinned_release_on_its_own_port_with_the_drain_deadline() {
        let dir = std::env::temp_dir().join(format!("hephaestus-unit-cand-{}", std::process::id()));
        let root = AppsRoot::open(&dir).unwrap();
        let name = AppName::parse("api").unwrap();
        let app = App {
            linux_user: LinuxUser::default_for(&name).unwrap(),
            name: name.clone(),
            port: 8080,
            limits: Limits::new(64, 50).unwrap(),
            domain: None,
            aliases: Vec::new(),
            workdir_data: false,
            extra_ports: Vec::new(),
            active_slot: crate::app::Slot::A,
            desired: DesiredState::Stopped,
            created_at_ms: 0,
        };
        let layout = root.layout(&name).unwrap();
        let release = layout.app_dir.join("releases/r2");
        let slot = SlotUnit {
            release_dir: &release,
            port: 20007,
            stop_timeout_secs: 20,
        };
        let unit = render_slot_unit(&app, &layout, false, &slot);
        for needle in [
            "(slot)",
            "TimeoutStopSec=20\n",
            "KillSignal=SIGTERM\n",
            "Environment=PORT=20007\n",
            "MemoryMax=64M",
            "CPUQuota=50%",
            "ProtectSystem=strict",
            "NoNewPrivileges=true",
            "User=hph-api",
        ] {
            assert!(unit.contains(needle), "faltou {needle}");
        }
        assert!(unit.contains(&release.display().to_string()), "{unit}");
        assert!(!unit.contains("/current"), "{unit}");
        assert!(!unit.contains("Environment=PORT=8080"), "{unit}");
    }

    #[test]
    fn unit_of_an_app_with_database_waits_for_the_host_postgres() {
        let dir = std::env::temp_dir().join(format!("hephaestus-unit-db-{}", std::process::id()));
        let root = AppsRoot::open(&dir).unwrap();
        let name = AppName::parse("api").unwrap();
        let app = App {
            linux_user: LinuxUser::default_for(&name).unwrap(),
            name: name.clone(),
            port: 8080,
            limits: Limits::new(64, 50).unwrap(),
            domain: None,
            aliases: Vec::new(),
            workdir_data: false,
            extra_ports: Vec::new(),
            active_slot: crate::app::Slot::A,
            desired: DesiredState::Stopped,
            created_at_ms: 0,
        };
        let layout = root.layout(&name).unwrap();
        let with = render_unit(&app, &layout, true);
        assert!(
            with.contains("After=network.target postgresql.service\n"),
            "{with}"
        );
        assert!(with.contains("Wants=postgresql.service\n"), "{with}");
        let without = render_unit(&app, &layout, false);
        assert!(!without.contains("postgresql"), "{without}");
        assert!(without.contains("After=network.target\n"));
    }

    #[test]
    fn working_directory_is_current_unless_the_app_asks_for_data() {
        let dir = std::env::temp_dir().join(format!("hephaestus-unit-wd-{}", std::process::id()));
        let root = AppsRoot::open(&dir).unwrap();
        let name = AppName::parse("api").unwrap();
        let layout = root.layout(&name).unwrap();
        let mut app = App {
            linux_user: LinuxUser::default_for(&name).unwrap(),
            name: name.clone(),
            port: 8080,
            limits: Limits::new(64, 50).unwrap(),
            domain: None,
            aliases: Vec::new(),
            workdir_data: false,
            extra_ports: Vec::new(),
            active_slot: crate::app::Slot::A,
            desired: DesiredState::Stopped,
            created_at_ms: 0,
        };
        let line = |unit: &str| {
            unit.lines()
                .find(|l| l.starts_with("WorkingDirectory="))
                .unwrap()
                .to_string()
        };
        let default = line(&render_unit(&app, &layout, false));
        assert!(default.ends_with("/api/current"), "{default}");
        app.workdir_data = true;
        let unit = render_unit(&app, &layout, false);
        assert!(line(&unit).ends_with("/api/data"), "{}", line(&unit));
        assert!(
            unit.contains("/current/api\n"),
            "ExecStart segue na release"
        );
    }

    #[test]
    fn cpu_stat_parsing_finds_usage() {
        assert_eq!(
            parse_cpu_usage_usec("usage_usec 1234\nuser_usec 1\n"),
            Some(1234)
        );
        assert_eq!(parse_cpu_usage_usec("user_usec 1\n"), None);
        assert_eq!(parse_cpu_usage_usec("usage_usec x\n"), None);
    }

    #[test]
    fn missing_cgroup_gives_empty_usage() {
        let reader = CgroupReader::new(PathBuf::from("/nonexistent-cgroup-root"));
        assert_eq!(reader.usage("x.service"), ResourceUsage::default());
    }
}
