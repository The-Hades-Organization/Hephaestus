//! O roteador e o ponto de extensão das próximas unidades.
//!
//! # Como uma unidade registra suas rotas
//!
//! 1. Crie `routes/<unidade>.rs` com `pub fn routes() -> Router<AppState>`. Cada handler recebe
//!    `Authed(caller)` e chama o `Manager`: a decisão de acesso do Strig acontece lá, antes de o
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
use hephaestus_api::tr;
use hephaestus_api::{ErrorBody, ErrorCode};

use crate::auth::{Authenticator, authenticate};
use crate::error::ApiError;
use crate::middleware::{Timeouts, request_context};
use crate::routes;
use crate::state::AppState;

/// Limites de I/O que valem para todas as rotas.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub request_timeout: Duration,
    /// Teto das rotas de deploy (upload, pull, rollback), que esperam fila, migração e saúde.
    pub deploy_request_timeout: Duration,
    pub max_body_bytes: usize,
}

/// Rotas que exigem identidade. Cada unidade nova acrescenta uma linha aqui.
fn authenticated_routes() -> Router<AppState> {
    Router::new()
        .merge(routes::apps::routes())
        .merge(routes::audit::routes())
        .merge(routes::availability::routes())
        .merge(routes::daemon::routes())
        .merge(routes::declarative::routes())
        .merge(routes::domains::routes())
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

/// A rota de par (`/peer/v1/...`): a mesma API, com autenticação por token de par, teto de corpo
/// menor e limite de taxa antes de qualquer autenticação.
pub struct PeerRoute {
    pub tokens: std::sync::Arc<crate::peer::PeerTable>,
    pub rate_per_minute: u32,
    pub max_body_bytes: usize,
}

pub fn build(state: AppState, authenticator: Authenticator, limits: Limits) -> Router {
    build_with_peers(state, authenticator, limits, None)
}

pub fn build_with_peers(
    state: AppState,
    authenticator: Authenticator,
    limits: Limits,
    peers: Option<PeerRoute>,
) -> Router {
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
    // Sem token de par configurado a rota nem existe (404), em vez de existir e negar tudo.
    if let Some(peers) = peers.filter(|peers| !peers.tokens.is_empty()) {
        let limiter = std::sync::Arc::new(crate::peer::RateLimiter::new(
            peers.rate_per_minute,
            std::time::Instant::now(),
        ));
        // Dentro da autenticação, o balde de quem autenticou (`RateLimiter`); por fora, o guarda que
        // conta os 401 por IP de origem e barra força bruta de token com 429.
        let guard = std::sync::Arc::new(crate::peer::AuthFailGuard::new(
            crate::peer::AUTH_FAIL_LIMIT,
        ));
        let peer_routes = authenticated_routes()
            .layer(from_fn_with_state(limiter, crate::peer::rate_limit))
            .layer(from_fn_with_state(
                Authenticator::Peer(peers.tokens),
                authenticate,
            ))
            .layer(DefaultBodyLimit::max(peers.max_body_bytes))
            .layer(from_fn_with_state(guard, crate::peer::auth_fail_guard));
        router = router.nest("/peer", peer_routes);
    }
    // O webhook se autentica pela assinatura e só existe no HTTP, e só com segredo configurado.
    if matches!(authenticator_kind, Kind::Http) && state.manager().has_webhooks() {
        router = router.merge(routes::hooks::routes());
    }
    router
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(DefaultBodyLimit::max(limits.max_body_bytes))
        .layer(from_fn_with_state(
            Timeouts {
                default: limits.request_timeout,
                deploy: limits.deploy_request_timeout,
            },
            request_context,
        ))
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
            message: tr("method not allowed", "método não permitido").to_string(),
        }),
    )
}
