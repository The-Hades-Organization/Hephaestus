//! Webhook do GitHub: `POST /v1/hooks/github/{app}`. Fica fora de `authenticated_routes` porque a
//! autenticação é a assinatura HMAC do corpo; só existe se alguma app configurou o segredo, e só no
//! listener HTTP. A resposta sai logo (202) e o deploy roda em tarefa de fundo.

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

/// Corpo máximo de uma entrega: o GitHub manda até 25 MiB, mas o que usamos cabe em muito menos.
pub const HOOK_BODY_MAX: usize = 1024 * 1024;
/// Entregas com assinatura válida por app por janela. As inválidas não contam: qualquer um pode
/// mandá-las, inclusive dos mesmos IPs do GitHub, e a cota é das entregas legítimas.
const RATE_MAX: u32 = 60;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const DELIVERY_ID_MAX: usize = 100;
/// Corpos lidos ao mesmo tempo, no total e por IP. O corpo vem antes de a assinatura poder ser
/// conferida: sem teto, corpos de 1 MiB em paralelo passariam do `MemoryMax` do daemon.
const BODIES_MAX: usize = 16;
const BODIES_PER_IP: usize = 4;
/// Prazo do corpo, bem menor que o do pedido, para que um corpo parado não segure a vaga; e quanto
/// uma entrega espera por vaga, o bastante para uma volta inteira de corpos parados. Somam menos
/// que os 10 s que o GitHub espera pela resposta.
const BODY_TIMEOUT: Duration = Duration::from_secs(4);
const SLOT_WAIT: Duration = Duration::from_secs(5);
const SIGNATURE_LEN: usize = "sha256=".len() + 64;
/// O que pode ter disparado a execução cujo `workflow_run` vira deploy.
const TRUSTED_RUN_EVENTS: [&str; 3] = ["push", "release", "workflow_dispatch"];

/// Só recebe nome de app com webhook configurado: o mapa não cresce além do que está no config.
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

/// Vagas de leitura de corpo.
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
        // Quem espera ou lê segura um clone; os outros já terminaram.
        by_ip.retain(|_, slots| Arc::strong_count(slots) > 1);
        Arc::clone(
            by_ip
                .entry(ip)
                .or_insert_with(|| Arc::new(Semaphore::new(BODIES_PER_IP))),
        )
    }

    /// Espera pela vaga do IP e depois pela do total: a fila de um IP não ocupa a dos outros.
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

/// Lê o corpo com vaga, prazo e teto.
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
    /// A execução nasceu no próprio repositório, de um evento que só quem escreve nele dispara? O
    /// GitHub assina com o segredo do repositório também as execuções de PR de fork, em que o
    /// `head_branch` é um nome escolhido por quem abriu a PR. Campo ausente conta como "não".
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
    // App sem webhook e app inexistente respondem igual: a rota não revela o que existe.
    let Some(config) = state.manager().webhook_config(&app) else {
        return Err(ApiError::not_found().into_response());
    };
    // Sem assinatura do tamanho certo o corpo nem é lido.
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
