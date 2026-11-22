use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::{EnvChange, EnvView};

use crate::error::ApiError;
use crate::extract::{ApiJson, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/apps/{name}/env", get(show).put(change))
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
