//! Tests of `Manager`'s deploy operations, with fakes in place of systemd, health, migration and Caddy.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hephaestus_api::{
    AuditEntryView, CertificateState, CertificateView, CreateAppRequest, DeployOutcome,
    DeployReport, DeployStrategy, DeployStrategyRequest, DesiredState, DomainRequest, GrantChange,
    RollbackRequest, StrategySource,
};
use sha2::{Digest, Sha256};

use super::elf::fake_elf;
use super::http::{HealthProbe, LoopbackUrl};
use super::migrate::{
    CheckOutcome, MigrationCheck, MigrationReport, MigrationRun, MigrationRunner,
};
use super::ops::{ReleaseHeaders, UploadTicket};
use super::upload::{UploadError, UploadSession, hex};
use super::{AppDeployConfig, AppLocks, DeployRuntime, DeploySettings, HealthPolicy};
use crate::actor::{Actor, Caller};
use crate::app::{Arch, LinuxUser};
use crate::authz::ROLE_READER;
use crate::caddy::CaddyAdmin;
use crate::certificates::{CertificateProbe, ProxyDown, without_certificate};
use crate::error::CoreError;
use crate::host::UserProvisioner;
use crate::layout::AppsRoot;
use crate::manager::{Manager, ManagerDeps};
use crate::store::tests::{fixed_clock, memory_db};
use crate::systemd::{ResourceUsage, ServiceManager, UnitDetails, UnitStatus};

#[derive(Default)]
pub(super) struct FakeServices {
    pub(super) active: Mutex<HashMap<String, bool>>,
    /// Unit that crashed too many times: `failed`, and it does not start until `reset_failed`.
    pub(super) gave_up: Mutex<Option<String>>,
    fail_restart: Mutex<bool>,
    /// `ActiveEnterTimestamp` of the unit; changes when the new instance becomes `active`.
    entered_ms: Mutex<i64>,
    /// `details` queries left until the new instance becomes `active` after a `restart`: the old
    /// process stays up in that interval, as in the real systemd.
    old_instance_polls: Mutex<Option<u32>>,
    restart_lag_polls: Mutex<u32>,
    /// `install <unit>` and `remove <unit>`, in order, and the text of the last installed unit.
    unit_log: Mutex<Vec<String>>,
    last_unit: Mutex<String>,
    fail_start: Mutex<Option<String>>,
    /// `start <unit>`, `stop <unit>` and, when a stop with lag ends, `stopped <unit>`, in order. Other fakes can
    /// write here too, to show the order between them.
    pub(super) calls: Arc<Mutex<Vec<String>>>,
    /// `status` queries that still answer `deactivating` after a `stop`: `StopUnit` only queues the job.
    pub(super) stop_lag_polls: Mutex<u32>,
    pub(super) stopping: Mutex<HashMap<String, u32>>,
}

impl FakeServices {
    fn old_instance_is_serving(&self) -> bool {
        self.old_instance_polls.lock().unwrap().is_some()
    }
}

impl ServiceManager for FakeServices {
    fn install_unit(&self, unit: &str, contents: &str) -> Result<(), CoreError> {
        self.unit_log
            .lock()
            .unwrap()
            .push(format!("install {unit}"));
        *self.last_unit.lock().unwrap() = contents.to_string();
        Ok(())
    }
    fn remove_unit(&self, unit: &str) -> Result<(), CoreError> {
        self.unit_log.lock().unwrap().push(format!("remove {unit}"));
        Ok(())
    }
    fn start(&self, unit: &str) -> Result<(), CoreError> {
        if self.fail_start.lock().unwrap().as_deref() == Some(unit) {
            return Err(CoreError::Unavailable("não iniciou".into()));
        }
        self.calls.lock().unwrap().push(format!("start {unit}"));
        if self.gave_up.lock().unwrap().as_deref() == Some(unit) {
            return Err(CoreError::Unavailable("start limit hit".into()));
        }
        self.active.lock().unwrap().insert(unit.to_string(), true);
        Ok(())
    }
    fn stop(&self, unit: &str) -> Result<(), CoreError> {
        self.calls.lock().unwrap().push(format!("stop {unit}"));
        let lag = *self.stop_lag_polls.lock().unwrap();
        if lag > 0 {
            self.stopping.lock().unwrap().insert(unit.to_string(), lag);
        }
        self.active.lock().unwrap().insert(unit.to_string(), false);
        Ok(())
    }
    fn restart(&self, unit: &str) -> Result<(), CoreError> {
        if *self.fail_restart.lock().unwrap() {
            return Err(CoreError::Unavailable("dbus fora".into()));
        }
        let lag = *self.restart_lag_polls.lock().unwrap();
        if lag == 0 {
            *self.entered_ms.lock().unwrap() += 1;
        } else {
            *self.old_instance_polls.lock().unwrap() = Some(lag);
        }
        self.start(unit)
    }
    fn details(&self, _unit: &str) -> UnitDetails {
        let mut pending = self.old_instance_polls.lock().unwrap();
        match pending.as_mut() {
            Some(0) => {
                *pending = None;
                *self.entered_ms.lock().unwrap() += 1;
            }
            Some(left) => *left -= 1,
            None => {}
        }
        UnitDetails {
            active_since_ms: Some(*self.entered_ms.lock().unwrap()),
            ..UnitDetails::default()
        }
    }
    fn reset_failed(&self, unit: &str) -> Result<(), CoreError> {
        let mut gave_up = self.gave_up.lock().unwrap();
        if gave_up.as_deref() == Some(unit) {
            *gave_up = None;
        }
        Ok(())
    }
    fn status(&self, unit: &str) -> Result<UnitStatus, CoreError> {
        if self.gave_up.lock().unwrap().as_deref() == Some(unit) {
            return Ok(UnitStatus {
                load_state: "loaded".into(),
                active_state: "failed".into(),
                sub_state: String::new(),
            });
        }
        let mut stopping = self.stopping.lock().unwrap();
        match stopping.get_mut(unit) {
            Some(0) => {
                stopping.remove(unit);
                self.calls.lock().unwrap().push(format!("stopped {unit}"));
            }
            Some(left) => {
                *left -= 1;
                return Ok(UnitStatus {
                    load_state: "loaded".into(),
                    active_state: "deactivating".into(),
                    sub_state: String::new(),
                });
            }
            None => {}
        }
        let active = self.active.lock().unwrap().get(unit).copied() == Some(true);
        Ok(UnitStatus {
            load_state: "loaded".into(),
            active_state: if active { "active" } else { "inactive" }.into(),
            sub_state: String::new(),
        })
    }
    fn usage(&self, _unit: &str) -> ResourceUsage {
        ResourceUsage::default()
    }
}

struct FakeUsers;

impl UserProvisioner for FakeUsers {
    fn ensure_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
        Ok(())
    }
}

/// Queued health answers; an empty queue answers 200.
#[derive(Default)]
struct ScriptedProbe {
    replies: Mutex<VecDeque<Result<u16, String>>>,
    watched: Mutex<Option<Arc<FakeServices>>>,
    /// How many probes arrived while the old process was still serving.
    answered_by_old: AtomicU32,
    /// URL of each probe, in order.
    urls: Mutex<Vec<String>>,
}

impl ScriptedProbe {
    fn push(&self, reply: Result<u16, String>) {
        self.replies.lock().unwrap().push_back(reply);
    }
}

impl HealthProbe for ScriptedProbe {
    fn get(&self, url: &LoopbackUrl, _timeout: Duration) -> Result<u16, String> {
        self.urls.lock().unwrap().push(url.as_text());
        if let Some(services) = self.watched.lock().unwrap().as_ref()
            && services.old_instance_is_serving()
        {
            self.answered_by_old.fetch_add(1, Ordering::Relaxed);
        }
        self.replies.lock().unwrap().pop_front().unwrap_or(Ok(200))
    }
}

#[derive(Default)]
struct FakeMigration {
    next: Mutex<Option<Result<MigrationReport, CoreError>>>,
    runs: Mutex<u32>,
    check: Mutex<Option<CheckOutcome>>,
}

impl MigrationRunner for FakeMigration {
    fn run(&self, _run: &MigrationRun) -> Result<MigrationReport, CoreError> {
        *self.runs.lock().unwrap() += 1;
        self.next.lock().unwrap().take().unwrap_or_else(|| {
            Ok(MigrationReport {
                success: true,
                output: String::new(),
                reason: None,
            })
        })
    }

    fn check(&self, _run: &MigrationRun, _check: &MigrationCheck) -> CheckOutcome {
        self.check
            .lock()
            .unwrap()
            .take()
            .unwrap_or(CheckOutcome::Checked(Vec::new()))
    }
}

/// Knows `app.example.com`. At a `down.` host the proxy is gone, `slow.` runs out of time and the others
/// have no certificate.
struct FakeCertificates;

impl CertificateProbe for FakeCertificates {
    fn probe(
        &self,
        host: &crate::app::Domain,
        _timeout: Duration,
    ) -> Result<CertificateView, ProxyDown> {
        Ok(without_certificate(match host.as_str() {
            "app.example.com" => CertificateState::Valid,
            "slow.example.com" => CertificateState::Unreachable,
            name if name.starts_with("down.") => return Err(ProxyDown),
            _ => CertificateState::Missing,
        }))
    }
}

#[derive(Default)]
struct FakeCaddy {
    refuse: Mutex<bool>,
    /// Refuses only the `n`-th call to `set_route` (1 is the first), counted from now.
    refuse_nth: Mutex<Option<usize>>,
    calls: Mutex<Vec<String>>,
    /// Ports of each `set_route`, in order.
    ports: Mutex<Vec<Vec<u16>>>,
}

impl CaddyAdmin for FakeCaddy {
    fn set_route(
        &self,
        app: &crate::app::AppName,
        domains: &[crate::app::Domain],
        upstreams: &crate::caddy::Upstreams,
        headers: &[crate::headers::ResponseHeader],
    ) -> Result<(), CoreError> {
        let hosts: Vec<&str> = domains.iter().map(|d| d.as_str()).collect();
        let mut call = format!("set {app} {}", hosts.join(","));
        for header in headers {
            call.push_str(&format!(
                " [{} {}={}]",
                header.host,
                header.name,
                header.value.as_deref().unwrap_or("-")
            ));
        }
        self.calls.lock().unwrap().push(call);
        self.ports.lock().unwrap().push(upstreams.ports.clone());
        if let Some(nth) = self.refuse_nth.lock().unwrap().as_mut() {
            *nth -= 1;
            if *nth == 0 {
                return Err(CoreError::Unavailable("caddy recusou".into()));
            }
        }
        if *self.refuse.lock().unwrap() {
            return Err(CoreError::Unavailable("caddy recusou".into()));
        }
        Ok(())
    }
    fn remove_route(&self, app: &crate::app::AppName) -> Result<(), CoreError> {
        self.calls.lock().unwrap().push(format!("remove {app}"));
        Ok(())
    }
}

pub(super) struct Fixture {
    pub(super) manager: Manager,
    pub(super) services: Arc<FakeServices>,
    probe: Arc<ScriptedProbe>,
    migration: Arc<FakeMigration>,
    caddy: Arc<FakeCaddy>,
    pub(super) root: std::path::PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).ok();
    }
}

/// One health attempt, without waiting, with `health_url` on the `loja` app.
pub(super) fn settings() -> DeploySettings {
    let mut settings = DeploySettings::new(Arch::X86_64);
    settings.health = HealthPolicy {
        timeout: Duration::from_millis(10),
        attempts: 1,
        interval: Duration::ZERO,
    };
    settings.drain = Duration::ZERO;
    settings.switch_watch = Duration::ZERO;
    settings.apps.insert(
        "loja".to_string(),
        AppDeployConfig {
            health_url: Some(LoopbackUrl::parse("http://127.0.0.1:8080/saude").unwrap()),
            ..AppDeployConfig::default()
        },
    );
    settings
}

fn fixture_with(settings: DeploySettings) -> Fixture {
    fixture_on_port(settings, 8080)
}

fn fixture_on_port(settings: DeploySettings, port: u16) -> Fixture {
    fixture_full(
        settings,
        port,
        Arc::new(crate::deploy::github::NoReleaseSource),
    )
}

pub(super) fn fixture_full(
    settings: DeploySettings,
    port: u16,
    releases: Arc<dyn crate::deploy::github::ReleaseSource>,
) -> Fixture {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let root = std::env::temp_dir().join(format!(
        "hph-deploy-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let services = Arc::new(FakeServices::default());
    let probe = Arc::new(ScriptedProbe::default());
    *probe.watched.lock().unwrap() = Some(services.clone());
    let migration = Arc::new(FakeMigration::default());
    let caddy = Arc::new(FakeCaddy::default());
    let runtime = DeployRuntime {
        settings,
        probe: probe.clone(),
        migrations: migration.clone(),
        caddy: Some(caddy.clone()),
        locks: AppLocks::default(),
        releases,
        connections: Arc::new(crate::deploy::connections::ProcNetCounter),
        certificates: Arc::new(FakeCertificates),
    };
    let manager = Manager::new(ManagerDeps {
        db: memory_db(),
        clock: fixed_clock(),
        apps_root: AppsRoot::open(&root).unwrap(),
        services: services.clone(),
        users: Arc::new(FakeUsers),
        reserved_ports: vec![9090],
    })
    .unwrap()
    .with_deploy(Arc::new(runtime));
    let fx = Fixture {
        manager,
        services,
        probe,
        migration,
        caddy,
        root,
    };
    create_app(&fx, "loja", port);
    fx
}

fn fixture() -> Fixture {
    fixture_with(settings())
}

pub(super) fn root() -> Caller {
    caller(Manager::BOOTSTRAP_ADMIN)
}

pub(super) fn caller(actor: &str) -> Caller {
    Caller {
        actor: Actor::parse(actor).unwrap(),
        request_id: "req-1".to_string(),
    }
}

fn create_app(fx: &Fixture, name: &str, port: u16) {
    fx.manager
        .create_app(
            &root(),
            &CreateAppRequest {
                name: name.to_string(),
                port,
                linux_user: None,
                memory_max_mb: 64,
                cpu_quota_percent: 50,
                domain: None,
                workdir_data: false,
            },
        )
        .unwrap();
}

pub(super) fn trail(fx: &Fixture) -> Vec<AuditEntryView> {
    fx.manager.audit_page(&root(), None, 200).unwrap().entries
}

pub(super) fn operations(fx: &Fixture) -> Vec<String> {
    trail(fx)
        .into_iter()
        .filter_map(|entry| entry.operation)
        .collect()
}

pub(super) fn sha_of(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Valid binary, distinct per version (the sha changes).
pub(super) fn binary(version: &str) -> Vec<u8> {
    let mut bytes = fake_elf(Arch::X86_64);
    bytes.extend_from_slice(version.as_bytes());
    bytes
}

pub(super) fn begin(
    fx: &Fixture,
    caller: &Caller,
    app: &str,
    version: &str,
    sha256: &str,
    arch: &str,
) -> Result<UploadTicket, CoreError> {
    fx.manager.begin_release(
        caller,
        app,
        &ReleaseHeaders {
            version,
            sha256,
            arch,
        },
    )
}

/// Full upload of `bytes` as `version` of the `loja` app, up to the report.
fn publish_bytes(fx: &Fixture, version: &str, bytes: &[u8]) -> Result<DeployReport, CoreError> {
    let ticket = begin(fx, &root(), "loja", version, &sha_of(bytes), "x86_64")?;
    let mut session = UploadSession::create(ticket.temp_path(), ticket.max_bytes()).unwrap();
    session.write(bytes).unwrap();
    let received = session.finish().unwrap();
    fx.manager.finish_release(ticket, &received)
}

pub(super) fn publish(fx: &Fixture, version: &str) -> DeployReport {
    publish_bytes(fx, version, &binary(version)).unwrap()
}

fn current_of(fx: &Fixture) -> Option<String> {
    fx.manager.get_app(&root(), "loja").unwrap().current_release
}

fn versions(fx: &Fixture) -> Vec<String> {
    fx.manager
        .list_releases(&root(), "loja")
        .unwrap()
        .releases
        .into_iter()
        .map(|release| release.version)
        .collect()
}

fn release_dir_exists(fx: &Fixture, version: &str) -> bool {
    fx.root.join("loja").join("releases").join(version).exists()
}

fn give_reader(fx: &Fixture, subject: &str) {
    fx.manager
        .change_grants(
            &root(),
            &GrantChange::AssignRole {
                subject: subject.to_string(),
                role: ROLE_READER.to_string(),
            },
        )
        .unwrap();
}

fn rollback(fx: &Fixture, release: Option<&str>) -> Result<DeployReport, CoreError> {
    fx.manager.rollback_release(
        &root(),
        "loja",
        &RollbackRequest {
            release: release.map(str::to_string),
        },
    )
}

#[test]
fn a_first_deploy_becomes_current_and_the_app_runs() {
    let fx = fixture();
    let report = publish(&fx, "1");
    assert_eq!(report.outcome, DeployOutcome::Activated);
    assert!(report.health_ok);
    assert_eq!(report.current.as_deref(), Some("1"));
    assert_eq!(current_of(&fx).as_deref(), Some("1"));
    let app = fx.manager.get_app(&root(), "loja").unwrap();
    assert_eq!(app.desired_state, DesiredState::Running);
    assert!(operations(&fx).contains(&"deploy.release".to_string()));
}

#[test]
fn the_listing_marks_current_and_carries_size_and_author() {
    let fx = fixture();
    publish(&fx, "1");
    publish(&fx, "2");
    let list = fx.manager.list_releases(&root(), "loja").unwrap();
    assert_eq!(list.releases.len(), 2);
    let newest = &list.releases[0];
    assert_eq!(newest.version, "2");
    assert!(newest.current);
    assert!(!list.releases[1].current);
    assert_eq!(newest.size_bytes, binary("2").len() as u64);
    assert_eq!(newest.published_by.as_deref(), Some("cli:root"));
}

#[test]
fn a_second_deploy_swaps_current_and_keeps_the_previous() {
    let fx = fixture();
    publish(&fx, "1");
    publish(&fx, "2");
    assert_eq!(current_of(&fx).as_deref(), Some("2"));
    let previous = std::fs::read_link(fx.root.join("loja").join("previous")).unwrap();
    assert_eq!(previous.file_name().unwrap(), "1");
    assert!(release_dir_exists(&fx, "1"));
}

#[test]
fn a_failing_health_check_rolls_back_to_the_previous_release() {
    let fx = fixture();
    publish(&fx, "1");
    fx.probe.push(Ok(503));
    let report = publish(&fx, "2");
    assert_eq!(report.outcome, DeployOutcome::RolledBack);
    assert!(!report.health_ok);
    assert_eq!(report.current.as_deref(), Some("1"));
    assert!(report.reason.as_deref().unwrap().contains("503"));
    assert_eq!(current_of(&fx).as_deref(), Some("1"));
    let operations = operations(&fx);
    assert!(operations.contains(&"deploy.auto_rollback".to_string()));
    assert!(operations.contains(&"deploy.release".to_string()));
}

#[test]
fn a_probe_error_is_the_rollback_reason() {
    let fx = fixture();
    publish(&fx, "1");
    fx.probe.push(Err("connection refused".to_string()));
    let report = publish(&fx, "2");
    assert_eq!(report.outcome, DeployOutcome::RolledBack);
    assert_eq!(report.reason.as_deref(), Some("connection refused"));
}

#[test]
fn a_failed_first_deploy_leaves_no_current_and_the_app_stopped() {
    let fx = fixture();
    fx.probe.push(Ok(500));
    let report = publish(&fx, "1");
    assert_eq!(report.outcome, DeployOutcome::RolledBack);
    assert_eq!(report.current, None);
    assert_eq!(current_of(&fx), None);
    let app = fx.manager.get_app(&root(), "loja").unwrap();
    assert_eq!(app.desired_state, DesiredState::Stopped);
    assert_eq!(
        fx.services
            .active
            .lock()
            .unwrap()
            .get("hephaestus-loja.service"),
        Some(&false)
    );
    assert!(operations(&fx).contains(&"deploy.auto_rollback".to_string()));
}

#[test]
fn the_health_check_waits_for_the_new_process_after_a_restart() {
    let fx = fixture();
    publish(&fx, "1");
    *fx.services.restart_lag_polls.lock().unwrap() = 3;
    let report = publish(&fx, "2");
    assert_eq!(report.outcome, DeployOutcome::Activated);
    assert!(report.health_ok);
    assert_eq!(fx.probe.answered_by_old.load(Ordering::Relaxed), 0);
}

#[test]
fn a_rollback_also_waits_for_the_restored_process() {
    let fx = fixture();
    publish(&fx, "1");
    publish(&fx, "2");
    *fx.services.restart_lag_polls.lock().unwrap() = 3;
    let report = rollback(&fx, Some("1")).unwrap();
    assert!(report.health_ok);
    assert_eq!(fx.probe.answered_by_old.load(Ordering::Relaxed), 0);
}

#[test]
fn without_a_health_url_the_unit_being_active_is_the_health() {
    let mut settings = settings();
    settings.apps.clear();
    let fx = fixture_with(settings);
    let report = publish(&fx, "1");
    assert_eq!(report.outcome, DeployOutcome::Activated);
    *fx.services.fail_restart.lock().unwrap() = true;
    assert!(publish_bytes(&fx, "2", &binary("2")).is_err());
}

/// A free port that only starts accepting connections after `delay`, like an app that is slow to start.
fn port_opening_after(delay: Duration) -> u16 {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        std::thread::sleep(Duration::from_secs(10));
        drop(listener);
    });
    port
}

#[test]
fn without_a_health_url_the_deploy_waits_for_the_app_port() {
    let mut settings = settings();
    settings.apps.clear();
    let port = port_opening_after(Duration::from_millis(600));
    let mut fx = fixture_on_port(settings, port);
    fx.manager.port_wait = Duration::from_secs(5);
    let started = std::time::Instant::now();
    let report = publish(&fx, "1");
    assert_eq!(report.outcome, DeployOutcome::Activated);
    assert!(started.elapsed() >= Duration::from_millis(500));
}

#[test]
fn without_a_health_url_a_port_that_never_opens_rolls_the_deploy_back() {
    let mut settings = settings();
    settings.apps.clear();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut fx = fixture_on_port(settings, port);
    fx.manager.port_wait = Duration::from_millis(300);
    let report = publish(&fx, "1");
    assert_eq!(report.outcome, DeployOutcome::RolledBack);
    assert!(!report.health_ok);
}

#[test]
fn a_diverging_sha_is_rejected_and_nothing_is_installed() {
    let fx = fixture();
    let bytes = binary("1");
    let wrong = sha_of(b"outro conteudo");
    let ticket = begin(&fx, &root(), "loja", "1", &wrong, "x86_64").unwrap();
    let mut session = UploadSession::create(ticket.temp_path(), ticket.max_bytes()).unwrap();
    session.write(&bytes).unwrap();
    let received = session.finish().unwrap();
    let error = fx.manager.finish_release(ticket, &received).unwrap_err();
    assert!(matches!(error, CoreError::Invalid(_)));
    assert!(versions(&fx).is_empty());
    assert!(!release_dir_exists(&fx, "1"));
}

#[test]
fn the_wrong_arch_header_is_rejected_before_the_body() {
    let fx = fixture();
    let error = begin(&fx, &root(), "loja", "1", &sha_of(b"x"), "aarch64")
        .err()
        .unwrap();
    assert!(matches!(error, CoreError::Invalid(_)));
    assert!(operations(&fx).contains(&"deploy.release".to_string()));
}

#[test]
fn an_elf_of_another_arch_than_declared_is_rejected() {
    let fx = fixture();
    let error = publish_bytes(&fx, "1", &fake_elf(Arch::Aarch64)).unwrap_err();
    assert!(matches!(error, CoreError::Invalid(_)));
    assert!(versions(&fx).is_empty());
}

#[test]
fn a_file_that_is_not_an_elf_is_rejected() {
    let fx = fixture();
    let error = publish_bytes(&fx, "1", b"#!/bin/sh\necho oi\n").unwrap_err();
    assert!(matches!(error, CoreError::Invalid(_)));
    assert!(versions(&fx).is_empty());
}

#[test]
fn the_size_cap_stops_the_upload_and_frees_the_app() {
    let mut settings = settings();
    settings.max_release_bytes = 100;
    let fx = fixture_with(settings);
    let ticket = begin(&fx, &root(), "loja", "1", &sha_of(b"x"), "x86_64").unwrap();
    assert_eq!(ticket.max_bytes(), 100);
    let mut session = UploadSession::create(ticket.temp_path(), ticket.max_bytes()).unwrap();
    let outcome = session.write(&[0_u8; 200]);
    assert!(matches!(outcome, Err(UploadError::TooLarge)));
    drop(session);
    let temp = ticket.temp_path().to_path_buf();
    fx.manager
        .abort_release(ticket, hephaestus_api::ErrorCode::PayloadTooLarge)
        .unwrap();
    assert!(!temp.exists());
    assert!(begin(&fx, &root(), "loja", "1", &sha_of(b"x"), "x86_64").is_ok());
}

#[test]
fn a_repeated_version_conflicts() {
    let fx = fixture();
    publish(&fx, "1");
    let error = begin(&fx, &root(), "loja", "1", &sha_of(b"x"), "x86_64")
        .err()
        .unwrap();
    assert!(matches!(error, CoreError::Conflict(_)));
}

#[test]
fn only_one_upload_at_a_time_per_app() {
    let fx = fixture();
    let first = begin(&fx, &root(), "loja", "1", &sha_of(b"x"), "x86_64").unwrap();
    let error = begin(&fx, &root(), "loja", "2", &sha_of(b"x"), "x86_64")
        .err()
        .unwrap();
    assert!(matches!(error, CoreError::Conflict(_)));
    drop(first);
    assert!(begin(&fx, &root(), "loja", "2", &sha_of(b"x"), "x86_64").is_ok());
}

#[test]
fn dropping_the_ticket_removes_the_partial_file() {
    let fx = fixture();
    let ticket = begin(&fx, &root(), "loja", "1", &sha_of(b"x"), "x86_64").unwrap();
    let temp = ticket.temp_path().to_path_buf();
    let mut session = UploadSession::create(&temp, ticket.max_bytes()).unwrap();
    session.write(b"parcial").unwrap();
    assert!(temp.exists());
    drop(ticket);
    assert!(!temp.exists());
}

#[test]
fn retention_keeps_the_newest_and_never_current_or_previous() {
    let mut settings = settings();
    settings.retain_releases = 1;
    let fx = fixture_with(settings);
    publish(&fx, "1");
    publish(&fx, "2");
    publish(&fx, "3");
    assert_eq!(versions(&fx), ["3", "2"]);
    assert!(!release_dir_exists(&fx, "1"));
    assert!(release_dir_exists(&fx, "2"));
    assert!(release_dir_exists(&fx, "3"));
}

#[test]
fn a_manual_rollback_without_a_target_goes_to_the_previous() {
    let fx = fixture();
    publish(&fx, "1");
    publish(&fx, "2");
    let report = rollback(&fx, None).unwrap();
    assert_eq!(report.outcome, DeployOutcome::Activated);
    assert!(report.health_ok);
    assert_eq!(report.current.as_deref(), Some("1"));
    assert_eq!(current_of(&fx).as_deref(), Some("1"));
    assert!(operations(&fx).contains(&"deploy.rollback".to_string()));
}

#[test]
fn a_manual_rollback_to_the_current_release_conflicts() {
    let fx = fixture();
    publish(&fx, "1");
    publish(&fx, "2");
    let error = rollback(&fx, Some("2")).unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)));
    assert_eq!(current_of(&fx).as_deref(), Some("2"));
}

#[test]
fn a_rollback_without_a_previous_release_conflicts() {
    let fx = fixture();
    publish(&fx, "1");
    let error = rollback(&fx, None).unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)));
}

#[test]
fn a_rollback_to_an_unknown_release_is_not_found() {
    let fx = fixture();
    publish(&fx, "1");
    publish(&fx, "2");
    let error = rollback(&fx, Some("9")).unwrap_err();
    assert!(matches!(error, CoreError::NotFound));
}

#[test]
fn a_manual_rollback_reports_unhealthy_without_undoing_the_switch() {
    let fx = fixture();
    publish(&fx, "1");
    publish(&fx, "2");
    fx.probe.push(Ok(500));
    let report = rollback(&fx, Some("1")).unwrap();
    assert!(!report.health_ok);
    assert!(report.reason.is_some());
    assert_eq!(current_of(&fx).as_deref(), Some("1"));
}

#[test]
fn a_failed_migration_removes_the_new_release_and_conflicts() {
    let mut settings = settings();
    settings.apps.get_mut("loja").unwrap().migrate = Some(vec!["migrar".to_string()]);
    let fx = fixture_with(settings);
    publish(&fx, "1");
    *fx.migration.next.lock().unwrap() = Some(Ok(MigrationReport {
        success: false,
        output: "erro de esquema".to_string(),
        reason: Some("saiu com código 1".to_string()),
    }));
    let error = publish_bytes(&fx, "2", &binary("2")).unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)));
    assert_eq!(versions(&fx), ["1"]);
    assert!(!release_dir_exists(&fx, "2"));
    assert_eq!(current_of(&fx).as_deref(), Some("1"));
}

#[test]
fn a_successful_migration_runs_before_the_switch_and_reports_its_output() {
    let mut settings = settings();
    settings.apps.get_mut("loja").unwrap().migrate = Some(vec!["migrar".to_string()]);
    let fx = fixture_with(settings);
    *fx.migration.next.lock().unwrap() = Some(Ok(MigrationReport {
        success: true,
        output: "3 tabelas".to_string(),
        reason: None,
    }));
    let report = publish(&fx, "1");
    assert_eq!(report.migration_output.as_deref(), Some("3 tabelas"));
    let audited = serde_json::to_string(&trail(&fx)).unwrap();
    assert!(audited.contains("deploy.release") && !audited.contains("3 tabelas"));
    assert_eq!(*fx.migration.runs.lock().unwrap(), 1);
    assert_eq!(report.outcome, DeployOutcome::Activated);
}

fn checked_fixture(block: bool) -> Fixture {
    let mut settings = settings();
    let app = settings.apps.get_mut("loja").unwrap();
    app.migrate = Some(vec!["migrar".to_string()]);
    app.migration_lint = Some(super::MigrationLint {
        check: MigrationCheck {
            sql: vec!["migrar".to_string(), "--print".to_string()],
            eugene: "/usr/local/bin/eugene".into(),
            ignore: Vec::new(),
        },
        block,
    });
    fixture_with(settings)
}

#[test]
fn a_finding_is_reported_and_the_deploy_goes_on_in_warn() {
    let fx = checked_fixture(false);
    let finding = "line 1: E6 index".to_string();
    *fx.migration.check.lock().unwrap() = Some(CheckOutcome::Checked(vec![finding.clone()]));
    let report = publish(&fx, "1");
    assert_eq!(report.migration_check, [finding]);
    assert_eq!(report.outcome, DeployOutcome::Activated);
    *fx.migration.check.lock().unwrap() = Some(CheckOutcome::Failed("no eugene".to_string()));
    let report = publish(&fx, "2");
    assert!(report.migration_check[0].contains("no eugene"));
    assert_eq!(*fx.migration.runs.lock().unwrap(), 2);
}

#[test]
fn a_finding_or_a_check_that_cannot_run_refuses_the_deploy_in_block() {
    let fx = checked_fixture(true);
    assert!(publish(&fx, "1").migration_check.is_empty());
    for outcome in [
        CheckOutcome::Checked(vec!["line 1: E6 index".to_string()]),
        CheckOutcome::Failed("no eugene".to_string()),
    ] {
        *fx.migration.check.lock().unwrap() = Some(outcome);
        let error = publish_bytes(&fx, "2", &binary("2")).unwrap_err();
        assert!(matches!(error, CoreError::Conflict(_)));
        assert_eq!(versions(&fx), ["1"]);
        assert!(!release_dir_exists(&fx, "2"));
    }
    assert_eq!(
        *fx.migration.runs.lock().unwrap(),
        1,
        "the migration never ran"
    );
    assert_eq!(current_of(&fx).as_deref(), Some("1"));
}

#[test]
fn a_host_that_does_not_answer_does_not_hide_the_next_ones() {
    let fx = fixture();
    let root = caller("cli:root");
    let set = |host: &str| DomainRequest {
        domain: host.to_string(),
    };
    fx.manager
        .set_domain(&root, "loja", &set("slow.example.com"))
        .unwrap();
    fx.manager
        .add_alias(&root, "loja", &set("app.example.com"))
        .unwrap();
    let states: Vec<CertificateState> = fx
        .manager
        .list_domains(&root)
        .unwrap()
        .domains
        .iter()
        .map(|domain| domain.certificate.state)
        .collect();
    assert_eq!(
        states,
        [CertificateState::Unreachable, CertificateState::Valid]
    );
}

#[test]
fn domains_come_with_their_certificates_and_only_for_who_can_read_the_app() {
    let fx = fixture();
    let root = caller("cli:root");
    assert!(fx.manager.list_domains(&root).unwrap().domains.is_empty());
    let set = |host: &str| DomainRequest {
        domain: host.to_string(),
    };
    fx.manager
        .set_domain(&root, "loja", &set("app.example.com"))
        .unwrap();
    for alias in ["new.example.com", "down.example.com", "zz.example.com"] {
        fx.manager.add_alias(&root, "loja", &set(alias)).unwrap();
    }
    let found = fx.manager.list_domains(&root).unwrap().domains;
    let states: Vec<(bool, CertificateState)> = found
        .iter()
        .map(|domain| (domain.primary, domain.certificate.state))
        .collect();
    assert_eq!(states.first(), Some(&(true, CertificateState::Valid)));
    // After a host with no answer the proxy is not asked again.
    let silent = found
        .iter()
        .position(|domain| domain.host == "down.example.com")
        .unwrap();
    assert!(
        states[silent..]
            .iter()
            .all(|(primary, state)| !primary && *state == CertificateState::Unreachable)
    );
    assert_eq!(
        fx.manager.app_domains(&root, "loja").unwrap().domains,
        found
    );

    let stranger = caller("cli:estranho");
    assert!(
        fx.manager
            .list_domains(&stranger)
            .unwrap()
            .domains
            .is_empty()
    );
    assert!(matches!(
        fx.manager.app_domains(&stranger, "loja"),
        Err(CoreError::NotFound)
    ));
}

#[test]
fn readers_cannot_deploy_or_roll_back() {
    let fx = fixture();
    publish(&fx, "1");
    give_reader(&fx, "cli:ana");
    let ana = caller("cli:ana");
    let error = begin(&fx, &ana, "loja", "2", &sha_of(b"x"), "x86_64")
        .err()
        .unwrap();
    assert!(matches!(error, CoreError::Forbidden));
    let error = fx
        .manager
        .rollback_release(&ana, "loja", &RollbackRequest { release: None })
        .unwrap_err();
    assert!(matches!(error, CoreError::Forbidden));
    assert!(fx.manager.list_releases(&ana, "loja").is_ok());
}

#[test]
fn a_stranger_does_not_see_the_app() {
    let fx = fixture();
    let stranger = caller("cli:estranho");
    let error = fx.manager.list_releases(&stranger, "loja").unwrap_err();
    assert!(matches!(error, CoreError::NotFound));
    let error = begin(&fx, &stranger, "loja", "1", &sha_of(b"x"), "x86_64")
        .err()
        .unwrap();
    assert!(matches!(error, CoreError::NotFound));
}

pub(super) fn domain(host: &str) -> DomainRequest {
    DomainRequest {
        domain: host.to_string(),
    }
}

#[test]
fn setting_a_domain_stores_it_and_creates_the_route() {
    let fx = fixture();
    let view = fx
        .manager
        .set_domain(&root(), "loja", &domain("loja.exemplo.com"))
        .unwrap();
    assert_eq!(view.domain.as_deref(), Some("loja.exemplo.com"));
    assert_eq!(
        fx.caddy.calls.lock().unwrap().as_slice(),
        ["set loja loja.exemplo.com"]
    );
    assert!(operations(&fx).contains(&"app.domain_set".to_string()));
}

#[test]
fn a_domain_used_by_another_app_conflicts() {
    let fx = fixture();
    create_app(&fx, "blog", 8081);
    fx.manager
        .set_domain(&root(), "loja", &domain("site.exemplo.com"))
        .unwrap();
    let error = fx
        .manager
        .set_domain(&root(), "blog", &domain("site.exemplo.com"))
        .unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)));
    assert_eq!(fx.manager.get_app(&root(), "blog").unwrap().domain, None);
}

#[test]
fn the_same_app_can_set_its_own_domain_again() {
    let fx = fixture();
    fx.manager
        .set_domain(&root(), "loja", &domain("site.exemplo.com"))
        .unwrap();
    assert!(
        fx.manager
            .set_domain(&root(), "loja", &domain("site.exemplo.com"))
            .is_ok()
    );
}

#[test]
fn a_domain_with_scheme_port_or_uppercase_is_invalid() {
    let fx = fixture();
    for host in [
        "https://loja.exemplo.com",
        "loja.exemplo.com:8443",
        "Loja.Exemplo.com",
        "semponto",
        "-x.exemplo.com",
    ] {
        let error = fx
            .manager
            .set_domain(&root(), "loja", &domain(host))
            .unwrap_err();
        assert!(matches!(error, CoreError::Invalid(_)), "{host}");
    }
    assert!(fx.caddy.calls.lock().unwrap().is_empty());
}

#[test]
fn when_caddy_refuses_the_database_goes_back() {
    let fx = fixture();
    fx.manager
        .set_domain(&root(), "loja", &domain("antigo.exemplo.com"))
        .unwrap();
    *fx.caddy.refuse.lock().unwrap() = true;
    let error = fx
        .manager
        .set_domain(&root(), "loja", &domain("novo.exemplo.com"))
        .unwrap_err();
    assert!(matches!(error, CoreError::Unavailable(_)));
    let app = fx.manager.get_app(&root(), "loja").unwrap();
    assert_eq!(app.domain.as_deref(), Some("antigo.exemplo.com"));
}

#[test]
fn clearing_a_domain_removes_the_route() {
    let fx = fixture();
    fx.manager
        .set_domain(&root(), "loja", &domain("loja.exemplo.com"))
        .unwrap();
    let view = fx.manager.clear_domain(&root(), "loja").unwrap();
    assert_eq!(view.domain, None);
    assert_eq!(
        fx.caddy.calls.lock().unwrap().last().unwrap(),
        "remove loja"
    );
    assert!(operations(&fx).contains(&"app.domain_clear".to_string()));
}

#[test]
fn readers_cannot_change_domains() {
    let fx = fixture();
    give_reader(&fx, "cli:ana");
    let error = fx
        .manager
        .set_domain(&caller("cli:ana"), "loja", &domain("a.exemplo.com"))
        .unwrap_err();
    assert!(matches!(error, CoreError::Forbidden));
}

#[test]
fn an_alias_joins_the_primary_in_one_route_and_can_be_removed() {
    let fx = fixture();
    fx.manager
        .set_domain(&root(), "loja", &domain("loja.exemplo.com"))
        .unwrap();
    let view = fx
        .manager
        .add_alias(&root(), "loja", &domain("www.exemplo.com"))
        .unwrap();
    assert_eq!(view.aliases, ["www.exemplo.com"]);
    assert_eq!(
        fx.caddy.calls.lock().unwrap().last().unwrap(),
        "set loja loja.exemplo.com,www.exemplo.com"
    );
    let view = fx
        .manager
        .remove_alias(&root(), "loja", "www.exemplo.com")
        .unwrap();
    assert!(view.aliases.is_empty());
    assert_eq!(
        fx.caddy.calls.lock().unwrap().last().unwrap(),
        "set loja loja.exemplo.com"
    );
    let ops = operations(&fx);
    assert!(ops.contains(&"app.alias_add".to_string()));
    assert!(ops.contains(&"app.alias_remove".to_string()));
}

#[test]
fn an_alias_needs_a_primary_and_cannot_be_the_primary() {
    let fx = fixture();
    let error = fx
        .manager
        .add_alias(&root(), "loja", &domain("www.exemplo.com"))
        .unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)));
    fx.manager
        .set_domain(&root(), "loja", &domain("loja.exemplo.com"))
        .unwrap();
    let error = fx
        .manager
        .add_alias(&root(), "loja", &domain("loja.exemplo.com"))
        .unwrap_err();
    assert!(matches!(error, CoreError::Invalid(_)));
}

#[test]
fn an_alias_used_by_another_app_conflicts_and_changes_nothing() {
    let fx = fixture();
    create_app(&fx, "blog", 8081);
    fx.manager
        .set_domain(&root(), "blog", &domain("blog.exemplo.com"))
        .unwrap();
    fx.manager
        .add_alias(&root(), "blog", &domain("www.exemplo.com"))
        .unwrap();
    fx.manager
        .set_domain(&root(), "loja", &domain("loja.exemplo.com"))
        .unwrap();
    for host in ["www.exemplo.com", "blog.exemplo.com"] {
        let error = fx
            .manager
            .add_alias(&root(), "loja", &domain(host))
            .unwrap_err();
        assert!(matches!(error, CoreError::Conflict(_)), "{host}");
    }
    assert!(
        fx.manager
            .get_app(&root(), "loja")
            .unwrap()
            .aliases
            .is_empty()
    );
}

#[test]
fn adding_the_same_alias_twice_and_removing_a_missing_one_are_no_ops() {
    let fx = fixture();
    fx.manager
        .set_domain(&root(), "loja", &domain("loja.exemplo.com"))
        .unwrap();
    for _ in 0..2 {
        fx.manager
            .add_alias(&root(), "loja", &domain("www.exemplo.com"))
            .unwrap();
    }
    let sets = fx.caddy.calls.lock().unwrap().len();
    assert_eq!(sets, 2);
    let view = fx
        .manager
        .remove_alias(&root(), "loja", "outro.exemplo.com")
        .unwrap();
    assert_eq!(view.aliases, ["www.exemplo.com"]);
}

#[test]
fn clearing_the_domain_drops_the_aliases_and_caddy_refusal_restores_them() {
    let fx = fixture();
    fx.manager
        .set_domain(&root(), "loja", &domain("loja.exemplo.com"))
        .unwrap();
    fx.manager
        .add_alias(&root(), "loja", &domain("www.exemplo.com"))
        .unwrap();
    *fx.caddy.refuse.lock().unwrap() = true;
    let error = fx
        .manager
        .add_alias(&root(), "loja", &domain("outro.exemplo.com"))
        .unwrap_err();
    assert!(matches!(error, CoreError::Unavailable(_)));
    let app = fx.manager.get_app(&root(), "loja").unwrap();
    assert_eq!(app.aliases, ["www.exemplo.com"]);
    *fx.caddy.refuse.lock().unwrap() = false;
    let view = fx.manager.clear_domain(&root(), "loja").unwrap();
    assert!(view.aliases.is_empty());
}

#[test]
fn readers_cannot_manage_aliases() {
    let fx = fixture();
    give_reader(&fx, "cli:ana");
    let error = fx
        .manager
        .add_alias(&caller("cli:ana"), "loja", &domain("a.exemplo.com"))
        .unwrap_err();
    assert!(matches!(error, CoreError::Forbidden));
}

pub(super) fn header(host: &str, name: &str, value: Option<&str>) -> hephaestus_api::HeaderRequest {
    hephaestus_api::HeaderRequest {
        host: host.to_string(),
        name: name.to_string(),
        value: value.map(str::to_string),
    }
}

fn app_with_domain(fx: &Fixture) {
    fx.manager
        .set_domain(&root(), "loja", &domain("media.exemplo.com"))
        .unwrap();
}

#[test]
fn setting_a_header_stores_it_audits_it_and_rebuilds_the_route_with_it() {
    let fx = fixture();
    app_with_domain(&fx);
    let list = fx
        .manager
        .set_header(
            &root(),
            "loja",
            &header(
                "media.exemplo.com",
                "Access-Control-Allow-Origin",
                Some("*"),
            ),
        )
        .unwrap();
    assert_eq!(list.headers.len(), 1);
    assert_eq!(list.headers[0].name, "access-control-allow-origin");
    assert_eq!(
        fx.caddy.calls.lock().unwrap().last().unwrap(),
        "set loja media.exemplo.com [media.exemplo.com access-control-allow-origin=*]"
    );
    assert!(operations(&fx).contains(&"app.header_set".to_string()));
}

#[test]
fn a_header_outside_the_list_is_refused_with_its_stable_code_and_changes_nothing() {
    let fx = fixture();
    app_with_domain(&fx);
    let calls = fx.caddy.calls.lock().unwrap().len();
    let error = fx
        .manager
        .set_header(
            &root(),
            "loja",
            &header("media.exemplo.com", "Set-Cookie", Some("a=b")),
        )
        .unwrap_err();
    assert_eq!(error.code(), hephaestus_api::ErrorCode::HeaderNotAllowed);
    let error = fx
        .manager
        .set_header(
            &root(),
            "loja",
            &header("media.exemplo.com", "Cache-Control", Some("a\r\nX: y")),
        )
        .unwrap_err();
    assert_eq!(error.code(), hephaestus_api::ErrorCode::HeaderValueInvalid);
    assert_eq!(fx.caddy.calls.lock().unwrap().len(), calls);
    assert!(
        fx.manager
            .list_headers(&root(), "loja")
            .unwrap()
            .headers
            .is_empty()
    );
}

#[test]
fn a_header_value_with_braces_is_refused_and_changes_nothing() {
    let fx = fixture();
    app_with_domain(&fx);
    let calls = fx.caddy.calls.lock().unwrap().len();
    let request = header("media.exemplo.com", "Cache-Control", Some("{a.b}"));
    let error = fx
        .manager
        .set_header(&root(), "loja", &request)
        .unwrap_err();
    assert_eq!(error.code(), hephaestus_api::ErrorCode::HeaderValueInvalid);
    assert_eq!(fx.caddy.calls.lock().unwrap().len(), calls);
}

#[test]
fn a_stored_header_that_is_no_longer_applied_is_listed_and_its_route_rebuilt() {
    let fx = fixture();
    app_with_domain(&fx);
    assert!(fx.manager.ignored_headers().unwrap().is_empty());
    let name = crate::app::AppName::parse("loja").unwrap();
    let stored = crate::headers::ResponseHeader {
        host: crate::app::Domain::parse("media.exemplo.com").unwrap(),
        name: "cache-control".into(),
        value: Some("{a.b}".into()),
    };
    fx.manager.db.put_header(&name, &stored, 1).unwrap();
    let found = fx.manager.ignored_headers().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].1, ["media.exemplo.com: cache-control"]);

    let calls = fx.caddy.calls.lock().unwrap().len();
    *fx.caddy.refuse.lock().unwrap() = true;
    assert!(fx.manager.rebuild_route(&name).is_err());
    *fx.caddy.refuse.lock().unwrap() = false;
    assert!(fx.manager.rebuild_route(&name).unwrap());
    let gone = crate::app::AppName::parse("gone").unwrap();
    assert!(!fx.manager.rebuild_route(&gone).unwrap());
    assert_eq!(fx.caddy.calls.lock().unwrap().len(), calls + 2);
    // The rule stays listed until someone removes it.
    let list = fx.manager.list_headers(&root(), "loja").unwrap();
    assert!(list.headers[0].is_ignored());
    fx.manager
        .unset_header(&root(), "loja", "media.exemplo.com", "cache-control")
        .unwrap();
    assert!(fx.manager.ignored_headers().unwrap().is_empty());
}

#[test]
fn a_header_for_a_host_the_app_does_not_own_conflicts() {
    let fx = fixture();
    app_with_domain(&fx);
    let error = fx
        .manager
        .set_header(
            &root(),
            "loja",
            &header("outro.exemplo.com", "Cache-Control", Some("no-store")),
        )
        .unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)));
}

#[test]
fn a_caddy_refusal_restores_the_previous_headers() {
    let fx = fixture();
    app_with_domain(&fx);
    fx.manager
        .set_header(
            &root(),
            "loja",
            &header("media.exemplo.com", "Cache-Control", Some("no-store")),
        )
        .unwrap();
    *fx.caddy.refuse.lock().unwrap() = true;
    let error = fx
        .manager
        .set_header(
            &root(),
            "loja",
            &header("media.exemplo.com", "Cache-Control", Some("public")),
        )
        .unwrap_err();
    assert!(matches!(error, CoreError::Unavailable(_)));
    let list = fx.manager.list_headers(&root(), "loja").unwrap();
    assert_eq!(list.headers[0].value.as_deref(), Some("no-store"));
}

#[test]
fn unsetting_a_header_drops_the_rule_and_is_idempotent() {
    let fx = fixture();
    app_with_domain(&fx);
    fx.manager
        .set_header(
            &root(),
            "loja",
            &header("media.exemplo.com", "X-Frame-Options", None),
        )
        .unwrap();
    let list = fx
        .manager
        .unset_header(&root(), "loja", "media.exemplo.com", "x-frame-options")
        .unwrap();
    assert!(list.headers.is_empty());
    let calls = fx.caddy.calls.lock().unwrap().len();
    fx.manager
        .unset_header(&root(), "loja", "media.exemplo.com", "x-frame-options")
        .unwrap();
    assert_eq!(fx.caddy.calls.lock().unwrap().len(), calls);
    assert!(operations(&fx).contains(&"app.header_unset".to_string()));
}

#[test]
fn removing_an_alias_drops_its_headers_and_a_returning_alias_starts_clean() {
    let fx = fixture();
    app_with_domain(&fx);
    fx.manager
        .add_alias(&root(), "loja", &domain("www.exemplo.com"))
        .unwrap();
    fx.manager
        .set_header(
            &root(),
            "loja",
            &header("www.exemplo.com", "Cache-Control", Some("no-store")),
        )
        .unwrap();
    fx.manager
        .remove_alias(&root(), "loja", "www.exemplo.com")
        .unwrap();
    fx.manager
        .add_alias(&root(), "loja", &domain("www.exemplo.com"))
        .unwrap();
    assert!(
        fx.manager
            .list_headers(&root(), "loja")
            .unwrap()
            .headers
            .is_empty()
    );
}

#[test]
fn readers_can_list_headers_but_not_change_them() {
    let fx = fixture();
    app_with_domain(&fx);
    give_reader(&fx, "cli:ana");
    let ana = caller("cli:ana");
    assert!(fx.manager.list_headers(&ana, "loja").is_ok());
    let error = fx
        .manager
        .set_header(
            &ana,
            "loja",
            &header("media.exemplo.com", "Cache-Control", Some("x")),
        )
        .unwrap_err();
    assert!(matches!(error, CoreError::Forbidden));
}

#[test]
fn an_app_holds_at_most_the_header_limit() {
    let fx = fixture();
    app_with_domain(&fx);
    for index in 0..crate::headers::MAX_HEADERS_PER_APP {
        fx.manager
            .set_header(
                &root(),
                "loja",
                &header(
                    "media.exemplo.com",
                    &format!("Access-Control-Allow-X{index}"),
                    Some("1"),
                ),
            )
            .unwrap();
    }
    let error = fx
        .manager
        .set_header(
            &root(),
            "loja",
            &header("media.exemplo.com", "Cache-Control", Some("x")),
        )
        .unwrap_err();
    assert!(matches!(error, CoreError::Invalid(_)));
    fx.manager
        .set_header(
            &root(),
            "loja",
            &header("media.exemplo.com", "Access-Control-Allow-X0", Some("2")),
        )
        .unwrap();
}

// ---- blue/green deploy ----

pub(super) const HOST: &str = "loja.exemplo.com";

/// App up with release `r1` and a domain: the next deploy is blue/green.
pub(super) fn live_with_domain() -> Fixture {
    live_with_domain_on(fixture())
}

fn live_with_domain_on(fx: Fixture) -> Fixture {
    assert_eq!(publish(&fx, "r1").current.as_deref(), Some("r1"));
    fx.manager
        .set_domain(&root(), "loja", &domain(HOST))
        .unwrap();
    fx.caddy.calls.lock().unwrap().clear();
    fx.caddy.ports.lock().unwrap().clear();
    fx.services.unit_log.lock().unwrap().clear();
    fx
}

fn event_kinds(fx: &Fixture) -> Vec<String> {
    fx.manager
        .app_events(&root(), "loja", &crate::manager::EventsQuery::default())
        .unwrap()
        .events
        .into_iter()
        .map(|event| event.kind.as_str().to_string())
        .collect()
}

pub(super) const SLOT_A: &str = "hephaestus-loja.service";
pub(super) const SLOT_B: &str = "hephaestus-loja-b.service";

#[test]
fn a_blue_green_deploy_runs_the_new_release_on_the_other_slot_and_routes_once() {
    let fx = live_with_domain();
    let report = publish(&fx, "r2");
    assert_eq!(report.outcome, DeployOutcome::Activated);
    assert_eq!(report.strategy, Some(DeployStrategy::BlueGreen));
    assert_eq!(report.notice, None);
    assert_eq!(current_of(&fx).as_deref(), Some("r2"));
    let ports = fx.caddy.ports.lock().unwrap().clone();
    assert_eq!(ports.len(), 1, "uma troca de rota só: {ports:?}");
    assert_ne!(ports[0], vec![8080], "a rota vai para a porta do slot novo");
    assert_eq!(
        fx.services.unit_log.lock().unwrap().as_slice(),
        [format!("install {SLOT_B}"), format!("install {SLOT_A}"),],
        "sobe no slot b e refaz a unit do slot a com o prazo da drenagem"
    );
    let kinds = event_kinds(&fx);
    for kind in ["deploy_staged", "deploy_switched", "deploy_drained"] {
        assert!(kinds.contains(&kind.to_string()), "{kind} em {kinds:?}");
    }
    assert!(!operations(&fx).contains(&"deploy.auto_rollback".to_string()));
}

#[test]
fn given_a_blue_green_rollback_when_the_stages_are_recorded_then_the_events_carry_the_actor() {
    let fx = live_with_domain();
    publish(&fx, "r2");
    let who = caller("cli:ana");
    fx.manager
        .change_grants(
            &root(),
            &hephaestus_api::GrantChange::AssignRole {
                subject: "cli:ana".to_string(),
                role: crate::authz::ROLE_OPERATOR.to_string(),
            },
        )
        .unwrap();
    let request = hephaestus_api::RollbackRequest {
        release: Some("r1".to_string()),
    };
    let report = fx.manager.rollback_release(&who, "loja", &request).unwrap();
    assert_eq!(report.outcome, DeployOutcome::Activated);
    let events = fx
        .manager
        .app_events(&root(), "loja", &crate::manager::EventsQuery::default())
        .unwrap()
        .events;
    let switched: Vec<_> = events
        .iter()
        .filter(|event| event.release.as_deref() == Some("r1"))
        .filter(|event| event.kind.as_str() == "deploy_switched")
        .collect();
    assert_eq!(switched.len(), 1, "{events:?}");
    assert_eq!(switched[0].actor.as_deref(), Some("cli:ana"));
}

#[test]
fn a_blue_green_deploy_reports_the_drain_and_stops_only_the_old_slot() {
    let mut config = settings();
    config.drain = Duration::from_secs(5);
    let fx = live_with_domain_on(fixture_with(config));
    let report = publish(&fx, "r2");
    let drain = report.drain.expect("medidas da drenagem");
    assert_eq!(drain.deadline_ms, 5_000, "{drain:?}");
    let active = fx.services.active.lock().unwrap().clone();
    assert_eq!(active.get(SLOT_B), Some(&true));
    assert_eq!(active.get(SLOT_A), Some(&false));
}

#[test]
fn the_next_blue_green_deploy_goes_back_to_the_first_slot() {
    let fx = live_with_domain();
    publish(&fx, "r2");
    fx.services.unit_log.lock().unwrap().clear();
    let report = publish(&fx, "r3");
    assert_eq!(report.outcome, DeployOutcome::Activated);
    assert_eq!(
        fx.services
            .unit_log
            .lock()
            .unwrap()
            .first()
            .map(String::as_str),
        Some(format!("install {SLOT_A}").as_str())
    );
}

#[test]
fn the_old_slot_unit_gets_sigterm_and_a_stop_timeout_after_the_drain_deadline() {
    let fx = live_with_domain();
    publish(&fx, "r2");
    let unit = fx.services.last_unit.lock().unwrap().clone();
    assert!(unit.contains("PORT=8080"), "{unit}");
    assert!(unit.contains("releases/r1"), "{unit}");
    assert!(unit.contains("KillSignal=SIGTERM"), "{unit}");
    assert!(unit.contains("TimeoutStopSec="), "{unit}");
    assert!(unit.contains("MemoryMax=64M"), "{unit}");
}

#[test]
fn a_failing_candidate_health_changes_nothing_for_the_user() {
    let fx = live_with_domain();
    fx.probe.push(Err("recusou a conexão".to_string()));
    let report = publish(&fx, "r2");
    assert_eq!(report.outcome, DeployOutcome::RolledBack);
    assert_eq!(report.strategy, Some(DeployStrategy::BlueGreen));
    assert_eq!(report.current.as_deref(), Some("r1"));
    assert_eq!(current_of(&fx).as_deref(), Some("r1"));
    assert!(
        fx.caddy.ports.lock().unwrap().is_empty(),
        "a rota não mudou"
    );
    assert_eq!(
        fx.services.unit_log.lock().unwrap().as_slice(),
        [format!("install {SLOT_B}")],
        "a unit do slot a nem foi tocada"
    );
    let active = fx.services.active.lock().unwrap().clone();
    assert_eq!(active.get(SLOT_B), Some(&false));
    assert_eq!(active.get(SLOT_A), Some(&true));
    assert!(!operations(&fx).contains(&"deploy.auto_rollback".to_string()));
    assert!(!event_kinds(&fx).contains(&"deploy_switched".to_string()));
}

#[test]
fn a_candidate_that_does_not_start_changes_nothing_for_the_user() {
    let fx = live_with_domain();
    *fx.services.fail_start.lock().unwrap() = Some(SLOT_B.to_string());
    let report = publish(&fx, "r2");
    assert_eq!(report.outcome, DeployOutcome::RolledBack);
    assert_eq!(current_of(&fx).as_deref(), Some("r1"));
    assert!(fx.caddy.ports.lock().unwrap().is_empty());
}

#[test]
fn when_caddy_refuses_the_switch_the_links_and_the_route_stay() {
    let fx = live_with_domain();
    *fx.caddy.refuse.lock().unwrap() = true;
    let report = publish(&fx, "r2");
    assert_eq!(report.outcome, DeployOutcome::RolledBack);
    assert_eq!(current_of(&fx).as_deref(), Some("r1"));
    assert_eq!(fx.caddy.ports.lock().unwrap().len(), 1);
    assert!(!event_kinds(&fx).contains(&"deploy_switched".to_string()));
}

#[test]
fn a_health_failure_after_the_switch_puts_the_route_back_on_the_old_release() {
    let mut settings = settings();
    settings.switch_watch = Duration::from_millis(1);
    let fx = fixture_with(settings);
    publish(&fx, "r1");
    fx.manager
        .set_domain(&root(), "loja", &domain(HOST))
        .unwrap();
    fx.caddy.ports.lock().unwrap().clear();
    // Probe 1 (before the switch) passes; the watch's probe fails.
    fx.probe.push(Ok(200));
    fx.probe.push(Err("caiu".to_string()));
    let report = publish(&fx, "r2");
    assert_eq!(report.outcome, DeployOutcome::RolledBack);
    assert_eq!(report.current.as_deref(), Some("r1"));
    assert_eq!(current_of(&fx).as_deref(), Some("r1"));
    let ports = fx.caddy.ports.lock().unwrap().clone();
    assert_eq!(ports.len(), 2, "{ports:?}");
    assert_eq!(ports[1], vec![8080], "a rota voltou para a release antiga");
    assert!(operations(&fx).contains(&"deploy.auto_rollback".to_string()));
}

#[test]
fn without_room_for_two_versions_the_deploy_restarts_and_says_why() {
    let fx = live_with_domain();
    // 530 + 2 x 64 goes over the 640 MiB cap; 530 + 64 still fits.
    fx.manager
        .create_app(
            &root(),
            &CreateAppRequest {
                name: "gordo".to_string(),
                port: 8081,
                linux_user: None,
                memory_max_mb: 530,
                cpu_quota_percent: 50,
                domain: None,
                workdir_data: false,
            },
        )
        .unwrap();
    let report = publish(&fx, "r2");
    assert_eq!(report.outcome, DeployOutcome::Activated);
    assert_eq!(report.strategy, Some(DeployStrategy::Restart));
    let notice = report.notice.expect("aviso de memória");
    assert!(notice.contains("memory_ceiling_mb"), "{notice}");
    assert!(fx.caddy.ports.lock().unwrap().is_empty());
}

#[test]
fn the_first_deploy_and_an_app_without_domain_restart_without_a_notice() {
    let fx = fixture();
    let first = publish(&fx, "r1");
    assert_eq!(first.strategy, Some(DeployStrategy::Restart));
    assert_eq!(first.notice, None);
    let second = publish(&fx, "r2");
    assert_eq!(second.strategy, Some(DeployStrategy::Restart));
    assert_eq!(second.notice, None);
}

#[test]
fn a_chosen_restart_strategy_skips_blue_green() {
    let fx = live_with_domain();
    let view = fx
        .manager
        .set_deploy_strategy(
            &root(),
            "loja",
            &DeployStrategyRequest {
                strategy: Some(DeployStrategy::Restart),
            },
        )
        .unwrap();
    assert_eq!(view.strategy, DeployStrategy::Restart);
    assert_eq!(view.source, StrategySource::Chosen);
    let report = publish(&fx, "r2");
    assert_eq!(report.strategy, Some(DeployStrategy::Restart));
    assert!(fx.caddy.ports.lock().unwrap().is_empty());
    assert!(operations(&fx).contains(&"deploy.strategy_set".to_string()));
}

#[test]
fn a_restart_deploy_after_a_slot_switch_runs_the_new_release_not_the_pinned_one() {
    let fx = live_with_domain();
    publish(&fx, "r2");
    fx.manager
        .set_deploy_strategy(
            &root(),
            "loja",
            &DeployStrategyRequest {
                strategy: Some(DeployStrategy::Restart),
            },
        )
        .unwrap();
    let report = publish(&fx, "r3");
    assert_eq!(report.strategy, Some(DeployStrategy::Restart));
    let unit = fx.services.last_unit.lock().unwrap().clone();
    assert!(
        unit.contains("releases/r3"),
        "a unit fixa a release atual: {unit}"
    );
    assert!(!unit.contains("releases/r2"), "{unit}");
}

/// `loja` in slot b, with the restart strategy: what a deploy without memory for two releases also uses.
fn in_slot_b_with_restarts() -> (Fixture, u16) {
    let fx = live_with_domain();
    publish(&fx, "r2");
    let port = fx.manager.get_app(&root(), "loja").unwrap().port;
    assert_ne!(port, 8080, "the app is in slot b");
    fx.manager
        .set_deploy_strategy(
            &root(),
            "loja",
            &DeployStrategyRequest {
                strategy: Some(DeployStrategy::Restart),
            },
        )
        .unwrap();
    fx.probe.urls.lock().unwrap().clear();
    (fx, port)
}

#[test]
fn a_restart_deploy_in_slot_b_checks_the_health_on_the_port_of_that_slot() {
    let (fx, port) = in_slot_b_with_restarts();
    let report = publish(&fx, "r3");
    assert_eq!(report.strategy, Some(DeployStrategy::Restart));
    assert_eq!(
        fx.probe.urls.lock().unwrap().as_slice(),
        [format!("http://127.0.0.1:{port}/saude")]
    );
}

#[test]
fn a_restart_deploy_keeps_a_health_url_on_a_port_that_is_not_of_the_app() {
    let (fx, _) = in_slot_b_with_restarts();
    let elsewhere = "http://127.0.0.1:9999/saude";
    fx.manager
        .set_deploy_options(
            &root(),
            "loja",
            &hephaestus_api::DeployOptionsRequest {
                health_url: Some(elsewhere.to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    publish(&fx, "r3");
    assert_eq!(fx.probe.urls.lock().unwrap().as_slice(), [elsewhere]);
}

#[test]
fn the_strategy_defaults_by_health_url_and_clearing_returns_to_the_default() {
    let fx = fixture();
    let view = fx.manager.deploy_strategy(&root(), "loja").unwrap();
    assert_eq!(view.strategy, DeployStrategy::BlueGreen);
    assert_eq!(view.source, StrategySource::Default);
    fx.manager
        .set_deploy_strategy(
            &root(),
            "loja",
            &DeployStrategyRequest {
                strategy: Some(DeployStrategy::Restart),
            },
        )
        .unwrap();
    let cleared = fx
        .manager
        .set_deploy_strategy(&root(), "loja", &DeployStrategyRequest { strategy: None })
        .unwrap();
    assert_eq!(cleared.source, StrategySource::Default);
}

#[test]
fn only_a_deployer_changes_the_strategy_and_the_audit_has_no_extras() {
    let fx = fixture();
    give_reader(&fx, "cli:ana");
    let reader = caller("cli:ana");
    assert!(fx.manager.deploy_strategy(&reader, "loja").is_ok());
    let error = fx
        .manager
        .set_deploy_strategy(
            &reader,
            "loja",
            &DeployStrategyRequest {
                strategy: Some(DeployStrategy::Restart),
            },
        )
        .unwrap_err();
    assert!(matches!(error, CoreError::Forbidden), "{error:?}");
}

#[test]
fn a_domain_change_that_caddy_refuses_keeps_the_old_domain_and_route() {
    let fx = live_with_domain();
    *fx.caddy.refuse.lock().unwrap() = true;
    let error = fx
        .manager
        .set_domain(&root(), "loja", &domain("novo.exemplo.com"))
        .unwrap_err();
    assert!(matches!(error, CoreError::Unavailable(_)), "{error:?}");
    let app = fx.manager.get_app(&root(), "loja").unwrap();
    assert_eq!(app.domain.as_deref(), Some(HOST));
}
