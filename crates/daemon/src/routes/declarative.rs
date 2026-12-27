//! Declarative config: the body is the `hephaestus.toml`. The handler only translates; the access,
//! the order of the steps and the audit live in `Manager`.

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
#[serde(deny_unknown_fields)]
struct ApplyParams {
    /// Required when the plan takes something down (domain, instance, header).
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
