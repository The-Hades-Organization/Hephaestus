//! Testes da linha do tempo. Nenhum relógio real: todo instante é passado pelo teste.

use hephaestus_api::{AvailabilityState, ErrorCode, EventKind, ObservedState};
use serde_json::json;

use super::derive::{Audited, from_operation, from_state_change};
use super::observe::{Cursor, Observation, RESTART_BURST_MIN, diff};
use super::{EventFilter, HealthEvents, MAX_DETAIL_CHARS, NewEvent};
use crate::app::AppName;
use crate::app::{Limits, LinuxUser, NewApp};
use crate::audit::Operation;
use crate::availability::{StateChange, TransitionObserver};
use crate::store::Db;
use crate::store::tests::memory_db;

const T0: i64 = 1_700_000_000_000;
const HOUR: i64 = 3_600_000;

fn app(name: &str) -> AppName {
    AppName::parse(name).unwrap()
}

fn audited(
    operation: Operation,
    params: &serde_json::Value,
    result: Result<(), ErrorCode>,
) -> Audited<'_> {
    Audited {
        operation,
        params,
        result,
        actor: "ana".to_string(),
        at_ms: T0,
        audit_id: Some(7),
    }
}

fn all(name: &str) -> EventFilter {
    EventFilter {
        apps: vec![app(name)],
        ..EventFilter::default()
    }
}

// ---- derive ----

#[test]
fn deploy_succeeded_carries_release_actor_and_audit_id() {
    let params = json!({"app": "loja", "version": "v3", "outcome": "activated", "health_ok": true});
    let event = from_operation(&audited(Operation::DeployRelease, &params, Ok(()))).unwrap();
    assert_eq!(event.kind, EventKind::Deploy);
    assert_eq!(event.release.as_deref(), Some("v3"));
    assert_eq!(event.actor.as_deref(), Some("ana"));
    assert_eq!(event.audit_id, Some(7));
    assert_eq!(event.dedup, "audit:7");
}

#[test]
fn deploy_rolled_back_by_itself_is_a_failure() {
    let params =
        json!({"app": "loja", "version": "v4", "outcome": "rolled_back", "reason": "não subiu"});
    let event = from_operation(&audited(Operation::DeployRelease, &params, Ok(()))).unwrap();
    assert_eq!(event.kind, EventKind::DeployFailed);
    assert_eq!(event.detail.as_deref(), Some("não subiu"));
}

#[test]
fn refused_deploy_is_deploy_failed_but_other_failures_are_silent() {
    let params = json!({"app": "loja", "version": "v4"});
    let failed = from_operation(&audited(
        Operation::DeployRelease,
        &params,
        Err(ErrorCode::InvalidRequest),
    ));
    assert_eq!(failed.unwrap().kind, EventKind::DeployFailed);
    let stop = from_operation(&audited(
        Operation::AppStop,
        &params,
        Err(ErrorCode::InvalidRequest),
    ));
    assert!(stop.is_none());
}

#[test]
fn manual_and_automatic_rollback_are_told_apart_by_detail() {
    let manual = json!({"app": "loja", "from": "v4", "to": "v3"});
    let event = from_operation(&audited(Operation::DeployRollback, &manual, Ok(()))).unwrap();
    assert_eq!(event.kind, EventKind::Rollback);
    assert_eq!(event.detail.as_deref(), Some("de v4 para v3"));
    assert_eq!(event.release.as_deref(), Some("v3"));

    let auto = json!({"app": "loja", "restored": "v3", "reason": "saúde"});
    let event = from_operation(&audited(Operation::DeployAutoRollback, &auto, Ok(()))).unwrap();
    assert_eq!(event.kind, EventKind::Rollback);
    assert!(event.detail.unwrap().starts_with("automático"));
}

#[test]
fn env_change_records_names_only() {
    let params = json!({
        "app": "loja",
        "set": ["DB_URL", "TOKEN"],
        "unset": ["OLD"],
        "values": {"TOKEN": "segredo"}
    });
    let event = from_operation(&audited(Operation::AppEnvSet, &params, Ok(()))).unwrap();
    let detail = event.detail.unwrap();
    assert_eq!(event.kind, EventKind::EnvChanged);
    assert!(detail.contains("DB_URL") && detail.contains("TOKEN") && detail.contains("OLD"));
    assert!(!detail.contains("segredo"));
}

#[test]
fn start_stop_restart_map_and_unrelated_operations_do_not() {
    let params = json!({"app": "loja"});
    for (operation, kind) in [
        (Operation::AppStart, EventKind::Start),
        (Operation::AppStop, EventKind::Stop),
        (Operation::AppRestart, EventKind::Restart),
    ] {
        let event = from_operation(&audited(operation, &params, Ok(()))).unwrap();
        assert_eq!(event.kind, kind);
    }
    assert!(from_operation(&audited(Operation::PanelLogin, &params, Ok(()))).is_none());
    assert!(from_operation(&audited(Operation::AppStart, &json!({}), Ok(()))).is_none());
}

#[test]
fn health_transitions_become_down_and_up_only() {
    let change = |from, to| StateChange {
        app: "loja".to_string(),
        at_ms: T0,
        from,
        to,
        detail: None,
    };
    let down = from_state_change(&change(
        Some(AvailabilityState::Healthy),
        AvailabilityState::Unhealthy,
    ));
    assert_eq!(down.unwrap().kind, EventKind::HealthDown);
    let up = from_state_change(&change(
        Some(AvailabilityState::Unhealthy),
        AvailabilityState::Healthy,
    ));
    assert_eq!(up.unwrap().kind, EventKind::HealthUp);
    assert!(from_state_change(&change(None, AvailabilityState::Healthy)).is_none());
}

// ---- diff ----

fn obs(observed: ObservedState, restarts: Option<u32>, oom: Option<u64>) -> Observation {
    Observation {
        observed,
        restarts,
        exit_code: Some(1),
        oom_kills: oom,
    }
}

fn cursor(observed: ObservedState, restarts: Option<u32>, oom: Option<u64>) -> Cursor {
    Cursor {
        observed,
        restarts,
        oom_kills: oom,
    }
}

#[test]
fn first_sample_only_sets_the_baseline() {
    let now = obs(ObservedState::Failed, Some(9), Some(4));
    let (events, next) = diff(&app("loja"), None, &now, T0);
    assert!(events.is_empty());
    assert_eq!(next.restarts, Some(9));
    assert_eq!(next.oom_kills, Some(4));
}

#[test]
fn failure_is_a_crash_with_exit_code_once() {
    let before = cursor(ObservedState::Running, Some(0), None);
    let now = obs(ObservedState::Failed, Some(0), None);
    let (events, next) = diff(&app("loja"), Some(&before), &now, T0);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, EventKind::Crash);
    assert!(
        events[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("código de saída 1")
    );
    let (again, _) = diff(&app("loja"), Some(&next), &now, T0 + 1);
    assert!(again.is_empty());
}

#[test]
fn systemd_restart_between_samples_is_a_crash_and_a_burst_from_three() {
    let before = cursor(ObservedState::Running, Some(1), None);
    let one = obs(ObservedState::Running, Some(2), None);
    let (events, _) = diff(&app("loja"), Some(&before), &one, T0);
    assert_eq!(
        events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [EventKind::Crash]
    );

    let many = obs(ObservedState::Running, Some(1 + RESTART_BURST_MIN), None);
    let (events, _) = diff(&app("loja"), Some(&before), &many, T0);
    let kinds: Vec<_> = events.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [EventKind::Crash, EventKind::RestartBurst]);
}

#[test]
fn oom_counter_growth_is_an_event_and_regression_is_a_new_baseline() {
    let before = cursor(ObservedState::Running, None, Some(2));
    let grown = obs(ObservedState::Running, None, Some(3));
    let (events, _) = diff(&app("loja"), Some(&before), &grown, T0);
    assert_eq!(
        events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [EventKind::OomKill]
    );

    let shrunk = obs(ObservedState::Running, None, Some(0));
    let (events, next) = diff(&app("loja"), Some(&before), &shrunk, T0);
    assert!(events.is_empty());
    assert_eq!(next.oom_kills, Some(0));
}

#[test]
fn missing_reading_keeps_the_previous_counter() {
    let before = cursor(ObservedState::Running, Some(5), Some(2));
    let now = obs(ObservedState::Running, None, None);
    let (events, next) = diff(&app("loja"), Some(&before), &now, T0);
    assert!(events.is_empty());
    assert_eq!((next.restarts, next.oom_kills), (Some(5), Some(2)));
}

// ---- banco ----

/// Banco em memória com os apps que os testes citam (a tabela tem chave estrangeira para `apps`).
fn seeded_db() -> Db {
    let db = memory_db();
    for (port, name) in [(3001, "loja"), (3002, "blog")] {
        let name = app(name);
        let new = NewApp {
            linux_user: LinuxUser::default_for(&name).unwrap(),
            name,
            port,
            limits: Limits::new(64, 50).unwrap(),
            domain: None,
            workdir_data: false,
        };
        db.insert_app(&new, hephaestus_api::DesiredState::Running, T0)
            .unwrap();
    }
    db
}

fn event(app_name: &str, kind: EventKind, at_ms: i64) -> NewEvent {
    NewEvent::observed(&app(app_name), kind, at_ms, None)
}

#[test]
fn insert_is_idempotent_per_app_kind_and_key() {
    let db = seeded_db();
    assert!(
        db.insert_event(&event("loja", EventKind::Crash, T0))
            .unwrap()
    );
    assert!(
        !db.insert_event(&event("loja", EventKind::Crash, T0))
            .unwrap()
    );
    assert!(
        db.insert_event(&event("loja", EventKind::OomKill, T0))
            .unwrap()
    );
    assert!(
        db.insert_event(&event("blog", EventKind::Crash, T0))
            .unwrap()
    );
    assert_eq!(db.events_page(&all("loja"), 50).unwrap().len(), 2);
}

#[test]
fn page_is_newest_first_filtered_and_paginates_with_before_id() {
    let db = seeded_db();
    for n in 0..5 {
        db.insert_event(&event("loja", EventKind::Crash, T0 + n * HOUR))
            .unwrap();
    }
    db.insert_event(&event("loja", EventKind::Stop, T0 + 9 * HOUR))
        .unwrap();
    db.insert_event(&event("blog", EventKind::Crash, T0))
        .unwrap();

    let first = db.events_page(&all("loja"), 2).unwrap();
    assert_eq!(first.len(), 3, "limit + 1 avisa que há mais");
    assert_eq!(first[0].kind, EventKind::Stop);

    let filter = EventFilter {
        kinds: vec![EventKind::Crash],
        since_ms: Some(T0 + 2 * HOUR),
        ..all("loja")
    };
    assert_eq!(db.events_page(&filter, 50).unwrap().len(), 3);

    let older = EventFilter {
        before_id: Some(first[1].id),
        ..all("loja")
    };
    let rest = db.events_page(&older, 50).unwrap();
    assert!(rest.iter().all(|e| e.id < first[1].id));
    assert_eq!(rest.len(), 4);
    assert!(
        db.events_page(&EventFilter::default(), 50)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn last_notable_ignores_routine_events() {
    let db = seeded_db();
    db.insert_event(&event("loja", EventKind::Crash, T0))
        .unwrap();
    db.insert_event(&event("loja", EventKind::Restart, T0 + HOUR))
        .unwrap();
    let last = db.last_notable_events(&[app("loja"), app("blog")]).unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].kind, EventKind::Crash);
}

#[test]
fn prune_drops_only_what_is_past_retention() {
    let db = seeded_db();
    let day = 24 * HOUR;
    db.insert_event(&event("loja", EventKind::Crash, T0))
        .unwrap();
    db.insert_event(&event("loja", EventKind::OomKill, T0 + 20 * day))
        .unwrap();
    let removed = db.prune_events(T0 + 31 * day, 30 * day).unwrap();
    assert_eq!(removed, 1);
    let left = db.events_page(&all("loja"), 50).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].kind, EventKind::OomKill);
}

#[test]
fn detail_is_capped() {
    let long = "x".repeat(MAX_DETAIL_CHARS * 2);
    let event = NewEvent::observed(&app("loja"), EventKind::Crash, T0, Some(long));
    assert_eq!(event.detail.unwrap().chars().count(), MAX_DETAIL_CHARS);
}

#[test]
fn health_observer_records_once_per_transition() {
    let db = seeded_db();
    let observer = HealthEvents::new(db.clone());
    let change = StateChange {
        app: "loja".to_string(),
        at_ms: T0,
        from: Some(AvailabilityState::Healthy),
        to: AvailabilityState::Unhealthy,
        detail: Some("HTTP 503".to_string()),
    };
    observer.on_change(&change);
    observer.on_change(&change);
    let page = db.events_page(&all("loja"), 50).unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].kind, EventKind::HealthDown);
}

#[test]
fn cursor_round_trips_through_the_database() {
    let db = seeded_db();
    let name = app("loja");
    assert_eq!(db.event_cursor(&name).unwrap(), None);
    let saved = cursor(ObservedState::Failed, Some(3), Some(8));
    db.save_event_cursor(&name, &saved).unwrap();
    assert_eq!(db.event_cursor(&name).unwrap(), Some(saved));
}
