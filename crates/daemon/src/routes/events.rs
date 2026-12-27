//! `GET /v1/apps/{name}/events`, `GET /v1/events` e `GET /v1/events/summary`: linha do tempo dos
//! apps. Só leitura (`app.read`), com página de teto fixo.

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::tr;
use hephaestus_api::{EventKind, EventPage, EventSummary};
use hephaestus_core::logs;
use hephaestus_core::manager::EventsQuery;
use serde::Deserialize;

use crate::error::ApiError;
use crate::extract::{ApiQuery, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/apps/{name}/events", get(app_events))
        .route("/v1/events", get(feed))
        .route("/v1/events/summary", get(summary))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    since: Option<String>,
    types: Option<String>,
    limit: Option<usize>,
    before_id: Option<i64>,
}

/// `types` é uma lista separada por vírgula; tipo desconhecido é recusado, não ignorado.
fn parse_kinds(text: &str) -> Result<Vec<EventKind>, ApiError> {
    let mut kinds = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let kind = EventKind::parse(part).ok_or_else(|| {
            ApiError::invalid(tr!(
                "unknown event kind: {part}",
                "tipo de evento desconhecido: {part}"
            ))
        })?;
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    Ok(kinds)
}

fn query_of(params: Params) -> Result<EventsQuery, ApiError> {
    Ok(EventsQuery {
        since: params.since.as_deref().map(logs::parse_since).transpose()?,
        kinds: params
            .types
            .as_deref()
            .map(parse_kinds)
            .transpose()?
            .unwrap_or_default(),
        before_id: params.before_id,
        limit: params.limit,
    })
}

async fn app_events(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiQuery(params): ApiQuery<Params>,
) -> Result<Json<EventPage>, ApiError> {
    let query = query_of(params)?;
    let page = state
        .blocking(move |manager| manager.app_events(&caller, &name, &query))
        .await?;
    Ok(Json(page))
}

async fn feed(
    State(state): State<AppState>,
    Authed(caller): Authed,
    ApiQuery(params): ApiQuery<Params>,
) -> Result<Json<EventPage>, ApiError> {
    let query = query_of(params)?;
    let page = state
        .blocking(move |manager| manager.events_feed(&caller, &query))
        .await?;
    Ok(Json(page))
}

async fn summary(
    State(state): State<AppState>,
    Authed(caller): Authed,
) -> Result<Json<EventSummary>, ApiError> {
    let summary = state
        .blocking(move |manager| manager.events_summary(&caller))
        .await?;
    Ok(Json(summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_validated_and_deduplicated() {
        let kinds = parse_kinds("crash, oom_kill,crash").unwrap();
        assert_eq!(kinds, [EventKind::Crash, EventKind::OomKill]);
        assert!(parse_kinds("crash,boom").is_err());
        assert!(parse_kinds("").unwrap().is_empty());
    }

    #[test]
    fn query_rejects_a_bad_since() {
        let params = |since: &str| Params {
            since: Some(since.into()),
            types: None,
            limit: Some(10),
            before_id: None,
        };
        assert!(query_of(params("24h")).is_ok());
        assert!(query_of(params("ontem")).is_err());
    }
}
