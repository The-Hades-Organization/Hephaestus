//! Montagem pura do que a API devolve: porcentagens, série horária e incidentes.

use hephaestus_api::{
    AvailabilityPercent, AvailabilityPoint, AvailabilityRange, AvailabilityReport,
    AvailabilityState, AvailabilitySummaryRow, CheckView, Incident, MAX_INCIDENTS,
    MAX_RECENT_CHECKS, StateTransition,
};

use super::{HourlyRow, MS_PER_HOUR, StateChange, StoredCheck, hour_start};
use crate::app::AppName;
use crate::error::CoreError;
use crate::iso_utc;
use crate::store::Db;

const MS_PER_SEC: i64 = 1_000;
const PERCENT: f64 = 100.0;

/// Porcentagem de checagens saudáveis nas últimas `hours` horas, alinhadas à hora (a hora em curso
/// entra inteira). `None` sem nenhuma checagem na janela.
fn percent_over(rows: &[HourlyRow], now_ms: i64, hours: u64) -> Option<f64> {
    let first = first_hour(now_ms, hours);
    let (checks, ok) = rows
        .iter()
        .filter(|row| row.hour_ms >= first)
        .fold((0_u64, 0_u64), |(checks, ok), row| {
            (checks + row.checks, ok + row.ok_checks)
        });
    if checks == 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    Some(ok as f64 / checks as f64 * PERCENT)
}

fn first_hour(now_ms: i64, hours: u64) -> i64 {
    let span = i64::try_from(hours.saturating_sub(1)).unwrap_or(i64::MAX);
    hour_start(now_ms).saturating_sub(span.saturating_mul(MS_PER_HOUR))
}

fn percentages(rows: &[HourlyRow], now_ms: i64) -> AvailabilityPercent {
    AvailabilityPercent {
        last_24h: percent_over(rows, now_ms, AvailabilityRange::Day.hours()),
        last_7d: percent_over(rows, now_ms, AvailabilityRange::Week.hours()),
        last_30d: percent_over(rows, now_ms, AvailabilityRange::Month.hours()),
    }
}

/// Uma ponta por hora da janela, inclusive as sem checagem (o gráfico mostra o buraco).
fn points(rows: &[HourlyRow], now_ms: i64, range: AvailabilityRange) -> Vec<AvailabilityPoint> {
    let first = first_hour(now_ms, range.hours());
    let by_hour: std::collections::HashMap<i64, &HourlyRow> =
        rows.iter().map(|row| (row.hour_ms, row)).collect();
    (0..i64::try_from(range.hours()).unwrap_or(0))
        .map(|index| {
            let hour = first + index * MS_PER_HOUR;
            let at = iso_utc(hour);
            match by_hour.get(&hour) {
                Some(row) if row.checks > 0 => point_of(at, row),
                _ => AvailabilityPoint {
                    at,
                    checks: 0,
                    availability_percent: None,
                    latency_avg_ms: None,
                    latency_max_ms: None,
                },
            }
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn point_of(at: String, row: &HourlyRow) -> AvailabilityPoint {
    AvailabilityPoint {
        at,
        checks: row.checks,
        availability_percent: Some(row.ok_checks as f64 / row.checks as f64 * PERCENT),
        latency_avg_ms: (row.latency_samples > 0)
            .then(|| row.latency_sum_ms as f64 / row.latency_samples as f64),
        latency_max_ms: (row.latency_samples > 0).then_some(row.latency_max_ms),
    }
}

/// Incidentes (períodos em `unhealthy`) a partir das transições em ordem do mais antigo para o
/// mais novo; o resultado vem do mais novo para o mais antigo, no máximo [`MAX_INCIDENTS`].
/// O incidente termina na transição seguinte; sem ela, segue aberto e a duração vai até `now_ms`.
pub fn build_incidents(transitions: &[StateChange], now_ms: i64) -> Vec<Incident> {
    let mut incidents = Vec::new();
    let mut open: Option<&StateChange> = None;
    for change in transitions {
        if change.to == AvailabilityState::Unhealthy {
            if open.is_none() {
                open = Some(change);
            }
        } else if let Some(start) = open.take() {
            incidents.push(incident(start, Some(change.at_ms), now_ms));
        }
    }
    if let Some(start) = open {
        incidents.push(incident(start, None, now_ms));
    }
    incidents.reverse();
    incidents.truncate(MAX_INCIDENTS);
    incidents
}

fn incident(start: &StateChange, end_ms: Option<i64>, now_ms: i64) -> Incident {
    let until = end_ms.unwrap_or(now_ms);
    Incident {
        started_at: iso_utc(start.at_ms),
        ended_at: end_ms.map(iso_utc),
        duration_secs: u64::try_from(until.saturating_sub(start.at_ms) / MS_PER_SEC).unwrap_or(0),
        detail: start.detail.clone(),
    }
}

fn transition_view(change: &StateChange) -> StateTransition {
    StateTransition {
        at: iso_utc(change.at_ms),
        from: change.from,
        to: change.to,
        detail: change.detail.clone(),
    }
}

fn check_view(check: &StoredCheck) -> CheckView {
    CheckView {
        at: iso_utc(check.at_ms),
        result: check.outcome.result,
        probe: check.outcome.probe,
        latency_ms: check.outcome.latency_ms,
        http_status: check.outcome.http_status,
        detail: check.outcome.detail.clone(),
    }
}

/// O relatório completo de um app.
pub fn availability_report(
    db: &Db,
    app: &AppName,
    range: AvailabilityRange,
    now_ms: i64,
    retention_ms: i64,
) -> Result<AvailabilityReport, CoreError> {
    let widest = first_hour(now_ms, AvailabilityRange::Month.hours());
    let rows = db.hourly_since(app, widest)?;
    let state = db.availability_state(app)?;
    let mut transitions = db.transitions_since(app, now_ms.saturating_sub(retention_ms))?;
    let incidents = build_incidents(&transitions, now_ms);
    transitions.reverse();
    transitions.truncate(MAX_INCIDENTS);
    let recent = db.recent_checks(app, MAX_RECENT_CHECKS)?;
    let (state_now, since, last_check, probe, latency, http_status, detail) = match &state {
        Some(stored) => (
            stored.state,
            Some(iso_utc(stored.since_ms)),
            Some(iso_utc(stored.last_check_ms)),
            Some(stored.probe),
            stored.latency_ms,
            stored.http_status,
            stored.detail.clone(),
        ),
        None => (
            AvailabilityState::Unknown,
            None,
            None,
            None,
            None,
            None,
            None,
        ),
    };
    Ok(AvailabilityReport {
        app: app.as_str().to_string(),
        state: state_now,
        since,
        last_check_at: last_check,
        probe,
        latency_ms: latency,
        http_status,
        detail,
        availability: percentages(&rows, now_ms),
        range,
        step_secs: u64::try_from(MS_PER_HOUR / MS_PER_SEC).unwrap_or(3_600),
        points: points(&rows, now_ms, range),
        incidents,
        transitions: transitions.iter().map(transition_view).collect(),
        recent_checks: recent.iter().map(check_view).collect(),
    })
}

/// A linha do resumo da frota.
pub fn availability_summary_row(
    db: &Db,
    app: &AppName,
    now_ms: i64,
) -> Result<AvailabilitySummaryRow, CoreError> {
    let rows = db.hourly_since(app, first_hour(now_ms, AvailabilityRange::Month.hours()))?;
    let state = db.availability_state(app)?;
    Ok(AvailabilitySummaryRow {
        app: app.as_str().to_string(),
        state: state
            .as_ref()
            .map_or(AvailabilityState::Unknown, |s| s.state),
        since: state.as_ref().map(|s| iso_utc(s.since_ms)),
        last_check_at: state.as_ref().map(|s| iso_utc(s.last_check_ms)),
        latency_ms: state.as_ref().and_then(|s| s.latency_ms),
        detail: state.as_ref().and_then(|s| s.detail.clone()),
        availability: percentages(&rows, now_ms),
    })
}
