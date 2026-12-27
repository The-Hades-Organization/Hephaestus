//! Continuous availability: the result of each periodic check, the hourly history, the current
//! state of each app and the transitions between states.
//!
//! Four tables, all with explicit retention (`prune_availability`):
//! - `health_checks`: each check (result, latency, HTTP code, short reason); short retention;
//! - `health_hourly`: hourly aggregate, updated at every check; the percentages and the chart come
//!   from it, and it is what stays for 30 days without going over the disk cap;
//! - `health_state`: the current state and since when, one row per app;
//! - `health_transitions`: one row per state change.
//!
//! Extension point of the event timeline: every state change returns a [`StateChange`] to whoever
//! recorded the check (the daemon's monitor) and stays in `health_transitions`, read by
//! [`Db::transitions_since`]. A module that wants to consume transitions (alert, timeline)
//! implements [`TransitionObserver`] and registers it in the monitor; nothing here depends on it.

mod decide;
mod monitor;
mod report;

use hephaestus_api::tr;
use hephaestus_api::{AvailabilityState, CheckResult, ProbeKind};
use rusqlite::{OptionalExtension, params};

use crate::app::AppName;
use crate::error::CoreError;
use crate::store::Db;

pub use decide::{Decision, decide};
pub use monitor::{
    AvailabilityProbe, CheckSettings, NetworkProbe, ProbeTarget, TransitionObserver, check_app,
};
pub use report::{availability_report, availability_summary_row, build_incidents};

pub const MS_PER_HOUR: i64 = 3_600_000;
/// How many checks in a row have to fail for the app to become `unhealthy`.
pub const DEFAULT_FAILURE_THRESHOLD: u32 = 2;
/// How long the raw checks stay in the database.
pub const DEFAULT_RAW_RETENTION_HOURS: u64 = 48;
/// How long the hourly aggregates, the transitions and, therefore, the incidents stay.
pub const DEFAULT_RETENTION_DAYS: u64 = 30;
/// Cap of transitions read to build an app's incidents.
const TRANSITIONS_READ_CAP: i64 = 5_000;

/// Result of a check, already summarized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub result: CheckResult,
    pub probe: ProbeKind,
    pub latency_ms: Option<u64>,
    pub http_status: Option<u16>,
    /// Short reason, without internal detail.
    pub detail: Option<String>,
}

impl CheckOutcome {
    pub fn stopped() -> Self {
        Self {
            result: CheckResult::Stopped,
            probe: ProbeKind::Unit,
            latency_ms: None,
            http_status: None,
            detail: None,
        }
    }

    pub fn unit_inactive() -> Self {
        Self {
            result: CheckResult::Failed,
            probe: ProbeKind::Unit,
            latency_ms: None,
            http_status: None,
            detail: Some(tr("inactive unit", "unit inativa").to_string()),
        }
    }
}

/// The stored state of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredState {
    pub state: AvailabilityState,
    pub since_ms: i64,
    pub last_check_ms: i64,
    pub probe: ProbeKind,
    pub latency_ms: Option<u64>,
    pub http_status: Option<u16>,
    pub detail: Option<String>,
    pub consecutive_failures: u32,
}

/// A state change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateChange {
    pub app: String,
    pub at_ms: i64,
    pub from: Option<AvailabilityState>,
    pub to: AvailabilityState,
    pub detail: Option<String>,
}

/// A check read from the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCheck {
    pub at_ms: i64,
    pub outcome: CheckOutcome,
}

/// The aggregate of one hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HourlyRow {
    pub hour_ms: i64,
    pub checks: u64,
    pub ok_checks: u64,
    pub latency_sum_ms: u64,
    pub latency_samples: u64,
    pub latency_max_ms: u64,
}

/// What `prune_availability` deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pruned {
    pub checks: usize,
    pub hourly: usize,
    pub transitions: usize,
}

pub const fn hour_start(at_ms: i64) -> i64 {
    at_ms - at_ms.rem_euclid(MS_PER_HOUR)
}

fn to_i64(value: u64) -> Result<i64, CoreError> {
    i64::try_from(value).map_err(|_| {
        CoreError::Internal(
            tr(
                "check value out of range",
                "valor de checagem fora da faixa",
            )
            .into(),
        )
    })
}

fn state_parse(text: &str) -> Result<AvailabilityState, CoreError> {
    AvailabilityState::parse(text).ok_or_else(|| {
        CoreError::Internal(tr!(
            "invalid state in the database: {text}",
            "estado inválido no banco: {text}"
        ))
    })
}

fn probe_parse(text: &str) -> Result<ProbeKind, CoreError> {
    ProbeKind::parse(text).ok_or_else(|| {
        CoreError::Internal(tr!(
            "invalid check kind in the database: {text}",
            "tipo de checagem inválido no banco: {text}"
        ))
    })
}

fn result_parse(text: &str) -> Result<CheckResult, CoreError> {
    CheckResult::parse(text).ok_or_else(|| {
        CoreError::Internal(tr!(
            "invalid result in the database: {text}",
            "resultado inválido no banco: {text}"
        ))
    })
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

impl Db {
    /// Records a check and updates the hour's aggregate, the state and, if it changed, the
    /// transition, all in one transaction. Recording the same check (same `at_ms`) again replaces
    /// the raw row but adds to the aggregate again: the monitor runs one round at a time, so that
    /// does not happen.
    pub fn record_check(
        &self,
        app: &AppName,
        at_ms: i64,
        outcome: &CheckOutcome,
        failure_threshold: u32,
    ) -> Result<Option<StateChange>, CoreError> {
        let latency = outcome.latency_ms.map(to_i64).transpose()?;
        self.with(|conn| {
            let tx = conn.transaction()?;
            let previous = read_state(&tx, app)?;
            let decision = decide(previous.as_ref(), outcome, failure_threshold);
            tx.execute(
                "INSERT OR REPLACE INTO health_checks \
                 (app, at_ms, result, probe, latency_ms, http_status, detail) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    app.as_str(),
                    at_ms,
                    outcome.result.as_str(),
                    outcome.probe.as_str(),
                    latency,
                    outcome.http_status,
                    outcome.detail
                ],
            )?;
            if outcome.result != CheckResult::Stopped {
                add_to_hour(&tx, app, at_ms, outcome, latency)?;
            }
            let since_ms = match (&previous, decision.changed) {
                (Some(prev), false) => prev.since_ms,
                _ => at_ms,
            };
            tx.execute(
                "INSERT INTO health_state (app, state, since_ms, last_check_ms, probe, latency_ms, \
                 http_status, detail, consecutive_failures) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
                 ON CONFLICT (app) DO UPDATE SET state = excluded.state, since_ms = excluded.since_ms, \
                 last_check_ms = excluded.last_check_ms, probe = excluded.probe, \
                 latency_ms = excluded.latency_ms, http_status = excluded.http_status, \
                 detail = excluded.detail, consecutive_failures = excluded.consecutive_failures",
                params![
                    app.as_str(),
                    decision.state.as_str(),
                    since_ms,
                    at_ms,
                    outcome.probe.as_str(),
                    latency,
                    outcome.http_status,
                    outcome.detail,
                    decision.consecutive_failures
                ],
            )?;
            let change = decision.changed.then(|| StateChange {
                app: app.as_str().to_string(),
                at_ms,
                from: previous.as_ref().map(|prev| prev.state),
                to: decision.state,
                detail: outcome.detail.clone(),
            });
            if let Some(change) = &change {
                tx.execute(
                    "INSERT INTO health_transitions (app, at_ms, from_state, to_state, detail) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        app.as_str(),
                        at_ms,
                        change.from.map(AvailabilityState::as_str),
                        change.to.as_str(),
                        change.detail
                    ],
                )?;
            }
            tx.commit()?;
            Ok(change)
        })
    }

    pub fn availability_state(&self, app: &AppName) -> Result<Option<StoredState>, CoreError> {
        self.with(|conn| read_state(conn, app))
    }

    /// Aggregates of the hours with `hour_ms >= since_hour_ms`, oldest first.
    pub fn hourly_since(
        &self,
        app: &AppName,
        since_hour_ms: i64,
    ) -> Result<Vec<HourlyRow>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT hour_ms, checks, ok_checks, latency_sum_ms, latency_samples, latency_max_ms \
                 FROM health_hourly WHERE app = ?1 AND hour_ms >= ?2 ORDER BY hour_ms",
            )?;
            let rows = statement
                .query_map(params![app.as_str(), since_hour_ms], |row| {
                    Ok(HourlyRow {
                        hour_ms: row.get(0)?,
                        checks: unsigned(row.get(1)?),
                        ok_checks: unsigned(row.get(2)?),
                        latency_sum_ms: unsigned(row.get(3)?),
                        latency_samples: unsigned(row.get(4)?),
                        latency_max_ms: unsigned(row.get(5)?),
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Transitions with `at_ms >= since_ms`, oldest first. This is the read point of the event
    /// timeline.
    pub fn transitions_since(
        &self,
        app: &AppName,
        since_ms: i64,
    ) -> Result<Vec<StateChange>, CoreError> {
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT at_ms, from_state, to_state, detail FROM health_transitions \
                 WHERE app = ?1 AND at_ms >= ?2 ORDER BY at_ms, id LIMIT ?3",
            )?;
            let rows = statement
                .query_map(
                    params![app.as_str(), since_ms, TRANSITIONS_READ_CAP],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    },
                )?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(at_ms, from, to, detail)| {
                    Ok(StateChange {
                        app: app.as_str().to_string(),
                        at_ms,
                        from: from.as_deref().map(state_parse).transpose()?,
                        to: state_parse(&to)?,
                        detail,
                    })
                })
                .collect()
        })
    }

    /// The last `limit` raw checks, newest first.
    pub fn recent_checks(
        &self,
        app: &AppName,
        limit: usize,
    ) -> Result<Vec<StoredCheck>, CoreError> {
        let limit = i64::try_from(limit).map_err(|_| {
            CoreError::Internal(
                tr(
                    "check limit out of range",
                    "limite de checagens fora da faixa",
                )
                .into(),
            )
        })?;
        self.with(|conn| {
            let mut statement = conn.prepare(
                "SELECT at_ms, result, probe, latency_ms, http_status, detail FROM health_checks \
                 WHERE app = ?1 ORDER BY at_ms DESC LIMIT ?2",
            )?;
            let rows = statement
                .query_map(params![app.as_str(), limit], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, Option<u16>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(at_ms, result, probe, latency, http_status, detail)| {
                    Ok(StoredCheck {
                        at_ms,
                        outcome: CheckOutcome {
                            result: result_parse(&result)?,
                            probe: probe_parse(&probe)?,
                            latency_ms: latency.map(unsigned),
                            http_status,
                            detail,
                        },
                    })
                })
                .collect()
        })
    }

    /// Deletes raw checks, aggregates and transitions older than the retention of each one. The
    /// current state of each app stays.
    pub fn prune_availability(
        &self,
        now_ms: i64,
        raw_retention_ms: i64,
        retention_ms: i64,
    ) -> Result<Pruned, CoreError> {
        self.with(|conn| {
            let raw_limit = now_ms.saturating_sub(raw_retention_ms);
            let limit = now_ms.saturating_sub(retention_ms);
            Ok(Pruned {
                checks: conn.execute(
                    "DELETE FROM health_checks WHERE at_ms < ?1",
                    params![raw_limit],
                )?,
                // The whole hour goes when it ends before the limit.
                hourly: conn.execute(
                    "DELETE FROM health_hourly WHERE hour_ms + ?2 <= ?1",
                    params![limit, MS_PER_HOUR],
                )?,
                transitions: conn.execute(
                    "DELETE FROM health_transitions WHERE at_ms < ?1",
                    params![limit],
                )?,
            })
        })
    }
}

fn read_state(
    conn: &rusqlite::Connection,
    app: &AppName,
) -> Result<Option<StoredState>, CoreError> {
    let row = conn
        .query_row(
            "SELECT state, since_ms, last_check_ms, probe, latency_ms, http_status, detail, \
             consecutive_failures FROM health_state WHERE app = ?1",
            params![app.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<u16>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            },
        )
        .optional()?;
    row.map(
        |(state, since_ms, last_check_ms, probe, latency, http_status, detail, failures)| {
            Ok(StoredState {
                state: state_parse(&state)?,
                since_ms,
                last_check_ms,
                probe: probe_parse(&probe)?,
                latency_ms: latency.map(unsigned),
                http_status,
                detail,
                consecutive_failures: u32::try_from(failures).unwrap_or(u32::MAX),
            })
        },
    )
    .transpose()
}

fn add_to_hour(
    conn: &rusqlite::Connection,
    app: &AppName,
    at_ms: i64,
    outcome: &CheckOutcome,
    latency: Option<i64>,
) -> Result<(), CoreError> {
    let ok = i64::from(outcome.result == CheckResult::Ok);
    conn.execute(
        "INSERT INTO health_hourly (app, hour_ms, checks, ok_checks, latency_sum_ms, \
         latency_samples, latency_max_ms) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?4) \
         ON CONFLICT (app, hour_ms) DO UPDATE SET checks = checks + 1, \
         ok_checks = ok_checks + excluded.ok_checks, \
         latency_sum_ms = latency_sum_ms + excluded.latency_sum_ms, \
         latency_samples = latency_samples + excluded.latency_samples, \
         latency_max_ms = MAX(latency_max_ms, excluded.latency_max_ms)",
        params![
            app.as_str(),
            hour_start(at_ms),
            ok,
            latency.unwrap_or(0),
            i64::from(latency.is_some())
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
