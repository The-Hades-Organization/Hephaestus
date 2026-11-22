use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use hephaestus_api::{BackupList, BackupView, DatabaseView, RestoreRequest, RestoreView};

use crate::error::ApiError;
use crate::extract::{ApiJson, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/apps/{name}/database", get(show).post(provision))
        .route(
            "/v1/apps/{name}/database/backups",
            get(list_backups).post(create_backup),
        )
        .route("/v1/apps/{name}/database/restore", post(restore))
}

async fn provision(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<DatabaseView>), ApiError> {
    let (view, created) = state
        .blocking(move |manager| manager.provision_database(&caller, &name))
        .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(view)))
}

async fn show(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<DatabaseView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.get_database(&caller, &name))
        .await?;
    Ok(Json(view))
}

async fn list_backups(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<BackupList>, ApiError> {
    let list = state
        .blocking(move |manager| manager.list_backups(&caller, &name))
        .await?;
    Ok(Json(list))
}

async fn create_backup(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<BackupView>), ApiError> {
    let backup = state
        .blocking(move |manager| manager.create_backup(&caller, &name))
        .await?;
    Ok((StatusCode::CREATED, Json(backup)))
}

async fn restore(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<RestoreRequest>,
) -> Result<Json<RestoreView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.restore_database(&caller, &name, &request))
        .await?;
    Ok(Json(view))
}
