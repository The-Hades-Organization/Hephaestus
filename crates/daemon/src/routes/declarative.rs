//! Config declarativa: o corpo é o `hephaestus.toml`. O handler só traduz; o acesso, a ordem
//! dos passos e a auditoria moram no `Manager`.

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use hephaestus_api::{ApplyReport, ExportView, PlanReport};
use serde::Deserialize;

use crate::error::ApiError;
use crate::extract::{ApiQuery, ApiText, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/declarative/plan", post(plan))
        .route("/v1/declarative/apply", post(apply))
        .route("/v1/apps/{name}/export", get(export))
}

#[derive(Debug, Default, Deserialize)]
struct ApplyParams {
    /// Obrigatório quando o plano tira algo do ar (domínio, instância, cabeçalho).
    #[serde(default)]
    confirm: bool,
}

async fn plan(
    State(state): State<AppState>,
    Authed(caller): Authed,
    ApiText(text): ApiText,
) -> Result<Json<PlanReport>, ApiError> {
    let report = state
        .blocking(move |manager| manager.plan_config(&caller, &text))
        .await?;
    Ok(Json(report))
}

async fn apply(
    State(state): State<AppState>,
    Authed(caller): Authed,
    ApiQuery(params): ApiQuery<ApplyParams>,
    ApiText(text): ApiText,
) -> Result<Json<ApplyReport>, ApiError> {
    let report = state
        .blocking(move |manager| manager.apply_config(&caller, &text, params.confirm))
        .await?;
    Ok(Json(report))
}

async fn export(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<ExportView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.export_config(&caller, &name))
        .await?;
    Ok(Json(view))
}
