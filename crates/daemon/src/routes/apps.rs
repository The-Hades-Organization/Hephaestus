use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use hephaestus_api::{
    AppList, AppView, ControlAction, CreateAppRequest, RemoveAppReport, RemoveAppRequest,
    ScaleRequest,
};

use crate::error::ApiError;
use crate::extract::{ApiJson, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/apps", get(list).post(create))
        .route("/v1/apps/{name}", get(show).delete(remove))
        .route("/v1/apps/{name}/scale", post(scale))
        .route("/v1/apps/{name}/{action}", post(control))
}

async fn list(
    State(state): State<AppState>,
    Authed(caller): Authed,
) -> Result<Json<AppList>, ApiError> {
    let apps = state
        .blocking(move |manager| manager.list_apps(&caller))
        .await?;
    Ok(Json(AppList { apps }))
}

async fn create(
    State(state): State<AppState>,
    Authed(caller): Authed,
    ApiJson(request): ApiJson<CreateAppRequest>,
) -> Result<(StatusCode, Json<AppView>), ApiError> {
    let app = state
        .blocking(move |manager| manager.create_app(&caller, &request))
        .await?;
    Ok((StatusCode::CREATED, Json(app)))
}

async fn show(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<AppView>, ApiError> {
    let app = state
        .blocking(move |manager| manager.get_app(&caller, &name))
        .await?;
    Ok(Json(app))
}

async fn remove(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<RemoveAppRequest>,
) -> Result<Json<RemoveAppReport>, ApiError> {
    let report = state
        .blocking(move |manager| manager.remove_app(&caller, &name, &request))
        .await?;
    Ok(Json(report))
}

async fn control(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path((name, action)): Path<(String, String)>,
) -> Result<Json<AppView>, ApiError> {
    let action = parse_action(&action).ok_or_else(ApiError::not_found)?;
    let app = state
        .blocking(move |manager| manager.control_app(&caller, &name, action))
        .await?;
    Ok(Json(app))
}

async fn scale(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<ScaleRequest>,
) -> Result<Json<AppView>, ApiError> {
    let app = state
        .blocking(move |manager| manager.scale_app(&caller, &name, &request))
        .await?;
    Ok(Json(app))
}

fn parse_action(text: &str) -> Option<ControlAction> {
    match text {
        "start" => Some(ControlAction::Start),
        "stop" => Some(ControlAction::Stop),
        "restart" => Some(ControlAction::Restart),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_three_actions_parse() {
        assert_eq!(parse_action("start"), Some(ControlAction::Start));
        assert_eq!(parse_action("stop"), Some(ControlAction::Stop));
        assert_eq!(parse_action("restart"), Some(ControlAction::Restart));
        assert_eq!(parse_action("Start"), None);
        assert_eq!(parse_action(""), None);
    }
}
