//! Linha do tempo de eventos por app, em SQLite.
//!
//! Dois caminhos alimentam a tabela, os dois idempotentes (`UNIQUE (app, kind, dedup)`):
//! - ações do próprio Hephaestus nascem em [`derive::from_operation`], no mesmo ponto que grava a
//!   auditoria da operação (`Manager::record_operation`), com o id do registro da trilha;
//! - o que só se observa (queda, falta de memória, reinício do systemd, mudança de saúde) vem do
//!   amostrador ([`observe`]) e do monitor de saúde ([`HealthEvents`]).
//!
//! A tabela tem retenção explícita (`[events] retention_days`, padrão 30): [`Db::prune_events`].

pub mod derive;
pub mod observe;

use hephaestus_api::tr;
use hephaestus_api::{EventKind, EventView};
use rusqlite::{OptionalExtension, params, params_from_iter};

use crate::app::AppName;
use crate::availability::{StateChange, TransitionObserver};
use crate::error::CoreError;
use crate::iso_utc;
use crate::store::Db;

pub use hephaestus_api::{DEFAULT_EVENTS_PAGE, MAX_EVENTS_PAGE};

/// Quanto tempo um evento fica no banco, se a config não disser.
pub const DEFAULT_RETENTION_DAYS: u64 = 30;
/// Maior retenção aceita na config.
pub const MAX_RETENTION_DAYS: u64 = 365;
/// Tamanho máximo do detalhe gravado (em caracteres).
pub const MAX_DETAIL_CHARS: usize = 200;

/// Um evento a gravar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub app: AppName,
    pub kind: EventKind,
    pub at_ms: i64,
    pub actor: Option<String>,
    pub detail: Option<String>,
    pub audit_id: Option<i64>,
    pub release: Option<String>,
    /// Chave de idempotência dentro de (app, tipo): o id da auditoria ou o instante da observação.
    pub dedup: String,
}

impl NewEvent {
    /// Evento observado (sem ator): a chave é o instante da amostra.
    pub fn observed(app: &AppName, kind: EventKind, at_ms: i64, detail: Option<String>) -> Self {
        Self {
            app: app.clone(),
            kind,
            at_ms,
            actor: None,
            detail: detail.map(|text| shorten(&text)),
            audit_id: None,
            release: None,
            dedup: format!("obs:{at_ms}"),
        }
    }
}

/// Corta o texto no teto de caracteres, sem partir um caractere ao meio.
pub(crate) fn shorten(text: &str) -> String {
    if text.chars().count() <= MAX_DETAIL_CHARS {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(MAX_DETAIL_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// Filtro de leitura. `apps` são os apps que o chamador pode ler (decididos antes, pela
/// autorização); lista vazia não devolve nada.
#[derive(Debug, Clone, Default)]
pub struct EventFilter {
    pub apps: Vec<AppName>,
    pub since_ms: Option<i64>,
    pub kinds: Vec<EventKind>,
    pub before_id: Option<i64>,
}

struct Row {
    id: i64,
    app: String,
    kind: String,
    at_ms: i64,
    actor: Option<String>,
    detail: Option<String>,
    audit_id: Option<i64>,
    release: Option<String>,
}

const COLUMNS: &str = "id, app, kind, at_ms, actor, detail, audit_id, release";

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: row.get(0)?,
        app: row.get(1)?,
        kind: row.get(2)?,
        at_ms: row.get(3)?,
        actor: row.get(4)?,
        detail: row.get(5)?,
        audit_id: row.get(6)?,
        release: row.get(7)?,
    })
}

fn view(row: Row) -> Result<EventView, CoreError> {
    let kind = EventKind::parse(&row.kind).ok_or_else(|| {
        CoreError::Internal(tr!(
            "invalid event kind in the database: {}",
            "tipo de evento inválido no banco: {}",
            row.kind
        ))
    })?;
    Ok(EventView {
        id: row.id,
        app: row.app,
        kind,
        at: iso_utc(row.at_ms),
        actor: row.actor,
        detail: row.detail,
        audit_id: row.audit_id,
        release: row.release,
    })
}

impl Db {
    /// Grava o evento; repetir a mesma chave não faz nada. Devolve se gravou.
    pub fn insert_event(&self, event: &NewEvent) -> Result<bool, CoreError> {
        self.with(|conn| {
            let inserted = conn.execute(
                "INSERT OR IGNORE INTO app_events \
                 (app, kind, at_ms, actor, detail, audit_id, release, dedup) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    event.app.as_str(),
                    event.kind.as_str(),
                    event.at_ms,
                    event.actor,
                    event.detail,
                    event.audit_id,
                    event.release,
                    event.dedup
                ],
            )?;
            Ok(inserted > 0)
        })
    }

    /// Uma página, do mais novo para o mais antigo (o `id` cresce com o tempo de gravação).
    /// Devolve até `limit + 1` itens: o excedente avisa que há mais.
    pub fn events_page(
        &self,
        filter: &EventFilter,
        limit: usize,
    ) -> Result<Vec<EventView>, CoreError> {
        if filter.apps.is_empty() {
            return Ok(Vec::new());
        }
        let fetch = i64::try_from(limit.saturating_add(1))
            .map_err(|_| CoreError::invalid(tr("limit out of range", "limit fora da faixa")))?;
        let mut bind: Vec<Box<dyn rusqlite::ToSql>> = vec![
            Box::new(filter.since_ms),
            Box::new(filter.before_id),
            Box::new(fetch),
        ];
        // Só marcadores numerados no texto: nomes e tipos vão sempre como parâmetros.
        let mut marks = |values: Vec<String>| {
            values
                .into_iter()
                .map(|value| {
                    bind.push(Box::new(value));
                    format!("?{}", bind.len())
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let apps = marks(filter.apps.iter().map(|a| a.as_str().to_string()).collect());
        let mut sql = format!(
            "SELECT {COLUMNS} FROM app_events WHERE app IN ({apps}) \
             AND (?1 IS NULL OR at_ms >= ?1) AND (?2 IS NULL OR id < ?2)"
        );
        if !filter.kinds.is_empty() {
            let kinds = marks(
                filter
                    .kinds
                    .iter()
                    .map(|k| k.as_str().to_string())
                    .collect(),
            );
            sql.push_str(&format!(" AND kind IN ({kinds})"));
        }
        sql.push_str(" ORDER BY id DESC LIMIT ?3");
        self.with(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement
                .query_map(params_from_iter(bind.iter()), read_row)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })?
        .into_iter()
        .map(view)
        .collect()
    }

    /// O último evento relevante (`EventKind::is_notable`) de cada app, pelo instante.
    pub fn last_notable_events(&self, apps: &[AppName]) -> Result<Vec<EventView>, CoreError> {
        let notable: Vec<&str> = EventKind::ALL
            .into_iter()
            .filter(|kind| kind.is_notable())
            .map(EventKind::as_str)
            .collect();
        let marks: Vec<String> = (2..2 + notable.len()).map(|n| format!("?{n}")).collect();
        let sql = format!(
            "SELECT {COLUMNS} FROM app_events WHERE app = ?1 AND kind IN ({}) \
             ORDER BY at_ms DESC, id DESC LIMIT 1",
            marks.join(", ")
        );
        self.with(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let mut rows = Vec::new();
            for app in apps {
                let bind = std::iter::once(app.as_str()).chain(notable.iter().copied());
                if let Some(row) = statement
                    .query_row(params_from_iter(bind), read_row)
                    .optional()?
                {
                    rows.push(row);
                }
            }
            Ok(rows)
        })?
        .into_iter()
        .map(view)
        .collect()
    }

    /// Apaga eventos mais velhos que a retenção. Devolve quantos.
    pub fn prune_events(&self, now_ms: i64, retention_ms: i64) -> Result<usize, CoreError> {
        self.with(|conn| {
            Ok(conn.execute(
                "DELETE FROM app_events WHERE at_ms < ?1",
                params![now_ms.saturating_sub(retention_ms)],
            )?)
        })
    }
}

/// Liga a saúde contínua à linha do tempo: queda e volta viram `health_down` e `health_up`.
pub struct HealthEvents {
    db: Db,
}

impl HealthEvents {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

impl TransitionObserver for HealthEvents {
    fn on_change(&self, change: &StateChange) {
        let Some(event) = derive::from_state_change(change) else {
            return;
        };
        if let Err(error) = self.db.insert_event(&event) {
            tracing::warn!(app = %change.app, error = %error, "events: could not write the health change");
        }
    }
}

#[cfg(test)]
mod tests;
