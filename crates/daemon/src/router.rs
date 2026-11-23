//! O roteador e o ponto de extensão das próximas unidades.
//!
//! # Como uma unidade registra suas rotas
//!
//! 1. Crie `routes/<unidade>.rs` com `pub fn routes() -> Router<AppState>`. Cada handler recebe
//!    `Authed(caller)` e chama o `Manager`: a decisão de acesso do Themis acontece lá, antes de o
//!    recurso ser carregado, e a mutação termina na trilha de auditoria. O handler não decide nada.
//! 2. Declare o módulo em `routes/mod.rs`.
//! 3. Acrescente **uma linha** `.merge(routes::<unidade>::routes())` em [`authenticated_routes`].
//!
//! Rota fora de `authenticated_routes` fica sem autenticação: só `health` está lá, de propósito.
//! Mesmo assim, o extrator `Authed` responde 401 se a identidade faltar, então uma rota registrada
//! no lugar errado não abre acesso: falha fechada.

use std::time::Duration;

use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::IntoResponse;
use axum::{Json, Router};
use hephaestus_api::{ErrorBody, ErrorCode};

use crate::auth::{Authenticator, authenticate};
use crate::error::ApiError;
use crate::middleware::request_context;
use crate::routes;
use crate::state::AppState;

/// Limites de I/O que valem para todas as rotas.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub request_timeout: Duration,
    pub max_body_bytes: usize,
}

/// Rotas que exigem identidade. Cada unidade nova acrescenta uma linha aqui.
fn authenticated_routes() -> Router<AppState> {
    Router::new()
        .merge(routes::apps::routes())
        .merge(routes::audit::routes())
        .merge(routes::availability::routes())
        .merge(routes::daemon::routes())
        .merge(routes::env::routes())
        .merge(routes::events::routes())
        .merge(routes::grants::routes())
        .merge(routes::logs::routes())
        .merge(routes::deploy::routes())
        .merge(routes::metrics::routes())
        .merge(routes::postgres::routes())
        .merge(routes::mcp::routes())
}

enum Kind {
    Http,
    Other,
}

pub fn build(state: AppState, authenticator: Authenticator, limits: Limits) -> Router {
    let authenticator_kind = if matches!(authenticator, Authenticator::Http(_)) {
        Kind::Http
    } else {
        Kind::Other
    };
    let authenticated =
        authenticated_routes().layer(from_fn_with_state(authenticator, authenticate));
    let mut router = Router::new()
        .merge(routes::health::routes())
        .merge(authenticated);
    // O webhook se autentica pela assinatura e só existe no HTTP, e só com segredo configurado.
    if matches!(authenticator_kind, Kind::Http) && state.manager().has_webhooks() {
        router = router.merge(routes::hooks::routes());
    }
    router
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(DefaultBodyLimit::max(limits.max_body_bytes))
        .layer(from_fn_with_state(limits.request_timeout, request_context))
        .with_state(state)
}

async fn not_found() -> ApiError {
    ApiError::not_found()
}

async fn method_not_allowed() -> impl IntoResponse {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(ErrorBody {
            code: ErrorCode::InvalidRequest,
            message: "método não permitido".to_string(),
        }),
    )
}
