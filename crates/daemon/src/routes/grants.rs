use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::{GrantChange, GrantList, WhoAmI};

use crate::error::ApiError;
use crate::extract::{ApiJson, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/grants", get(list).post(change))
        .route("/v1/whoami", get(whoami))
}

async fn list(
    State(state): State<AppState>,
    Authed(caller): Authed,
) -> Result<Json<GrantList>, ApiError> {
    let grants = state
        .blocking(move |manager| manager.list_grants(&caller))
        .await?;
    Ok(Json(grants))
}

async fn change(
    State(state): State<AppState>,
    Authed(caller): Authed,
    ApiJson(change): ApiJson<GrantChange>,
) -> Result<StatusCode, ApiError> {
    state
        .blocking(move |manager| manager.change_grants(&caller, &change))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn whoami(
    State(state): State<AppState>,
    Authed(caller): Authed,
) -> Result<Json<WhoAmI>, ApiError> {
    let me = state
        .blocking(move |manager| manager.whoami(&caller))
        .await?;
    Ok(Json(me))
}
