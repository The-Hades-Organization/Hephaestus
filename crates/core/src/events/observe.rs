//! Eventos que só se observam: o amostrador compara o que lê agora com o que viu na rodada
//! anterior (o cursor, gravado no SQLite para sobreviver a uma reinicialização do daemon).
//!
//! A decisão é a função pura [`diff`]; [`record_observation`] lê a unit, chama `diff` e grava.

use hephaestus_api::{EventKind, ObservedState};
use rusqlite::{OptionalExtension, params};

use super::NewEvent;
use crate::app::AppName;
use crate::error::CoreError;
use crate::store::Db;
use crate::systemd::{ServiceManager, observed_from, unit_name};

/// Reinícios do systemd entre duas amostras a partir dos quais o app está num laço de quedas.
pub const RESTART_BURST_MIN: u32 = 3;

/// O que a rodada leu da unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub observed: ObservedState,
    /// `NRestarts` do systemd (reinícios automáticos desde que a unit subiu).
    pub restarts: Option<u32>,
    /// Código de saída do processo principal.
    pub exit_code: Option<i32>,
    /// Contador `oom_kill` de `memory.events` da cgroup do app.
    pub oom_kills: Option<u64>,
}

/// O que se guarda de uma rodada para a seguinte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub observed: ObservedState,
    pub restarts: Option<u32>,
    pub oom_kills: Option<u64>,
}

/// Eventos entre a rodada anterior e esta. Sem rodada anterior só se fixa a linha de base:
/// contadores acumulados da subida do daemon não são fatos novos. Contador que diminuiu (a cgroup
/// ou a unit recomeçou) também só vira linha de base.
pub fn diff(
    app: &AppName,
    previous: Option<&Cursor>,
    now: &Observation,
    at_ms: i64,
) -> (Vec<NewEvent>, Cursor) {
    // Valor ausente agora (leitura falhou) não apaga o que já se sabia.
    let cursor = Cursor {
        observed: now.observed,
        restarts: now.restarts.or(previous.and_then(|p| p.restarts)),
        oom_kills: now.oom_kills.or(previous.and_then(|p| p.oom_kills)),
    };
    let Some(previous) = previous else {
        return (Vec::new(), cursor);
    };
    let mut events = Vec::new();
    let exit = now
        .exit_code
        .map_or_else(String::new, |code| format!(" (código de saída {code})"));

    let failed_now =
        now.observed == ObservedState::Failed && previous.observed != ObservedState::Failed;
    if failed_now {
        events.push(NewEvent::observed(
            app,
            EventKind::Crash,
            at_ms,
            Some(format!("a unit falhou{exit}")),
        ));
    }
    let restarted = increase(previous.restarts, now.restarts);
    if let Some(times) = restarted {
        if !failed_now {
            events.push(NewEvent::observed(
                app,
                EventKind::Crash,
                at_ms,
                Some(format!("reiniciada pelo systemd após falha{exit}")),
            ));
        }
        if times >= u64::from(RESTART_BURST_MIN) {
            events.push(NewEvent::observed(
                app,
                EventKind::RestartBurst,
                at_ms,
                Some(format!("{times} reinícios do systemd entre duas amostras")),
            ));
        }
    }
    if let Some(kills) = increase(previous.oom_kills, now.oom_kills) {
        events.push(NewEvent::observed(
            app,
            EventKind::OomKill,
            at_ms,
            Some(format!("{kills} processo(s) morto(s) por falta de memória")),
        ));
    }
    (events, cursor)
}

/// Quanto o contador cresceu; `None` se não cresceu, regrediu ou falta um dos lados.
fn increase<T: Into<u64> + Copy>(before: Option<T>, after: Option<T>) -> Option<u64> {
    let (before, after) = (before?.into(), after?.into());
    after.checked_sub(before).filter(|delta| *delta > 0)
}

impl Db {
    pub fn event_cursor(&self, app: &AppName) -> Result<Option<Cursor>, CoreError> {
        self.with(|conn| {
            let row = conn
                .query_row(
                    "SELECT observed, restarts, oom_kills FROM event_cursors WHERE app = ?1",
                    params![app.as_str()],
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

    pub fn save_event_cursor(&self, app: &AppName, cursor: &Cursor) -> Result<(), CoreError> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO event_cursors (app, observed, restarts, oom_kills) \
                 VALUES (?1, ?2, ?3, ?4) ON CONFLICT(app) DO UPDATE SET \
                 observed = excluded.observed, restarts = excluded.restarts, \
                 oom_kills = excluded.oom_kills",
                params![
                    app.as_str(),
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

/// Lê a unit do app, compara com a rodada anterior e grava o que for novo. Devolve quantos
/// eventos entraram. Falha vira erro de quem chama (o amostrador registra e segue).
pub fn record_observation(
    db: &Db,
    services: &dyn ServiceManager,
    app: &AppName,
    at_ms: i64,
) -> Result<usize, CoreError> {
    let unit = unit_name(app);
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
    let previous = db.event_cursor(app)?;
    let (events, cursor) = diff(app, previous.as_ref(), &now, at_ms);
    let mut recorded = 0;
    for event in &events {
        if db.insert_event(event)? {
            recorded += 1;
        }
    }
    db.save_event_cursor(app, &cursor)?;
    Ok(recorded)
}
