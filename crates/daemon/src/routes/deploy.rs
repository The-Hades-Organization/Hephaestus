//! Deploy routes: releases, rollback and domain. The handler only translates; the access decision,
//! the installation and the audit live in the `Manager`. The upload body is never whole in memory:
//! the chunks go through a short channel to a task that writes to disk.

use std::path::PathBuf;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, State};
use axum::http::header::CONTENT_LENGTH;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use hephaestus_api::tr;
use hephaestus_api::{
    AppView, DeployOptionsRequest, DeployOptionsView, DeployReport, DeployStrategyRequest,
    DeployStrategyView, DomainRequest, ErrorCode, HEADER_ARCH, HEADER_SHA256, HEADER_VERSION,
    HeaderList, HeaderRequest, LimitsRequest, PullReleaseRequest, ReleaseList, RemoteReleaseList,
    RollbackRequest,
};
use hephaestus_core::CoreError;
use hephaestus_core::deploy::ops::{ReleaseHeaders, UploadTicket};
use hephaestus_core::deploy::upload::{Received, UploadError, UploadSession};
use http_body_util::BodyExt;
use tokio::sync::mpsc;

use crate::error::ApiError;
use crate::extract::{ApiJson, Authed};
use crate::state::AppState;

/// Chunks queued between the reading of the connection and the writing to disk.
const CHANNEL_DEPTH: usize = 8;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/apps/{name}/releases", get(list).post(upload))
        .route("/v1/apps/{name}/releases/pull", post(pull))
        .route("/v1/apps/{name}/releases/remote", get(remote))
        .route("/v1/apps/{name}/rollback", post(rollback))
        .route(
            "/v1/apps/{name}/domain",
            axum::routing::put(set_domain).delete(clear_domain),
        )
        .route(
            "/v1/apps/{name}/deploy-strategy",
            get(get_strategy).put(set_strategy),
        )
        .route(
            "/v1/apps/{name}/deploy-options",
            get(get_options).put(set_options),
        )
        .route("/v1/apps/{name}/limits", axum::routing::put(set_limits))
        .route("/v1/apps/{name}/headers", get(list_headers).put(set_header))
        .route(
            "/v1/apps/{name}/headers/{host}/{header}",
            axum::routing::delete(unset_header),
        )
        .route("/v1/apps/{name}/aliases", axum::routing::post(add_alias))
        .route(
            "/v1/apps/{name}/aliases/{host}",
            axum::routing::delete(remove_alias),
        )
}

async fn list(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<ReleaseList>, ApiError> {
    let releases = state
        .blocking(move |manager| manager.list_releases(&caller, &name))
        .await?;
    Ok(Json(releases))
}

async fn pull(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<PullReleaseRequest>,
) -> Result<(StatusCode, Json<DeployReport>), ApiError> {
    let report = state
        .blocking(move |manager| manager.pull_release(&caller, &name, &request))
        .await?;
    Ok((StatusCode::CREATED, Json(report)))
}

async fn remote(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<RemoteReleaseList>, ApiError> {
    let list = state
        .blocking(move |manager| manager.list_remote_releases(&caller, &name))
        .await?;
    Ok(Json(list))
}

async fn rollback(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<RollbackRequest>,
) -> Result<Json<DeployReport>, ApiError> {
    let report = state
        .blocking(move |manager| manager.rollback_release(&caller, &name, &request))
        .await?;
    Ok(Json(report))
}

async fn list_headers(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<HeaderList>, ApiError> {
    let list = state
        .blocking(move |manager| manager.list_headers(&caller, &name))
        .await?;
    Ok(Json(list))
}

async fn set_header(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<HeaderRequest>,
) -> Result<Json<HeaderList>, ApiError> {
    let list = state
        .blocking(move |manager| manager.set_header(&caller, &name, &request))
        .await?;
    Ok(Json(list))
}

async fn unset_header(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path((name, host, header)): Path<(String, String, String)>,
) -> Result<Json<HeaderList>, ApiError> {
    let list = state
        .blocking(move |manager| manager.unset_header(&caller, &name, &host, &header))
        .await?;
    Ok(Json(list))
}

async fn add_alias(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<DomainRequest>,
) -> Result<Json<AppView>, ApiError> {
    let app = state
        .blocking(move |manager| manager.add_alias(&caller, &name, &request))
        .await?;
    Ok(Json(app))
}

async fn remove_alias(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path((name, host)): Path<(String, String)>,
) -> Result<Json<AppView>, ApiError> {
    let app = state
        .blocking(move |manager| manager.remove_alias(&caller, &name, &host))
        .await?;
    Ok(Json(app))
}

async fn set_domain(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<DomainRequest>,
) -> Result<Json<AppView>, ApiError> {
    let app = state
        .blocking(move |manager| manager.set_domain(&caller, &name, &request))
        .await?;
    Ok(Json(app))
}

async fn clear_domain(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<AppView>, ApiError> {
    let app = state
        .blocking(move |manager| manager.clear_domain(&caller, &name))
        .await?;
    Ok(Json(app))
}

async fn upload(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    request: Request,
) -> Result<(StatusCode, Json<DeployReport>), ApiError> {
    let (parts, body) = request.into_parts();
    let declared = declared_length(&parts.headers);
    let [version, sha256, arch] =
        [HEADER_VERSION, HEADER_SHA256, HEADER_ARCH].map(|key| header_text(&parts.headers, key));
    let ticket = state
        .blocking(move |manager| {
            let headers = ReleaseHeaders {
                version: &version,
                sha256: &sha256,
                arch: &arch,
            };
            manager.begin_release(&caller, &name, &headers)
        })
        .await?;
    if declared.is_some_and(|length| length > ticket.max_bytes()) {
        return Err(abort(&state, ticket, ErrorCode::PayloadTooLarge).await);
    }
    let received = receive(ticket.temp_path().to_path_buf(), ticket.max_bytes(), body).await;
    match received {
        BodyOutcome::Complete(received) => {
            let report = state
                .blocking(move |manager| manager.finish_release(ticket, &received))
                .await?;
            Ok((StatusCode::CREATED, Json(report)))
        }
        BodyOutcome::TooLarge => Err(abort(&state, ticket, ErrorCode::PayloadTooLarge).await),
        BodyOutcome::Incomplete => Err(abort(&state, ticket, ErrorCode::InvalidRequest).await),
        BodyOutcome::Failed(error) => {
            let code = error.code();
            abort(&state, ticket, code).await;
            Err(ApiError::from(error))
        }
    }
}

/// Records the refusal of the upload and returns the error that the client sees.
async fn abort(state: &AppState, ticket: UploadTicket, code: ErrorCode) -> ApiError {
    if let Err(error) = state
        .blocking(move |manager| manager.abort_release(ticket, code))
        .await
    {
        return error;
    }
    match code {
        ErrorCode::PayloadTooLarge => ApiError::new(
            ErrorCode::PayloadTooLarge,
            tr("release larger than the limit", "release maior que o teto"),
        ),
        ErrorCode::InvalidRequest => ApiError::invalid(tr("incomplete body", "corpo incompleto")),
        other => ApiError::new(other, tr("upload refused", "upload recusado")),
    }
}

fn declared_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse::<u64>()
        .ok()
}

/// Value of the header, or empty when it is missing or is not text: the validation refuses the
/// empty one.
fn header_text(headers: &HeaderMap, key: &str) -> String {
    headers
        .get(key)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

enum Chunk {
    Data(Bytes),
    End,
}

enum BodyOutcome {
    Complete(Received),
    TooLarge,
    Incomplete,
    Failed(CoreError),
}

/// Reads the body in chunks and hands them to a task that writes to disk, with the cap applied
/// there.
async fn receive(path: PathBuf, max_bytes: u64, mut body: Body) -> BodyOutcome {
    let (sender, mut queue) = mpsc::channel::<Chunk>(CHANNEL_DEPTH);
    let writer = tokio::task::spawn_blocking(move || -> Result<Received, UploadError> {
        let mut session = UploadSession::create(&path, max_bytes)?;
        loop {
            match queue.blocking_recv() {
                Some(Chunk::Data(bytes)) => session.write(&bytes)?,
                Some(Chunk::End) => return session.finish(),
                None => return Err(UploadError::Incomplete),
            }
        }
    });
    let mut complete = true;
    while let Some(frame) = body.frame().await {
        let Ok(data) = frame.map(|frame| frame.into_data()) else {
            complete = false;
            break;
        };
        let Ok(data) = data else { continue };
        // Send failure: the writing task has already stopped (cap or error); its result says why.
        if sender.send(Chunk::Data(data)).await.is_err() {
            complete = false;
            break;
        }
    }
    // Without `End` the task returns `Incomplete`; a send failure here also means the task has
    // already stopped.
    if complete && sender.send(Chunk::End).await.is_err() {
        tracing::warn!("the upload stopped being written before the end of the body");
    }
    drop(sender);
    match writer.await {
        Ok(Ok(received)) => BodyOutcome::Complete(received),
        Ok(Err(UploadError::Incomplete)) => BodyOutcome::Incomplete,
        Ok(Err(UploadError::TooLarge)) => BodyOutcome::TooLarge,
        Ok(Err(UploadError::Core(error))) => BodyOutcome::Failed(error),
        Err(error) => {
            tracing::error!(error = %error, "the task that writes the upload ended without a result");
            BodyOutcome::Failed(CoreError::Internal(
                tr("writing the upload", "gravação do upload").to_string(),
            ))
        }
    }
}

async fn get_strategy(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<DeployStrategyView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.deploy_strategy(&caller, &name))
        .await?;
    Ok(Json(view))
}

async fn set_strategy(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<DeployStrategyRequest>,
) -> Result<Json<DeployStrategyView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.set_deploy_strategy(&caller, &name, &request))
        .await?;
    Ok(Json(view))
}

async fn get_options(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
) -> Result<Json<DeployOptionsView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.deploy_options(&caller, &name))
        .await?;
    Ok(Json(view))
}

async fn set_options(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<DeployOptionsRequest>,
) -> Result<Json<DeployOptionsView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.set_deploy_options(&caller, &name, &request))
        .await?;
    Ok(Json(view))
}

async fn set_limits(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiJson(request): ApiJson<LimitsRequest>,
) -> Result<Json<AppView>, ApiError> {
    let view = state
        .blocking(move |manager| manager.set_limits(&caller, &name, &request))
        .await?;
    Ok(Json(view))
}
