//! Disponibilidade contínua: o resultado de cada checagem periódica, o histórico por hora, o estado
//! atual de cada app e as transições entre estados.
//!
//! Quatro tabelas, todas com retenção explícita (`prune_availability`):
//! - `health_checks`: cada checagem (resultado, latência, código HTTP, motivo curto); retenção curta;
//! - `health_hourly`: agregado por hora, atualizado a cada checagem; é daqui que saem as
//!   porcentagens e o gráfico, e é o que fica 30 dias sem estourar o teto de disco;
//! - `health_state`: o estado atual e há quanto tempo, uma linha por app;
//! - `health_transitions`: uma linha por mudança de estado.
//!
//! Ponto de extensão da linha do tempo de eventos: toda mudança de estado devolve um
//! [`StateChange`] a quem gravou a checagem (o monitor do daemon) e fica em `health_transitions`,
//! lida por [`Db::transitions_since`]. Uma unidade que queira consumir transições (alerta, linha do
//! tempo) implementa [`TransitionObserver`] e a registra no monitor; nada aqui depende dela.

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
/// Quantas checagens seguidas precisam falhar para o app virar `unhealthy`.
pub const DEFAULT_FAILURE_THRESHOLD: u32 = 2;
/// Quanto tempo as checagens brutas ficam no banco.
pub const DEFAULT_RAW_RETENTION_HOURS: u64 = 48;
/// Quanto tempo ficam os agregados horários, as transições e, portanto, os incidentes.
pub const DEFAULT_RETENTION_DAYS: u64 = 30;
/// Teto de transições lidas para montar os incidentes de um app.
const TRANSITIONS_READ_CAP: i64 = 5_000;

/// Resultado de uma checagem, já resumido.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub result: CheckResult,
    pub probe: ProbeKind,
    pub latency_ms: Option<u64>,
    pub http_status: Option<u16>,
    /// Motivo curto, sem detalhe interno.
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

/// O estado gravado de um app.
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

/// Uma mudança de estado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateChange {
    pub app: String,
    pub at_ms: i64,
    pub from: Option<AvailabilityState>,
    pub to: AvailabilityState,
    pub detail: Option<String>,
}

/// Uma checagem lida do banco.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCheck {
    pub at_ms: i64,
    pub outcome: CheckOutcome,
}

/// O agregado de uma hora.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HourlyRow {
    pub hour_ms: i64,
    pub checks: u64,
    pub ok_checks: u64,
    pub latency_sum_ms: u64,
    pub latency_samples: u64,
    pub latency_max_ms: u64,
}

/// O que `prune_availability` apagou.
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
    /// Grava uma checagem e atualiza o agregado da hora, o estado e, se mudou, a transição, tudo
    /// numa transação. Gravar a mesma checagem (mesmo `at_ms`) de novo troca a linha bruta mas
    /// soma de novo no agregado: o monitor roda uma rodada por vez, então isso não acontece.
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

    /// Agregados das horas com `hour_ms >= since_hour_ms`, do mais antigo para o mais novo.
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

    /// Transições com `at_ms >= since_ms`, da mais antiga para a mais nova. É o ponto de leitura
    /// da linha do tempo de eventos.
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

    /// As últimas `limit` checagens brutas, da mais nova para a mais antiga.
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

    /// Apaga checagens brutas, agregados e transições mais velhos que a retenção de cada um.
    /// O estado atual de cada app fica.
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
                // A hora inteira sai quando termina antes do limite.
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
