//! Events that are only observed: the sampler compares what it reads now with what it saw in the
//! previous round (the cursor, stored in SQLite to survive a daemon restart).
//!
//! The decision is the pure function [`diff`]; [`record_observation`] reads the unit, calls `diff`
//! and writes.

use hephaestus_api::tr;
use hephaestus_api::{EventKind, ObservedState};
use rusqlite::{OptionalExtension, params};

use super::NewEvent;
use crate::app::AppName;
use crate::error::CoreError;
use crate::store::{Db, instance_column};
use crate::systemd::{ServiceManager, app_instance_unit, observed_from};

/// systemd restarts between two samples from which the app is in a crash loop.
pub const RESTART_BURST_MIN: u32 = 3;

/// What the round read from the unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub observed: ObservedState,
    /// systemd's `NRestarts` (automatic restarts since the unit started).
    pub restarts: Option<u32>,
    /// Exit code of the main process.
    pub exit_code: Option<i32>,
    /// `oom_kill` counter from the `memory.events` of the app's cgroup.
    pub oom_kills: Option<u64>,
}

/// What is kept from one round to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub observed: ObservedState,
    pub restarts: Option<u32>,
    pub oom_kills: Option<u64>,
}

/// Events between the previous round and this one. Without a previous round it only sets the
/// baseline: counters accumulated before the daemon started are not new facts. A counter that went
/// down (the cgroup or the unit started over) also just becomes the baseline.
pub fn diff(
    app: &AppName,
    previous: Option<&Cursor>,
    now: &Observation,
    at_ms: i64,
) -> (Vec<NewEvent>, Cursor) {
    // A value missing now (the read failed) does not erase what was already known.
    let cursor = Cursor {
        observed: now.observed,
        restarts: now.restarts.or(previous.and_then(|p| p.restarts)),
        oom_kills: now.oom_kills.or(previous.and_then(|p| p.oom_kills)),
    };
    let Some(previous) = previous else {
        return (Vec::new(), cursor);
    };
    let mut events = Vec::new();
    let exit = now.exit_code.map_or_else(String::new, |code| {
        tr!(" (exit code {code})", " (código de saída {code})")
    });

    let failed_now =
        now.observed == ObservedState::Failed && previous.observed != ObservedState::Failed;
    if failed_now {
        events.push(NewEvent::observed(
            app,
            EventKind::Crash,
            at_ms,
            Some(tr!("the unit failed{exit}", "a unit falhou{exit}")),
        ));
    }
    let restarted = increase(previous.restarts, now.restarts);
    if let Some(times) = restarted {
        if !failed_now {
            events.push(NewEvent::observed(
                app,
                EventKind::Crash,
                at_ms,
                Some(tr!(
                    "restarted by systemd after a failure{exit}",
                    "reiniciada pelo systemd após falha{exit}"
                )),
            ));
        }
        if times >= u64::from(RESTART_BURST_MIN) {
            events.push(NewEvent::observed(
                app,
                EventKind::RestartBurst,
                at_ms,
                Some(tr!(
                    "{times} systemd restarts between two samples",
                    "{times} reinícios do systemd entre duas amostras"
                )),
            ));
        }
    }
    if let Some(kills) = increase(previous.oom_kills, now.oom_kills) {
        events.push(NewEvent::observed(
            app,
            EventKind::OomKill,
            at_ms,
            Some(tr!(
                "{kills} process(es) killed for lack of memory",
                "{kills} processo(s) morto(s) por falta de memória"
            )),
        ));
    }
    (events, cursor)
}

/// How much the counter grew; `None` if it did not grow, went back or one of the sides is missing.
fn increase<T: Into<u64> + Copy>(before: Option<T>, after: Option<T>) -> Option<u64> {
    let (before, after) = (before?.into(), after?.into());
    after.checked_sub(before).filter(|delta| *delta > 0)
}

/// Reads each instance of the app, compares with the previous round and writes what is new. Returns
/// how many events were added. A failure becomes the caller's error (the sampler logs it and goes
/// on). An event of instance 1.. carries the index in the detail and in the deduplication key, so
/// that two crashes in the same round do not merge.
pub fn record_observation(
    db: &Db,
    services: &dyn ServiceManager,
    target: &crate::app::App,
    at_ms: i64,
) -> Result<usize, CoreError> {
    let app = &target.name;
    let mut recorded = 0;
    for index in 0..target.instance_count() {
        let unit = app_instance_unit(target, index);
        let observed = services
            .status(&unit)
            .map_or(ObservedState::Unknown, |status| observed_from(&status));
        let details = services.details(&unit);
        let now = Observation {
            observed,
            restarts: details.restarts,
            exit_code: details.exit_code,
            oom_kills: services.oom_kills(&unit),
        };
        let previous = db.event_cursor_of(app, index)?;
        let (mut events, cursor) = diff(app, previous.as_ref(), &now, at_ms);
        for event in &mut events {
            mark_instance(event, index);
            if db.insert_event(event)? {
                recorded += 1;
            }
        }
        db.save_event_cursor_of(app, index, &cursor)?;
    }
    Ok(recorded)
}

fn mark_instance(event: &mut NewEvent, index: usize) {
    if index == 0 {
        return;
    }
    event.dedup = format!("{}:i{index}", event.dedup);
    let detail = event.detail.take().unwrap_or_default();
    event.detail = Some(super::shorten(&tr!(
        "instance {index}: {detail}",
        "instância {index}: {detail}"
    )));
}

impl Db {
    /// Cursor of instance 0 (the app's original unit).
    pub fn event_cursor(&self, app: &AppName) -> Result<Option<Cursor>, CoreError> {
        self.event_cursor_of(app, 0)
    }

    pub fn save_event_cursor(&self, app: &AppName, cursor: &Cursor) -> Result<(), CoreError> {
        self.save_event_cursor_of(app, 0, cursor)
    }

    pub fn event_cursor_of(
        &self,
        app: &AppName,
        instance: usize,
    ) -> Result<Option<Cursor>, CoreError> {
        self.with(|conn| {
            let row = conn
                .query_row(
                    "SELECT observed, restarts, oom_kills FROM event_cursors_by_instance \
                     WHERE app = ?1 AND idx = ?2",
                    params![app.as_str(), instance_column(instance)?],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                        ))
                    },
                )
                .optional()?;
            Ok(row.map(|(observed, restarts, oom_kills)| Cursor {
                observed: observed
                    .as_deref()
                    .map_or(ObservedState::Unknown, observed_parse),
                restarts: restarts.and_then(|v| u32::try_from(v).ok()),
                oom_kills: oom_kills.and_then(|v| u64::try_from(v).ok()),
            }))
        })
    }

    pub fn save_event_cursor_of(
        &self,
        app: &AppName,
        instance: usize,
        cursor: &Cursor,
    ) -> Result<(), CoreError> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO event_cursors_by_instance (app, idx, observed, restarts, oom_kills) \
                 VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(app, idx) DO UPDATE SET \
                 observed = excluded.observed, restarts = excluded.restarts, \
                 oom_kills = excluded.oom_kills",
                params![
                    app.as_str(),
                    instance_column(instance)?,
                    observed_text(cursor.observed),
                    cursor.restarts,
                    cursor.oom_kills.and_then(|v| i64::try_from(v).ok()),
                ],
            )?;
            Ok(())
        })
    }
}

const fn observed_text(state: ObservedState) -> &'static str {
    match state {
        ObservedState::Running => "running",
        ObservedState::Stopped => "stopped",
        ObservedState::Failed => "failed",
        ObservedState::Transitioning => "transitioning",
        _ => "unknown",
    }
}

fn observed_parse(text: &str) -> ObservedState {
    match text {
        "running" => ObservedState::Running,
        "stopped" => ObservedState::Stopped,
        "failed" => ObservedState::Failed,
        "transitioning" => ObservedState::Transitioning,
        _ => ObservedState::Unknown,
    }
}
