//! Restore of the managed database of an app that a deploy without downtime left in slot `b`, and the operations
//! that wait for the app's lock.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hephaestus_api::{
    BackupKind, ControlAction, DeployOptionsRequest, EnvChange, LimitsRequest, RemoveAppRequest,
    RestoreRequest, RestoreView,
};

use super::ops_tests::{
    Fixture, HOST, SLOT_A, SLOT_B, begin, binary, domain, header, live_with_domain, publish, root,
    sha_of,
};
use crate::app::{AppName, DesiredState, Limits, LinuxUser, NewApp};
use crate::error::CoreError;
use crate::postgres::backups::RetentionPolicy;
use crate::postgres::runner::{CommandOutput, CommandRunner, CommandSpec, RunError};
use crate::postgres::secret::Password;
use crate::postgres::secret::tests::CountingRandom;
use crate::postgres::service::PostgresService;
use crate::postgres::{DbIdent, DbStatus, HealthProbe, PgAdmin, PostgresSettings};

type Calls = Arc<Mutex<Vec<String>>>;

/// Writes each dump and restore to the same list as the fake systemd.
struct RecordingAdmin(Calls);

impl PgAdmin for RecordingAdmin {
    fn status(&self, _: &DbIdent) -> Result<DbStatus, CoreError> {
        Ok(DbStatus {
            role_exists: true,
            size_bytes: Some(4096),
        })
    }
    fn provision(&self, _: &DbIdent, _: &DbStatus, _: &Password) -> Result<(), CoreError> {
        Ok(())
    }
    fn dump(&self, _: &DbIdent, dest: &Path) -> Result<(), CoreError> {
        self.0.lock().unwrap().push("dump".into());
        std::fs::write(dest, b"dump")?;
        Ok(())
    }
    fn drop_database(&self, _: &DbIdent) -> Result<(), CoreError> {
        Ok(())
    }
    fn restore(&self, _: &DbIdent, source: &Path) -> Result<(), CoreError> {
        let safety = source
            .to_string_lossy()
            .contains(BackupKind::PreRestore.as_str());
        let what = if safety { "safety dump" } else { "backup" };
        self.0.lock().unwrap().push(format!("restore {what}"));
        Ok(())
    }
}

struct RecordingHealth {
    calls: Calls,
    healthy: bool,
}

impl HealthProbe for RecordingHealth {
    fn wait_healthy(&self, port: u16, _: u32) -> bool {
        self.calls.lock().unwrap().push(format!("health {port}"));
        self.healthy
    }
}

struct NoRunner;

impl CommandRunner for NoRunner {
    fn run(&self, _: &CommandSpec) -> Result<CommandOutput, RunError> {
        Err(RunError::Spawn("no external command in this test".into()))
    }
}

/// App with a database and a backup, running in slot `b` after one deploy without downtime.
fn app_in_slot_b(healthy: bool) -> (Fixture, String) {
    let mut fx = live_with_domain();
    publish(&fx, "r2");
    let calls = Arc::clone(&fx.services.calls);
    let settings = PostgresSettings {
        admin_user: "hephaestus".into(),
        socket_dir: "/var/run/postgresql".into(),
        bin_dir: None,
        backup_dir: fx.root.join(".backups"),
        default_backup_hour_utc: 3,
        app_backup_hours: BTreeMap::new(),
        retention: RetentionPolicy {
            daily: 2,
            weekly: 0,
        },
        offsite_command: None,
        offsite_timeout: Duration::from_secs(5),
        command_timeout: Duration::from_secs(5),
        health_attempts: 1,
    };
    let postgres = PostgresService::new(
        settings,
        Arc::new(RecordingAdmin(Arc::clone(&calls))),
        Arc::new(NoRunner),
        Arc::new(RecordingHealth { calls, healthy }),
        Arc::new(CountingRandom::new()),
    )
    .unwrap();
    fx.manager.postgres = Some(Arc::new(postgres));
    let backup = fx.manager.create_backup(&root(), "loja").unwrap().id;
    fx.services.calls.lock().unwrap().clear();
    (fx, backup)
}

fn restore(fx: &Fixture, backup: &str) -> Result<RestoreView, CoreError> {
    fx.manager.restore_database(
        &root(),
        "loja",
        &RestoreRequest {
            backup: backup.to_string(),
            confirm: "loja".to_string(),
        },
    )
}

/// Port of the active slot, the one that the health check has to use.
fn active_port(fx: &Fixture) -> u16 {
    fx.manager.get_app(&root(), "loja").unwrap().port
}

#[test]
fn a_restore_stops_restores_starts_and_checks_the_active_slot() {
    let (fx, backup) = app_in_slot_b(true);
    let view = restore(&fx, &backup).unwrap();
    assert!(view.healthy);
    let expected = [
        format!("stop {SLOT_B}"),
        "dump".to_string(),
        "restore backup".to_string(),
        format!("start {SLOT_B}"),
        format!("health {}", active_port(&fx)),
    ];
    assert_eq!(*fx.services.calls.lock().unwrap(), expected);
}

#[test]
fn an_unhealthy_app_in_slot_b_goes_back_to_the_safety_dump() {
    let (fx, backup) = app_in_slot_b(false);
    let error = restore(&fx, &backup).unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)), "{error:?}");
    let expected = [
        format!("stop {SLOT_B}"),
        "dump".to_string(),
        "restore backup".to_string(),
        format!("start {SLOT_B}"),
        format!("health {}", active_port(&fx)),
        format!("stop {SLOT_B}"),
        "restore safety dump".to_string(),
        format!("start {SLOT_B}"),
    ];
    assert_eq!(*fx.services.calls.lock().unwrap(), expected);
}

#[test]
fn the_safety_dump_waits_for_the_app_to_end() {
    let (fx, backup) = app_in_slot_b(true);
    *fx.services.stop_lag_polls.lock().unwrap() = 2;
    restore(&fx, &backup).unwrap();
    let calls = fx.services.calls.lock().unwrap().clone();
    assert_eq!(
        calls[..3],
        [
            format!("stop {SLOT_B}"),
            format!("stopped {SLOT_B}"),
            "dump".to_string()
        ]
    );
}

#[test]
fn a_restore_right_after_a_stop_waits_and_leaves_the_app_stopped() {
    let (fx, backup) = app_in_slot_b(true);
    *fx.services.stop_lag_polls.lock().unwrap() = 5;
    fx.manager
        .control_app(&root(), "loja", ControlAction::Stop)
        .unwrap();
    fx.services.calls.lock().unwrap().clear();
    restore(&fx, &backup).unwrap();
    let expected = [
        format!("stop {SLOT_B}"),
        format!("stopped {SLOT_B}"),
        "dump".to_string(),
        "restore backup".to_string(),
    ];
    assert_eq!(*fx.services.calls.lock().unwrap(), expected);
}

#[test]
fn an_app_between_two_crashes_is_stopped_and_checked() {
    let (fx, backup) = app_in_slot_b(true);
    // One `status` that is neither running nor stopped, as between two attempts of systemd.
    let between = std::collections::HashMap::from([(SLOT_B.to_string(), 1)]);
    *fx.services.stopping.lock().unwrap() = between;
    restore(&fx, &backup).unwrap();
    let expected = [
        format!("stop {SLOT_B}"),
        format!("stopped {SLOT_B}"),
        "dump".to_string(),
        "restore backup".to_string(),
        format!("start {SLOT_B}"),
        format!("health {}", active_port(&fx)),
    ];
    assert_eq!(*fx.services.calls.lock().unwrap(), expected);
}

#[test]
fn an_app_that_systemd_gave_up_on_starts_again_and_is_checked() {
    let (fx, backup) = app_in_slot_b(true);
    *fx.services.gave_up.lock().unwrap() = Some(SLOT_B.to_string());
    restore(&fx, &backup).unwrap();
    let expected = [
        "dump".to_string(),
        "restore backup".to_string(),
        format!("start {SLOT_B}"),
        format!("health {}", active_port(&fx)),
    ];
    assert_eq!(*fx.services.calls.lock().unwrap(), expected);
}

#[test]
fn a_release_left_in_the_other_slot_is_stopped_and_not_started_again() {
    let (fx, backup) = app_in_slot_b(true);
    fx.services
        .active
        .lock()
        .unwrap()
        .insert(SLOT_A.to_string(), true);
    restore(&fx, &backup).unwrap();
    let expected = [
        format!("stop {SLOT_A}"),
        format!("stop {SLOT_B}"),
        "dump".to_string(),
        "restore backup".to_string(),
        format!("start {SLOT_B}"),
        format!("health {}", active_port(&fx)),
    ];
    assert_eq!(*fx.services.calls.lock().unwrap(), expected);
}

#[test]
fn an_old_app_that_owns_the_unit_of_the_other_slot_is_left_alone() {
    let (fx, backup) = app_in_slot_b(true);
    publish(&fx, "r3");
    let old = NewApp {
        name: AppName::parse("loja-b").unwrap(),
        port: 9099,
        linux_user: LinuxUser::parse("hph-loja-b").unwrap(),
        limits: Limits::new(64, 50).unwrap(),
        domain: None,
        workdir_data: false,
    };
    fx.manager
        .db
        .insert_app(&old, DesiredState::Running, 1)
        .unwrap();
    fx.services
        .active
        .lock()
        .unwrap()
        .insert(SLOT_B.to_string(), true);
    fx.services.calls.lock().unwrap().clear();
    restore(&fx, &backup).unwrap();
    let calls = fx.services.calls.lock().unwrap().clone();
    assert_eq!(calls[0], format!("stop {SLOT_A}"));
    assert!(calls.iter().all(|call| !call.contains(SLOT_B)), "{calls:?}");
}

#[test]
fn whatever_moves_the_route_or_the_units_is_refused_during_a_deploy() {
    let (fx, backup) = app_in_slot_b(true);
    let bytes = binary("r3");
    let ticket = begin(&fx, &root(), "loja", "r3", &sha_of(&bytes), "x86_64").unwrap();
    let env = |restart| EnvChange {
        set: BTreeMap::from([("LEVEL".to_string(), "debug".to_string())]),
        unset: Vec::new(),
        restart,
        import: false,
    };
    let limits = LimitsRequest {
        memory_max_mb: Some(96),
        cpu_quota_percent: None,
    };
    let options = DeployOptionsRequest {
        drain_secs: Some(7),
        ..DeployOptionsRequest::default()
    };
    let removal = RemoveAppRequest {
        confirm: "loja".to_string(),
        drop_database: false,
    };
    let (who, manager) = (root(), &fx.manager);
    let cache = header(HOST, "Cache-Control", Some("no-store"));
    let refused: [(&str, Result<(), CoreError>); 13] = [
        ("restore", restore(&fx, &backup).map(drop)),
        (
            "domain",
            manager
                .set_domain(&who, "loja", &domain("new.example.com"))
                .map(drop),
        ),
        ("no domain", manager.clear_domain(&who, "loja").map(drop)),
        (
            "alias",
            manager
                .add_alias(&who, "loja", &domain("www.example.com"))
                .map(drop),
        ),
        (
            "no alias",
            manager
                .remove_alias(&who, "loja", "www.example.com")
                .map(drop),
        ),
        ("header", manager.set_header(&who, "loja", &cache).map(drop)),
        (
            "no header",
            manager
                .unset_header(&who, "loja", HOST, "Cache-Control")
                .map(drop),
        ),
        (
            "options",
            manager.set_deploy_options(&who, "loja", &options).map(drop),
        ),
        (
            "stop",
            manager
                .control_app(&who, "loja", ControlAction::Stop)
                .map(drop),
        ),
        (
            "limits",
            manager.set_limits(&who, "loja", &limits).map(drop),
        ),
        (
            "env with restart",
            manager.change_env(&who, "loja", &env(true)).map(drop),
        ),
        (
            "database",
            manager.provision_database(&who, "loja").map(drop),
        ),
        (
            "remove",
            manager.remove_app(&who, "loja", &removal).map(drop),
        ),
    ];
    for (what, result) in refused {
        assert!(
            matches!(result, Err(CoreError::Conflict(_))),
            "{what}: {result:?}"
        );
    }
    assert!(fx.services.calls.lock().unwrap().is_empty());
    let names = manager.get_env(&who, "loja").unwrap().vars;
    assert!(
        names.iter().all(|var| var.name != "LEVEL"),
        "the file did not change"
    );
    let app = manager.get_app(&who, "loja").unwrap();
    assert_eq!((app.domain.as_deref(), app.memory_max_mb), (Some(HOST), 64));
    // Without a restart only the file changes, and a deploy does not mind.
    manager.change_env(&who, "loja", &env(false)).unwrap();

    // Once the deploy ends, the same requests go through: nothing kept the lock or asks for it twice.
    drop(ticket);
    manager.set_header(&who, "loja", &cache).unwrap();
    manager.set_deploy_options(&who, "loja", &options).unwrap();
    manager.set_limits(&who, "loja", &limits).unwrap();
    manager.change_env(&who, "loja", &env(true)).unwrap();
    for action in [
        ControlAction::Restart,
        ControlAction::Stop,
        ControlAction::Start,
    ] {
        manager.control_app(&who, "loja", action).unwrap();
    }
    manager
        .add_alias(&who, "loja", &domain("www.example.com"))
        .unwrap();
    manager.clear_domain(&who, "loja").unwrap();
    restore(&fx, &backup).unwrap();
    manager.remove_app(&who, "loja", &removal).unwrap();
}
