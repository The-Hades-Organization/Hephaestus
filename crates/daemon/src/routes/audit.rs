use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::tr;
use hephaestus_api::{AuditPage, VerifyReport};
use hephaestus_core::audit::{AuditFilter, MAX_PAGE};
use serde::Deserialize;

use crate::error::ApiError;
use crate::extract::{ApiQuery, Authed};
use crate::state::AppState;

const DEFAULT_PAGE: usize = 50;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/audit", get(page))
        .route("/v1/audit/verify", get(verify))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PageParams {
    limit: Option<usize>,
    before_id: Option<i64>,
    actor: Option<String>,
    operation: Option<String>,
    outcome: Option<String>,
}

/// Filter text must be short and free of control characters: it becomes a query parameter, but the
/// cap keeps garbage out.
const MAX_FILTER_LEN: usize = 128;

fn filter_of(params: &PageParams) -> Result<AuditFilter, ApiError> {
    for value in [&params.actor, &params.operation, &params.outcome]
        .into_iter()
        .flatten()
    {
        if value.is_empty() || value.len() > MAX_FILTER_LEN || value.chars().any(char::is_control) {
            return Err(ApiError::invalid(tr(
                "invalid audit filter",
                "filtro de auditoria inválido",
            )));
        }
    }
    Ok(AuditFilter {
        actor: params.actor.clone(),
        operation: params.operation.clone(),
        outcome: params.outcome.clone(),
    })
}

/// A request above the cap is refused, not silently shortened.
fn page_size(requested: Option<usize>) -> Result<usize, ApiError> {
    let limit = requested.unwrap_or(DEFAULT_PAGE);
    if (1..=MAX_PAGE).contains(&limit) {
        Ok(limit)
    } else {
        Err(ApiError::invalid(tr!(
            "limit must be between 1 and {MAX_PAGE}",
            "limit deve estar entre 1 e {MAX_PAGE}"
        )))
    }
}

async fn page(
    State(state): State<AppState>,
    Authed(caller): Authed,
    ApiQuery(params): ApiQuery<PageParams>,
) -> Result<Json<AuditPage>, ApiError> {
    let limit = page_size(params.limit)?;
    let filter = filter_of(&params)?;
    let page = state
        .blocking(move |manager| {
            manager.audit_page_filtered(&caller, params.before_id, limit, &filter)
        })
        .await?;
    Ok(Json(page))
}

async fn verify(
    State(state): State<AppState>,
    Authed(caller): Authed,
) -> Result<Json<VerifyReport>, ApiError> {
    let report = state
        .blocking(move |manager| manager.audit_verify(&caller))
        .await?;
    Ok(Json(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_size_enforces_the_cap_and_floor() {
        assert_eq!(page_size(None).unwrap(), DEFAULT_PAGE);
        assert_eq!(page_size(Some(1)).unwrap(), 1);
        assert_eq!(page_size(Some(MAX_PAGE)).unwrap(), MAX_PAGE);
        assert!(page_size(Some(0)).is_err());
        assert!(page_size(Some(MAX_PAGE + 1)).is_err());
    }
}
