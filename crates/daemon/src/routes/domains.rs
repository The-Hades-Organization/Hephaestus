//! `GET /v1/domains` and `GET /v1/apps/{name}/domains`: hosts and their certificates. Read-only
//! (`app.read`).

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::DomainList;

use crate::error::ApiError;
use crate::extract::Authed;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/domains", get(all))
        .route("/v1/apps/{name}/domains", get(of_app))
}

async fn all(
    State(state): State<AppState>,
    Authed(caller): Authed,
) -> Result<Json<DomainList>, ApiError> {
    let list = state
        .blocking(move |manager| manager.list_domains(&caller))
        .await?;
    Ok(Json(list))
}

async fn of_app(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<DomainList>, ApiError> {
    let list = state
        .blocking(move |manager| manager.app_domains(&caller, &name))
        .await?;
    Ok(Json(list))
}
