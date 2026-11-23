//! Webhook do GitHub: `POST /v1/hooks/github/{app}`. Fica fora de `authenticated_routes` porque a
//! autenticação é a assinatura HMAC do corpo; só existe se alguma app configurou o segredo, e só no
//! listener HTTP. A resposta sai logo (202) e o deploy roda em tarefa de fundo.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Extension, Json, Router};
use hephaestus_api::ErrorCode;
use hephaestus_core::app::Version;
use hephaestus_core::deploy::github::webhook_signature_valid;
use hephaestus_core::deploy::hooks::Delivery;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::state::AppState;

/// Corpo máximo de uma entrega: o GitHub manda até 25 MiB, mas o que usamos cabe em muito menos.
pub const HOOK_BODY_MAX: usize = 1024 * 1024;
/// Pedidos por app por janela, contando também os de assinatura inválida.
const RATE_MAX: u32 = 60;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const DELIVERY_ID_MAX: usize = 100;

#[derive(Default)]
pub struct HookLimiter {
    windows: Mutex<HashMap<String, (Instant, u32)>>,
}

impl HookLimiter {
    fn allow(&self, key: &str) -> bool {
        let mut windows = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        // O mapa tem uma entrada por app configurada: limite natural, mas nome de rota é livre.
        if windows.len() > 256 {
            windows.retain(|_, (start, _)| now.duration_since(*start) < RATE_WINDOW);
        }
        let entry = windows.entry(key.to_string()).or_insert((now, 0));
        if now.duration_since(entry.0) >= RATE_WINDOW {
            *entry = (now, 0);
        }
        entry.1 += 1;
        entry.1 <= RATE_MAX
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/hooks/github/{app}", post(receive))
        .layer(DefaultBodyLimit::max(HOOK_BODY_MAX))
        .layer(Extension(Arc::new(HookLimiter::default())))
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
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !limiter.allow(&app) {
        return Err(ApiError::new(
            ErrorCode::Timeout,
            "muitas entregas; tente depois",
        ));
    }
    let manager = state.manager();
    // App sem webhook e app inexistente respondem igual: a rota não revela o que existe.
    let Some(config) = manager.webhook_config(&app) else {
        return Err(ApiError::not_found());
    };
    if !webhook_signature_valid(
        &config.secret,
        &body,
        header(&headers, "x-hub-signature-256"),
    ) {
        tracing::warn!(app = %app, "webhook com assinatura inválida");
        return Err(ApiError::unauthorized());
    }
    let event = header(&headers, "x-github-event");
    if event == "ping" {
        return Ok((StatusCode::OK, Json(json!({ "status": "pong" }))));
    }
    let delivery = header(&headers, "x-github-delivery").to_string();
    if !delivery_id_ok(&delivery) {
        return Err(ApiError::invalid("X-GitHub-Delivery ausente ou inválido"));
    }
    let payload: Payload = serde_json::from_slice(&body)
        .map_err(|_| ApiError::invalid("corpo do webhook inválido"))?;
    let repo_ok = payload
        .repository
        .as_ref()
        .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(&config.repo));
    if !repo_ok {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "repositório diferente do configurado",
        ));
    }
    let tag = match event {
        "release" => match (payload.action.as_deref(), payload.release) {
            (Some("published"), Some(release)) if !release.draft && !release.prerelease => {
                release.tag_name
            }
            _ => return Ok(ignored("release não publicada")),
        },
        "workflow_run" if config.workflow_run => {
            match (payload.action.as_deref(), payload.workflow_run) {
                (Some("completed"), Some(run)) if run.conclusion.as_deref() == Some("success") => {
                    match run.head_branch {
                        Some(branch) if Version::parse(&branch).is_ok() => branch,
                        _ => return Ok(ignored("a execução não é de uma tag")),
                    }
                }
                _ => return Ok(ignored("execução não concluída com sucesso")),
            }
        }
        _ => return Ok(ignored("evento não tratado")),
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
                tracing::info!(app = %app, version = %report.release.version, "deploy do webhook concluído")
            }
            Err(error) => tracing::warn!(app = %app, error = %error, "deploy do webhook recusado"),
        }
        if let Err(error) = manager.finish_delivery(&delivery, result.is_ok()) {
            tracing::error!(error = %error, "não consegui fechar a entrega do webhook");
        }
    });
    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "accepted" }))))
}
