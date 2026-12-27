use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use hephaestus_api::{
    EnvChange, EnvDiffView, EnvHistoryView, EnvRollbackRequest, EnvRollbackView, EnvView,
};
use serde::Deserialize;

use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/apps/{name}/env", get(show).put(change))
        .route("/v1/apps/{name}/env/history", get(history))
        .route("/v1/apps/{name}/env/diff", get(diff))
        .route("/v1/apps/{name}/env/rollback", post(rollback))
}

async fn show(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<EnvView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.get_env(&caller, &name))
        .await?;
    Ok(Json(view))
}

async fn change(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(change): ApiJson<EnvChange>,
) -> Result<Json<EnvView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.change_env(&caller, &name, &change))
        .await?;
    Ok(Json(view))
}

async fn history(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<EnvHistoryView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.env_history(&caller, &name))
        .await?;
    Ok(Json(view))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiffQuery {
    from: u32,
    to: Option<u32>,
}

async fn diff(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiQuery(query): ApiQuery<DiffQuery>,
) -> Result<Json<EnvDiffView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.env_diff(&caller, &name, query.from, query.to))
        .await?;
    Ok(Json(view))
}

async fn rollback(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<EnvRollbackRequest>,
) -> Result<Json<EnvRollbackView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.env_rollback(&caller, &name, &request))
        .await?;
    Ok(Json(view))
}
