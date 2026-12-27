//! The router and the extension point for new modules.
//!
//! # How a module registers its routes
//!
//! 1. Create `routes/<module>.rs` with `pub fn routes() -> Router<AppState>`. Each handler receives
//!    `Authed(caller)` and calls the `Manager`: Strig's access decision happens there, before the
//!    resource is loaded, and the mutation ends in the audit trail. The handler decides nothing.
//! 2. Declare the module in `routes/mod.rs`.
//! 3. Add **one line** `.merge(routes::<module>::routes())` in [`authenticated_routes`].
//!
//! A route that reads the query or a body also needs a line in `input::of`. Without it, a request with a parameter or a
//! field is refused.
//!
//! A route outside `authenticated_routes` has no authentication: only `health` and the webhook
//! (which checks its own signature) are there, on purpose. Even so, the `Authed` extractor answers
//! 401 if the identity is missing, so a route registered in the wrong place does not open access:
//! it fails closed.

use std::time::Duration;

use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::IntoResponse;
use axum::{Json, Router};
use hephaestus_api::tr;
use hephaestus_api::{ErrorBody, ErrorCode};

use crate::auth::{Authenticator, authenticate};
use crate::error::ApiError;
use crate::input::refuse_unknown;
use crate::middleware::{Timeouts, request_context};
use crate::routes;
use crate::state::AppState;

/// I/O limits that apply to all routes.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub request_timeout: Duration,
    /// Cap of the deploy routes (upload, pull, rollback), which wait for the queue, migration and
    /// health.
    pub deploy_request_timeout: Duration,
    pub max_body_bytes: usize,
}

/// Routes that require identity. Each new module adds a line here.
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
        .layer(from_fn(refuse_unknown))
}

enum Kind {
    Http,
    Other,
}

/// The peer route (`/peer/v1/...`): the same API, with authentication by peer token, a smaller body cap,
/// a limit of failed authentications per IP and one rate limit shared by the authenticated requests.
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
        .merge(routes::health::routes().layer(from_fn(refuse_unknown)))
        .merge(authenticated);
    // Without a configured peer token the route does not even exist (404), instead of existing and
    // denying everything.
    if let Some(peers) = peers.filter(|peers| !peers.tokens.is_empty()) {
        let limiter = std::sync::Arc::new(crate::peer::RateLimiter::new(
            peers.rate_per_minute,
            std::time::Instant::now(),
        ));
        // Inside the authentication, the bucket shared by the authenticated requests (`RateLimiter`); outside
        // it, the guard that counts the 401s per source IP and stops token brute force with 429.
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
    // The webhook authenticates by its signature and only exists over HTTP, and only with a
    // configured secret.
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
