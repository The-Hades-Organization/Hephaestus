//! systemd driver behind a trait, to test without systemd. The D-Bus driver lives in the daemon;
//! here are the contract, the unit generation and the cgroup reading.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::app::{App, ObservedState};
use crate::error::CoreError;
use crate::layout::AppLayout;
use hephaestus_api::tr;

const UNIT_PREFIX: &str = "hephaestus-";
const CGROUP_READ_CAP: u64 = 4096;
/// Start window and start limit of the unit: the same values as the systemd defaults, written in
/// the unit so as not to depend on the host's `DefaultStartLimit*` (`docs/decisions.md`).
const START_LIMIT_INTERVAL_SECS: u32 = 10;
const START_LIMIT_BURST: u32 = 5;
/// `TimeoutStopSec` of the units that are not slot units: the app gets `SIGTERM` and has this long.
pub const DEFAULT_STOP_TIMEOUT_SECS: u32 = 30;
/// Umbrella unit of the host's PostgreSQL (Debian/Ubuntu package): `Wants=` pulls it in and
/// `After=` orders after the clusters, because `postgresql@<version>-<cluster>.service` declares
/// `Before=postgresql.service`. This way the cluster name (`16-main`) is not hard-coded.
pub const DATABASE_SERVICE: &str = "postgresql.service";

pub fn unit_name(app: &crate::app::AppName) -> String {
    format!("{UNIT_PREFIX}{app}.service")
}

/// Template of the app's instances 1.. (`hephaestus-<app>@.service`). Instance 0 stays on the
/// original unit, so a single-instance app never depends on the template.
pub fn template_unit_name(app: &crate::app::AppName) -> String {
    format!("{UNIT_PREFIX}{app}@.service")
}

/// Unit of instance `index`: 0 is `hephaestus-<app>.service`, the others are
/// `hephaestus-<app>@<i>.service`.
pub fn instance_unit_name(app: &crate::app::AppName, index: usize) -> String {
    if index == 0 {
        unit_name(app)
    } else {
        format!("{UNIT_PREFIX}{app}@{index}.service")
    }
}

/// Unit of the slot: `a` is the original unit, `b` is `hephaestus-<app>-b.service`. A deploy
/// without downtime starts the new release in the stopped slot and the route moves to it.
pub fn slot_unit_name(app: &crate::app::AppName, slot: crate::app::Slot) -> String {
    match slot {
        crate::app::Slot::A => unit_name(app),
        crate::app::Slot::B => format!("{UNIT_PREFIX}{app}-b.service"),
    }
}

/// Unit of the app's instance `index`, following the active slot for instance 0.
pub fn app_instance_unit(app: &App, index: usize) -> String {
    if index == 0 {
        slot_unit_name(&app.name, app.active_slot)
    } else {
        instance_unit_name(&app.name, index)
    }
}

/// Subdirectory of the app with one `<i>.env` file per instance 1.., which holds only `PORT=`.
pub const INSTANCE_ENV_DIR: &str = "instances";

/// Contents of the port file of an instance.
pub fn instance_env(port: u16) -> String {
    format!("PORT={port}\n")
}

/// Raw state of a unit, as systemd returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitStatus {
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
}

/// Observed state derived from `ActiveState`. A unit that did not load is `Unknown`.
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

/// Optional details of a unit: what the panel shows besides the state. Each missing field means
/// "unavailable", never zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnitDetails {
    /// systemd's `NRestarts`.
    pub restarts: Option<u32>,
    /// `ExecMainStatus`: exit code of the main process.
    pub exit_code: Option<i32>,
    /// `ActiveEnterTimestamp`, in milliseconds since the epoch; missing if the unit was never active.
    pub active_since_ms: Option<i64>,
    /// systemd refused to start the unit because of too many restarts (`Result=start-limit-hit`).
    pub start_limit_hit: bool,
}

/// Contract with the supervisor. Calls are synchronous and have a timeout inside the driver.
pub trait ServiceManager: Send + Sync {
    /// Writes the unit (atomically) and asks for `daemon-reload`.
    fn install_unit(&self, unit: &str, contents: &str) -> Result<(), CoreError>;
    fn start(&self, unit: &str) -> Result<(), CoreError>;
    fn stop(&self, unit: &str) -> Result<(), CoreError>;
    fn restart(&self, unit: &str) -> Result<(), CoreError>;
    fn status(&self, unit: &str) -> Result<UnitStatus, CoreError>;
    fn usage(&self, unit: &str) -> ResourceUsage;
    /// Clears the unit's `failed` state and start limit counter (`reset-failed`). A unit that does
    /// not exist or did not fail is not an error. Default implementation: nothing to clear.
    fn reset_failed(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    /// For a unit already stopped by `stop`, removes the file and reloads systemd. Idempotent: a
    /// unit without a file is not an error. Default implementation: nothing to remove.
    fn remove_unit(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    /// Enables the unit at boot (`systemctl enable`). Idempotent. Default implementation: nothing to enable.
    fn enable(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    /// Takes the unit out of the boot (`systemctl disable`). Idempotent, and a unit without a file
    /// is not an error. Default implementation: nothing to disable.
    fn disable(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    /// `oom_kill` counter of the unit's cgroup (`memory.events`); `None` if it cannot be read.
    /// Default implementation: nothing available.
    fn oom_kills(&self, _unit: &str) -> Option<u64> {
        None
    }
    /// Restarts, exit code and "active since". Default implementation: nothing available.
    fn details(&self, _unit: &str) -> UnitDetails {
        UnitDetails::default()
    }
}

/// Text of an app's unit. Every interpolated value comes from a validated type; the paths come from
/// the configured root, which rejects space, `%`, `$`, `"` and `\` at startup. `with_database`: the
/// app has a managed database, so the unit waits for the host's PostgreSQL at boot.
pub fn render_unit(app: &App, layout: &AppLayout, with_database: bool) -> String {
    render(app, layout, with_database, &UnitKind::Main)
}

/// Text of the `hephaestus-<app>@.service` template: the same as the app's unit (user, per-instance
/// limits and hardening), with the port coming from `instances/%i.env` instead of `Environment=PORT`.
pub fn render_template_unit(app: &App, layout: &AppLayout, with_database: bool) -> String {
    render(app, layout, with_database, &UnitKind::Template)
}

/// What changes in a slot unit: the binary is that of the given release (not through the `current` link,
/// which only moves after the switch), the port is the slot's and `TimeoutStopSec` follows the drain.
pub struct SlotUnit<'a> {
    pub release_dir: &'a Path,
    pub port: u16,
    pub stop_timeout_secs: u32,
}

/// Text of a slot's unit: the app's user, limits and hardening, with `[Install]` (the active slot
/// starts at boot; the stopped one is only enabled after the switch).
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

/// Reads memory and CPU usage from the unit's cgroup (cgroup v2).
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
    /// `oom_kill` counter from the `memory.events` of the unit's cgroup.
    pub fn oom_kills(&self, unit: &str) -> Option<u64> {
        let dir = self.root.join("system.slice").join(unit);
        read_small(&dir.join("memory.events")).and_then(|text| parse_oom_kills(&text))
    }
}

/// Extracts `oom_kill` from a `memory.events`.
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

/// Extracts `usage_usec` from a `cpu.stat`.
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
