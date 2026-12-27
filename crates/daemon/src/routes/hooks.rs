//! GitHub webhook: `POST /v1/hooks/github/{app}`. It stays outside `authenticated_routes` because the
//! authentication is the HMAC signature of the body; it only exists if some app configured the secret, and
//! only on the HTTP listener. The answer goes out right away (202) and the deploy runs in a background task.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Bytes, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use hephaestus_core::app::Version;
use hephaestus_core::deploy::github::webhook_signature_valid;
use hephaestus_core::deploy::hooks::{Delivery, WebhookConfig};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::ApiError;
use crate::peer::{request_ip, too_many};
use crate::state::AppState;

/// Largest body of a delivery: GitHub sends up to 25 MiB, but what we use fits in far less.
pub const HOOK_BODY_MAX: usize = 1024 * 1024;
/// Deliveries with a valid signature per app per window. The invalid ones do not count: anyone can
/// send them, even from GitHub's own IPs, and the quota belongs to the legitimate deliveries.
const RATE_MAX: u32 = 60;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const DELIVERY_ID_MAX: usize = 100;
/// Bodies read at the same time, in total and per IP. The body comes before the signature can be
/// checked: without a cap, parallel 1 MiB bodies would go over the daemon's `MemoryMax`.
const BODIES_MAX: usize = 16;
const BODIES_PER_IP: usize = 4;
/// Deadline of the body, much shorter than the request's, so that a stalled body does not hold its
/// slot; and how long a delivery waits for a slot, enough for a whole round of stalled bodies.
/// Together they are less than the 10 s GitHub waits for the answer.
const BODY_TIMEOUT: Duration = Duration::from_secs(4);
const SLOT_WAIT: Duration = Duration::from_secs(5);
const SIGNATURE_LEN: usize = "sha256=".len() + 64;
/// What may have triggered the run whose `workflow_run` becomes a deploy.
const TRUSTED_RUN_EVENTS: [&str; 3] = ["push", "release", "workflow_dispatch"];

/// Only receives names of apps with a configured webhook: the map does not grow beyond what is in the config.
#[derive(Default)]
pub struct HookLimiter {
    windows: Mutex<HashMap<String, (Instant, u32)>>,
}

impl HookLimiter {
    fn allow(&self, key: &str) -> bool {
        let mut windows = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let entry = windows.entry(key.to_string()).or_insert((now, 0));
        if now.duration_since(entry.0) >= RATE_WINDOW {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(1);
        entry.1 <= RATE_MAX
    }
}

/// Slots for reading bodies.
struct BodySlots {
    total: Arc<Semaphore>,
    by_ip: Mutex<HashMap<Option<IpAddr>, Arc<Semaphore>>>,
}

impl BodySlots {
    fn new() -> Self {
        Self {
            total: Arc::new(Semaphore::new(BODIES_MAX)),
            by_ip: Mutex::default(),
        }
    }

    fn of_ip(&self, ip: Option<IpAddr>) -> Arc<Semaphore> {
        let mut by_ip = self.by_ip.lock().unwrap_or_else(|e| e.into_inner());
        // Whoever waits or reads holds a clone; the others are done.
        by_ip.retain(|_, slots| Arc::strong_count(slots) > 1);
        Arc::clone(
            by_ip
                .entry(ip)
                .or_insert_with(|| Arc::new(Semaphore::new(BODIES_PER_IP))),
        )
    }

    /// Waits for the IP's slot and then for the global one: the queue of one IP does not take up
    /// that of the others.
    async fn acquire(&self, ip: Option<IpAddr>) -> Option<[OwnedSemaphorePermit; 2]> {
        let own = self.of_ip(ip);
        let total = Arc::clone(&self.total);
        tokio::time::timeout(SLOT_WAIT, async move {
            let own = own.acquire_owned().await.ok()?;
            let total = total.acquire_owned().await.ok()?;
            Some([own, total])
        })
        .await
        .ok()
        .flatten()
    }
}

/// Reads the body with a slot, a deadline and a size cap.
async fn read_body(slots: &BodySlots, request: Request) -> Result<Bytes, Response> {
    let Some(_permits) = slots.acquire(request_ip(&request)).await else {
        return Err(too_many(Duration::from_secs(1)));
    };
    match tokio::time::timeout(BODY_TIMEOUT, to_bytes(request.into_body(), HOOK_BODY_MAX)).await {
        Ok(Ok(body)) => Ok(body),
        Ok(Err(_)) => Err(ApiError::new(
            ErrorCode::PayloadTooLarge,
            tr(
                "body too large or interrupted",
                "corpo grande demais ou interrompido",
            ),
        )
        .into_response()),
        Err(_) => Err(ApiError::new(
            ErrorCode::Timeout,
            tr("the body took too long", "o corpo demorou demais"),
        )
        .into_response()),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/hooks/github/{app}", post(receive))
        .layer(Extension(Arc::new(HookLimiter::default())))
        .layer(Extension(Arc::new(BodySlots::new())))
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
}

#[derive(Deserialize)]
struct ReleaseInfo {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

#[derive(Deserialize)]
struct RunInfo {
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    head_branch: Option<String>,
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    head_repository: Option<Repository>,
}

impl RunInfo {
    /// Was the run born in the repository itself, from an event that only those who write to it can
    /// trigger? GitHub also signs with the repository's secret the runs of fork PRs, where
    /// `head_branch` is a name chosen by whoever opened the PR. A missing field counts as "no".
    fn is_trusted(&self, repo: &str) -> bool {
        self.event
            .as_deref()
            .is_some_and(|event| TRUSTED_RUN_EVENTS.contains(&event))
            && self
                .head_repository
                .as_ref()
                .is_some_and(|head| head.full_name.eq_ignore_ascii_case(repo))
    }
}

#[derive(Deserialize)]
struct Payload {
    #[serde(default)]
    action: Option<String>,
    repository: Option<Repository>,
    release: Option<ReleaseInfo>,
    workflow_run: Option<RunInfo>,
}

fn header<'a>(headers: &'a HeaderMap, key: &str) -> &'a str {
    headers
        .get(key)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

fn delivery_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= DELIVERY_ID_MAX
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn ignored(reason: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::ACCEPTED,
        Json(json!({ "status": "ignored", "reason": reason })),
    )
}

async fn receive(
    State(state): State<AppState>,
    Extension(limiter): Extension<Arc<HookLimiter>>,
    Path(app): Path<String>,
    Extension(slots): Extension<Arc<BodySlots>>,
    request: Request,
) -> Result<(StatusCode, Json<Value>), Response> {
    let headers = request.headers().clone();
    // An app without a webhook and an app that does not exist answer the same: the route does not
    // reveal what exists.
    let Some(config) = state.manager().webhook_config(&app) else {
        return Err(ApiError::not_found().into_response());
    };
    // Without a signature of the right length the body is not even read.
    if header(&headers, "x-hub-signature-256").len() != SIGNATURE_LEN {
        return Err(ApiError::unauthorized().into_response());
    }
    let body = read_body(&slots, request).await?;
    handle(state, &limiter, app, &config, &headers, body)
        .await
        .map_err(IntoResponse::into_response)
}

async fn handle(
    state: AppState,
    limiter: &HookLimiter,
    app: String,
    config: &WebhookConfig,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let manager = state.manager();
    if !webhook_signature_valid(
        &config.secret,
        &body,
        header(headers, "x-hub-signature-256"),
    ) {
        tracing::warn!(app = %app, "webhook with an invalid signature");
        return Err(ApiError::unauthorized());
    }
    if !limiter.allow(&app) {
        return Err(ApiError::new(
            ErrorCode::RateLimited,
            tr(
                "too many deliveries; try later",
                "muitas entregas; tente depois",
            ),
        ));
    }
    let event = header(headers, "x-github-event");
    if event == "ping" {
        return Ok((StatusCode::OK, Json(json!({ "status": "pong" }))));
    }
    let delivery = header(headers, "x-github-delivery").to_string();
    if !delivery_id_ok(&delivery) {
        return Err(ApiError::invalid(tr(
            "missing or invalid X-GitHub-Delivery",
            "X-GitHub-Delivery ausente ou inválido",
        )));
    }
    let payload: Payload = serde_json::from_slice(&body)
        .map_err(|_| ApiError::invalid(tr("invalid webhook body", "corpo do webhook inválido")))?;
    let repo_ok = payload
        .repository
        .as_ref()
        .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(&config.repo));
    if !repo_ok {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            tr(
                "repository different from the configured one",
                "repositório diferente do configurado",
            ),
        ));
    }
    let tag = match event {
        "release" => match (payload.action.as_deref(), payload.release) {
            (Some("published"), Some(release)) if !release.draft && !release.prerelease => {
                release.tag_name
            }
            _ => {
                return Ok(ignored(tr(
                    "release not published",
                    "release não publicada",
                )));
            }
        },
        "workflow_run" if config.workflow_run => {
            match (payload.action.as_deref(), payload.workflow_run) {
                (Some("completed"), Some(run)) if run.conclusion.as_deref() == Some("success") => {
                    if !run.is_trusted(&config.repo) {
                        return Ok(ignored(tr(
                            "the run did not come from the repository itself",
                            "a execução não veio do próprio repositório",
                        )));
                    }
                    match run.head_branch {
                        Some(branch) if Version::parse(&branch).is_ok() => branch,
                        _ => {
                            return Ok(ignored(tr(
                                "the run is not for a tag",
                                "a execução não é de uma tag",
                            )));
                        }
                    }
                }
                _ => {
                    return Ok(ignored(tr(
                        "the run did not finish successfully",
                        "execução não concluída com sucesso",
                    )));
                }
            }
        }
        _ => return Ok(ignored(tr("event not handled", "evento não tratado"))),
    };
    let manager_for_begin = Arc::clone(&manager);
    let (app_for_begin, delivery_for_begin) = (app.clone(), delivery.clone());
    let fresh = tokio::task::spawn_blocking(move || {
        manager_for_begin.begin_delivery(&app_for_begin, &delivery_for_begin)
    })
    .await
    .map_err(|_| ApiError::internal())??;
    if fresh == Delivery::Duplicate {
        return Ok((StatusCode::OK, Json(json!({ "status": "duplicate" }))));
    }
    tokio::task::spawn_blocking(move || {
        let result = manager.pull_from_hook(&app, &delivery, &tag);
        match &result {
            Ok(report) => {
                tracing::info!(app = %app, version = %report.release.version, "webhook deploy done")
            }
            Err(error) => tracing::warn!(app = %app, error = %error, "webhook deploy refused"),
        }
        if let Err(error) = manager.finish_delivery(&delivery, result.is_ok()) {
            tracing::error!(error = %error, "could not close the webhook delivery");
        }
    });
    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "accepted" }))))
}
