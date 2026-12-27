//! Availability tests: injected clock (explicit `at_ms`), fake probe and systemd, in-memory
//! database. Network only on loopback.

use std::sync::Mutex;
use std::time::Duration;

use hephaestus_api::{AvailabilityRange, AvailabilityState, CheckResult, DesiredState, ProbeKind};

use super::*;
use crate::app::{App, Limits, LinuxUser, NewApp};
use crate::deploy::http::LoopbackUrl;
use crate::store::tests::memory_db;
use crate::systemd::{ResourceUsage, ServiceManager, UnitStatus};

const T0: i64 = 1_700_000_000_000 - 1_700_000_000_000 % MS_PER_HOUR;
const MIN: i64 = 60_000;
const DAY: i64 = 24 * MS_PER_HOUR;

fn name(text: &str) -> AppName {
    AppName::parse(text).unwrap()
}

fn db_with(apps: &[&str]) -> Db {
    let db = memory_db();
    for (index, app) in apps.iter().enumerate() {
        let app_name = name(app);
        db.insert_app(
            &NewApp {
                linux_user: LinuxUser::default_for(&app_name).unwrap(),
                name: app_name,
                port: 9000 + u16::try_from(index).unwrap(),
                limits: Limits::new(64, 50).unwrap(),
                domain: None,
                workdir_data: false,
            },
            DesiredState::Running,
            T0,
        )
        .unwrap();
    }
    db
}

fn ok(latency: u64) -> CheckOutcome {
    CheckOutcome {
        result: CheckResult::Ok,
        probe: ProbeKind::Http,
        latency_ms: Some(latency),
        http_status: Some(200),
        detail: None,
    }
}

fn fail(detail: &str) -> CheckOutcome {
    CheckOutcome {
        result: CheckResult::Failed,
        probe: ProbeKind::Http,
        latency_ms: Some(5),
        http_status: Some(503),
        detail: Some(detail.to_string()),
    }
}

fn stored(state: AvailabilityState, failures: u32) -> StoredState {
    StoredState {
        state,
        since_ms: 0,
        last_check_ms: 0,
        probe: ProbeKind::Tcp,
        latency_ms: None,
        http_status: None,
        detail: None,
        consecutive_failures: failures,
    }
}

// --- decide ---

#[test]
fn first_failure_without_history_stays_unknown_and_is_not_a_transition() {
    let decision = decide(None, &fail("status 503"), 2);
    assert_eq!(decision.state, AvailabilityState::Unknown);
    assert_eq!(decision.consecutive_failures, 1);
    assert!(!decision.changed);
}

#[test]
fn failure_threshold_boundary() {
    let healthy = stored(AvailabilityState::Healthy, 0);
    let one = decide(Some(&healthy), &fail("x"), 2);
    assert_eq!(one.state, AvailabilityState::Healthy);
    assert!(!one.changed);
    let two = decide(Some(&stored(AvailabilityState::Healthy, 1)), &fail("x"), 2);
    assert_eq!(two.state, AvailabilityState::Unhealthy);
    assert!(two.changed);
    // Threshold 0 counts as 1: an outage is always detected.
    let zero = decide(Some(&healthy), &fail("x"), 0);
    assert_eq!(zero.state, AvailabilityState::Unhealthy);
    // Maximum threshold: only on the last one.
    let almost = decide(
        Some(&stored(AvailabilityState::Healthy, u32::MAX - 2)),
        &fail("x"),
        u32::MAX,
    );
    assert_eq!(almost.state, AvailabilityState::Healthy);
}

#[test]
fn success_recovers_at_once_and_resets_failures() {
    let down = stored(AvailabilityState::Unhealthy, 7);
    let decision = decide(Some(&down), &ok(3), 2);
    assert_eq!(decision.state, AvailabilityState::Healthy);
    assert_eq!(decision.consecutive_failures, 0);
    assert!(decision.changed);
}

#[test]
fn first_success_is_a_transition_from_nothing() {
    let decision = decide(None, &ok(3), 2);
    assert_eq!(decision.state, AvailabilityState::Healthy);
    assert!(decision.changed);
}

#[test]
fn stopped_is_its_own_state_and_not_an_outage() {
    let healthy = stored(AvailabilityState::Healthy, 0);
    let decision = decide(Some(&healthy), &CheckOutcome::stopped(), 2);
    assert_eq!(decision.state, AvailabilityState::Stopped);
    assert!(decision.changed);
    let again = decide(
        Some(&stored(AvailabilityState::Stopped, 0)),
        &CheckOutcome::stopped(),
        2,
    );
    assert!(!again.changed);
}

// --- record_check ---

#[test]
fn healthy_then_down_then_back_records_two_transitions_and_since() {
    let db = db_with(&["web"]);
    let app = name("web");
    assert!(db.record_check(&app, T0, &ok(10), 2).unwrap().is_some());
    assert!(
        db.record_check(&app, T0 + MIN, &fail("status 503"), 2)
            .unwrap()
            .is_none()
    );
    let down = db
        .record_check(&app, T0 + 2 * MIN, &fail("status 503"), 2)
        .unwrap()
        .unwrap();
    assert_eq!(down.from, Some(AvailabilityState::Healthy));
    assert_eq!(down.to, AvailabilityState::Unhealthy);
    assert_eq!(down.detail.as_deref(), Some("status 503"));
    assert!(
        db.record_check(&app, T0 + 3 * MIN, &fail("status 503"), 2)
            .unwrap()
            .is_none()
    );
    let state = db.availability_state(&app).unwrap().unwrap();
    assert_eq!(state.state, AvailabilityState::Unhealthy);
    assert_eq!(state.since_ms, T0 + 2 * MIN);
    assert_eq!(state.last_check_ms, T0 + 3 * MIN);
    let up = db
        .record_check(&app, T0 + 4 * MIN, &ok(12), 2)
        .unwrap()
        .unwrap();
    assert_eq!(up.to, AvailabilityState::Healthy);
    let transitions = db.transitions_since(&app, T0).unwrap();
    assert_eq!(transitions.len(), 3);
    assert_eq!(transitions[2].from, Some(AvailabilityState::Unhealthy));
    assert_eq!(
        db.availability_state(&app).unwrap().unwrap().since_ms,
        T0 + 4 * MIN
    );
}

#[test]
fn stopped_checks_do_not_count_in_the_hourly_aggregate() {
    let db = db_with(&["web"]);
    let app = name("web");
    db.record_check(&app, T0, &ok(10), 2).unwrap();
    db.record_check(&app, T0 + MIN, &CheckOutcome::stopped(), 2)
        .unwrap();
    let rows = db.hourly_since(&app, T0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].checks, 1);
    assert_eq!(rows[0].ok_checks, 1);
}

#[test]
fn hourly_aggregate_sums_latency_and_keeps_the_max() {
    let db = db_with(&["web"]);
    let app = name("web");
    db.record_check(&app, T0, &ok(10), 2).unwrap();
    db.record_check(&app, T0 + MIN, &ok(30), 2).unwrap();
    db.record_check(&app, T0 + 2 * MIN, &fail("x"), 2).unwrap();
    let mut timed_out = fail("timed out");
    timed_out.latency_ms = None;
    db.record_check(&app, T0 + 3 * MIN, &timed_out, 2).unwrap();
    let row = db.hourly_since(&app, T0).unwrap()[0];
    assert_eq!((row.checks, row.ok_checks), (4, 2));
    assert_eq!(row.latency_samples, 3);
    assert_eq!(row.latency_sum_ms, 45);
    assert_eq!(row.latency_max_ms, 30);
}

#[test]
fn recent_checks_come_newest_first_and_respect_the_limit() {
    let db = db_with(&["web"]);
    let app = name("web");
    for index in 0..5 {
        db.record_check(&app, T0 + index * MIN, &ok(10 + index as u64), 2)
            .unwrap();
    }
    let recent = db.recent_checks(&app, 3).unwrap();
    assert_eq!(recent.len(), 3);
    assert_eq!(recent[0].at_ms, T0 + 4 * MIN);
    assert_eq!(recent[2].at_ms, T0 + 2 * MIN);
}

#[test]
fn removing_the_app_removes_its_history() {
    let db = db_with(&["web", "api"]);
    for app in ["web", "api"] {
        db.record_check(&name(app), T0, &ok(1), 2).unwrap();
    }
    db.delete_app(&name("web")).unwrap();
    assert!(db.availability_state(&name("web")).unwrap().is_none());
    assert!(db.hourly_since(&name("web"), 0).unwrap().is_empty());
    assert!(db.transitions_since(&name("web"), 0).unwrap().is_empty());
    assert!(db.recent_checks(&name("web"), 10).unwrap().is_empty());
    assert!(db.availability_state(&name("api")).unwrap().is_some());
}

#[test]
fn apps_do_not_see_each_others_history() {
    let db = db_with(&["web", "api"]);
    db.record_check(&name("web"), T0, &ok(1), 2).unwrap();
    assert!(db.availability_state(&name("api")).unwrap().is_none());
    assert!(db.hourly_since(&name("api"), 0).unwrap().is_empty());
}

// --- prune ---

#[test]
fn prune_deletes_by_each_retention_and_keeps_the_current_state() {
    let db = db_with(&["web"]);
    let app = name("web");
    let now = T0 + 40 * DAY;
    let raw = 48 * MS_PER_HOUR;
    let kept = 30 * DAY;
    // Raw check on the edge (kept) and one ms before it (deleted).
    db.record_check(&app, now - raw, &ok(1), 2).unwrap();
    db.record_check(&app, now - raw - 1, &ok(1), 2).unwrap();
    // An hour that ends exactly at the limit goes; the one that still covers the limit stays.
    let limit = now - kept;
    let old_hour = hour_start(limit) - MS_PER_HOUR;
    db.record_check(&app, old_hour, &ok(1), 2).unwrap();
    db.record_check(&app, hour_start(limit) + 1, &ok(1), 2)
        .unwrap();
    let pruned = db.prune_availability(now, raw, kept).unwrap();
    assert_eq!(pruned.checks, 3);
    let hours = db.hourly_since(&app, 0).unwrap();
    assert!(hours.iter().all(|row| row.hour_ms + MS_PER_HOUR > limit));
    assert!(pruned.hourly >= 1);
    assert!(db.availability_state(&app).unwrap().is_some());
}

#[test]
fn prune_on_an_empty_database_is_a_no_op() {
    let db = db_with(&["web"]);
    let pruned = db.prune_availability(T0, MS_PER_HOUR, DAY).unwrap();
    assert_eq!(pruned, Pruned::default());
}

// --- incidents and report ---

fn change(at_ms: i64, from: Option<AvailabilityState>, to: AvailabilityState) -> StateChange {
    StateChange {
        app: "web".to_string(),
        at_ms,
        from,
        to,
        detail: Some("status 503".to_string()),
    }
}

#[test]
fn incidents_open_closed_and_many() {
    use AvailabilityState::{Healthy, Unhealthy};
    let transitions = [
        change(T0, None, Healthy),
        change(T0 + MIN, Some(Healthy), Unhealthy),
        change(T0 + 11 * MIN, Some(Unhealthy), Healthy),
        change(T0 + 20 * MIN, Some(Healthy), Unhealthy),
    ];
    let incidents = build_incidents(&transitions, T0 + 30 * MIN);
    assert_eq!(incidents.len(), 2);
    // Newest first.
    assert!(incidents[0].ended_at.is_none());
    assert_eq!(incidents[0].duration_secs, 600);
    assert!(incidents[1].ended_at.is_some());
    assert_eq!(incidents[1].duration_secs, 600);
    assert_eq!(incidents[1].detail.as_deref(), Some("status 503"));
}

#[test]
fn stopping_the_app_closes_an_incident() {
    use AvailabilityState::{Healthy, Stopped, Unhealthy};
    let transitions = [
        change(T0, None, Healthy),
        change(T0 + MIN, Some(Healthy), Unhealthy),
        change(T0 + 3 * MIN, Some(Unhealthy), Stopped),
    ];
    let incidents = build_incidents(&transitions, T0 + 10 * MIN);
    assert_eq!(incidents.len(), 1);
    assert_eq!(incidents[0].duration_secs, 120);
}

#[test]
fn incidents_are_capped_and_none_without_outages() {
    use AvailabilityState::{Healthy, Unhealthy};
    assert!(build_incidents(&[], T0).is_empty());
    assert!(build_incidents(&[change(T0, None, Healthy)], T0 + MIN).is_empty());
    let mut many = Vec::new();
    for index in 0..i64::try_from(hephaestus_api::MAX_INCIDENTS + 5).unwrap() {
        many.push(change(T0 + index * 2 * MIN, Some(Healthy), Unhealthy));
        many.push(change(T0 + index * 2 * MIN + MIN, Some(Unhealthy), Healthy));
    }
    let incidents = build_incidents(&many, T0 + 10 * DAY);
    assert_eq!(incidents.len(), hephaestus_api::MAX_INCIDENTS);
}

#[test]
fn report_has_percentages_series_and_no_data_is_none() {
    let db = db_with(&["web"]);
    let app = name("web");
    let now = T0 + 5 * MIN;
    let empty = availability_report(&db, &app, AvailabilityRange::Day, now, 30 * DAY).unwrap();
    assert_eq!(empty.state, AvailabilityState::Unknown);
    assert_eq!(empty.availability.last_24h, None);
    assert_eq!(empty.points.len(), 24);
    assert!(empty.points.iter().all(|point| point.checks == 0));
    // 3 good checks and 1 bad one in the current hour: 75%.
    for (index, outcome) in [ok(10), ok(20), ok(30), fail("status 500")]
        .into_iter()
        .enumerate()
    {
        db.record_check(&app, T0 + index as i64 * MIN, &outcome, 5)
            .unwrap();
    }
    let report = availability_report(&db, &app, AvailabilityRange::Week, now, 30 * DAY).unwrap();
    assert_eq!(report.points.len(), 7 * 24);
    assert_eq!(report.availability.last_24h, Some(75.0));
    assert_eq!(report.availability.last_30d, Some(75.0));
    let last = report.points.last().unwrap();
    assert_eq!(last.checks, 4);
    assert_eq!(last.latency_max_ms, Some(30));
    assert_eq!(report.state, AvailabilityState::Healthy);
}

#[test]
fn windows_exclude_hours_outside_them() {
    let db = db_with(&["web"]);
    let app = name("web");
    // A bad hour 3 days ago does not enter the 24 h window, but enters the 7 d one.
    db.record_check(&app, T0 - 3 * DAY, &fail("x"), 1).unwrap();
    db.record_check(&app, T0, &ok(5), 1).unwrap();
    let report =
        availability_report(&db, &app, AvailabilityRange::Day, T0 + MIN, 30 * DAY).unwrap();
    assert_eq!(report.availability.last_24h, Some(100.0));
    assert_eq!(report.availability.last_7d, Some(50.0));
}

#[test]
fn summary_row_uses_the_same_numbers() {
    let db = db_with(&["web"]);
    let app = name("web");
    db.record_check(&app, T0, &ok(5), 2).unwrap();
    let row = availability_summary_row(&db, &app, T0 + MIN).unwrap();
    assert_eq!(row.state, AvailabilityState::Healthy);
    assert_eq!(row.availability.last_24h, Some(100.0));
}

// --- migration ---

#[test]
fn availability_migration_is_reversible_with_a_warning() {
    let migration = crate::store::MIGRATIONS
        .iter()
        .find(|migration| migration.name == "disponibilidade")
        .unwrap();
    assert!(migration.down.contains("loses"));
}

// --- check_app ---

struct FakeServices {
    active: &'static str,
    fail: bool,
}

impl ServiceManager for FakeServices {
    fn install_unit(&self, _: &str, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn start(&self, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn stop(&self, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn restart(&self, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn status(&self, _: &str) -> Result<UnitStatus, CoreError> {
        if self.fail {
            return Err(CoreError::Internal("systemd fora".into()));
        }
        Ok(UnitStatus {
            load_state: "loaded".into(),
            active_state: self.active.into(),
            sub_state: String::new(),
        })
    }
    fn usage(&self, _: &str) -> ResourceUsage {
        ResourceUsage::default()
    }
}

struct FakeProbe {
    outcome: CheckOutcome,
    calls: Mutex<u32>,
}

impl FakeProbe {
    fn new(outcome: CheckOutcome) -> Self {
        Self {
            outcome,
            calls: Mutex::new(0),
        }
    }
    fn calls(&self) -> u32 {
        *self.calls.lock().unwrap()
    }
}

impl AvailabilityProbe for FakeProbe {
    fn check(&self, _: &ProbeTarget, _: Duration) -> CheckOutcome {
        *self.calls.lock().unwrap() += 1;
        self.outcome.clone()
    }
}

fn settings() -> CheckSettings {
    CheckSettings {
        timeout: Duration::from_secs(1),
        failure_threshold: 2,
    }
}

fn loaded(db: &Db, app: &str) -> App {
    db.get_app(&name(app)).unwrap().unwrap()
}

#[test]
fn check_app_probes_only_when_the_unit_runs() {
    let db = db_with(&["web"]);
    let app = loaded(&db, "web");
    let (target, _) = ProbeTarget::new(app.port, &[], None);
    let probe = FakeProbe::new(ok(4));
    let running = FakeServices {
        active: "active",
        fail: false,
    };
    check_app(&db, &running, &probe, &app, &target, T0, settings()).unwrap();
    assert_eq!(probe.calls(), 1);
    let down = FakeServices {
        active: "failed",
        fail: false,
    };
    check_app(&db, &down, &probe, &app, &target, T0 + MIN, settings()).unwrap();
    assert_eq!(probe.calls(), 1, "unit inativa não toca a rede");
    let change = check_app(&db, &down, &probe, &app, &target, T0 + 2 * MIN, settings())
        .unwrap()
        .unwrap();
    assert_eq!(change.to, AvailabilityState::Unhealthy);
    assert_eq!(change.detail.as_deref(), Some("inactive unit"));
}

#[test]
fn check_app_treats_a_systemd_error_as_an_inactive_unit() {
    let db = db_with(&["web"]);
    let app = loaded(&db, "web");
    let (target, _) = ProbeTarget::new(app.port, &[], None);
    let probe = FakeProbe::new(ok(4));
    let broken = FakeServices {
        active: "active",
        fail: true,
    };
    check_app(&db, &broken, &probe, &app, &target, T0, settings()).unwrap();
    assert_eq!(probe.calls(), 0);
    let state = db.availability_state(&app.name).unwrap().unwrap();
    assert_eq!(state.probe, ProbeKind::Unit);
}

#[test]
fn check_app_does_not_probe_a_stopped_app() {
    let db = db_with(&["web"]);
    let mut app = loaded(&db, "web");
    app.desired = DesiredState::Stopped;
    let (target, _) = ProbeTarget::new(app.port, &[], None);
    let probe = FakeProbe::new(ok(4));
    let running = FakeServices {
        active: "active",
        fail: false,
    };
    check_app(&db, &running, &probe, &app, &target, T0, settings()).unwrap();
    assert_eq!(probe.calls(), 0);
    let state = db.availability_state(&app.name).unwrap().unwrap();
    assert_eq!(state.state, AvailabilityState::Stopped);
}

#[test]
fn probe_target_drops_a_url_for_another_port() {
    let same = LoopbackUrl::parse("http://127.0.0.1:9000/saude").unwrap();
    let other = LoopbackUrl::parse("http://127.0.0.1:9999/saude").unwrap();
    let (kept, dropped) = ProbeTarget::new(9000, &[], Some(same));
    assert!(kept.url.is_some() && !dropped);
    let (target, dropped) = ProbeTarget::new(9000, &[9000, 20_000], Some(other));
    assert!(target.url.is_none() && dropped);
    let (target, dropped) = ProbeTarget::new(9000, &[], None);
    assert!(target.url.is_none() && !dropped);
}

// --- network probe (loopback only, on a local ephemeral port) ---

#[test]
fn network_probe_reads_the_http_status_and_tcp_reachability() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for status in ["200 OK", "503 Service Unavailable"] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0_u8; 512];
            let _ = stream.read(&mut buffer);
            let reply =
                format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let url = LoopbackUrl::parse(&format!("http://127.0.0.1:{port}/saude")).unwrap();
    let (target, _) = ProbeTarget::new(port, &[], Some(url));
    let timeout = Duration::from_secs(2);
    let good = NetworkProbe.check(&target, timeout);
    assert_eq!(good.result, CheckResult::Ok);
    assert_eq!(good.probe, ProbeKind::Http);
    assert_eq!(good.http_status, Some(200));
    let bad = NetworkProbe.check(&target, timeout);
    assert_eq!(bad.result, CheckResult::Failed);
    assert_eq!(bad.detail.as_deref(), Some("status 503"));
    server.join().unwrap();
    // No listener: refused, with a short reason and leaking nothing beyond the kind of error.
    let refused = NetworkProbe.check(&ProbeTarget { port, url: None }, timeout);
    assert_eq!(refused.result, CheckResult::Failed);
    assert_eq!(refused.probe, ProbeKind::Tcp);
    assert!(refused.detail.unwrap().starts_with("no answer"));
}
