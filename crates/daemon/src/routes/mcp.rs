//! MCP endpoint (`/mcp`, streamable HTTP transport) and the record of the MCP server's refusals.
//!
//! MCP has no path of its own to the `Manager`: each tool becomes an in-process call to the existing `/v1`
//! routes, with the actor that the Bearer token authenticated (`mcp:<token-name>`). So authorization, 404 for
//! a hidden app and audit are exactly those of the other interfaces.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use hephaestus_api::ErrorCode;
use hephaestus_api::mcp::McpRefusal;
use hephaestus_api::tr;
use hephaestus_core::actor::Actor;
use hephaestus_mcp::{ApiReply, ApiRequest, Gateway, HttpService, http_service};
use tower::ServiceExt;

use crate::auth::Authenticated;
use crate::error::ApiError;
use crate::extract::{ApiJson, Authed};
use crate::middleware::RequestId;
use crate::state::AppState;

/// Limit of the response of an internal call, before it becomes a tool result.
const MAX_REPLY_BYTES: usize = 1024 * 1024;

pub fn routes() -> Router<AppState> {
    let service = http_service(Arc::new(InProcessGateway));
    Router::new().route("/v1/mcp/refusals", post(refuse)).route(
        "/mcp",
        any(move |State(state): State<AppState>, request: Request| {
            let service = service.clone();
            async move { entry(service, state, request).await }
        }),
    )
}

/// The routes that the tools call: apps, audit trail, availability, daemon, declarative config, grants and
/// the refusal record.
fn tool_api() -> Router<AppState> {
    Router::new()
        .merge(super::apps::routes())
        .merge(super::audit::routes())
        .merge(super::availability::routes())
        .merge(super::daemon::routes())
        .merge(super::declarative::routes())
        .merge(super::grants::routes())
        .route("/v1/mcp/refusals", post(refuse))
}

async fn entry(
    service: HttpService<InProcessGateway>,
    state: AppState,
    mut request: Request,
) -> Response {
    // Only a token of kind `mcp` speaks MCP: the actor must be `mcp:<name>` in the trail.
    let is_mcp = matches!(
        request.extensions().get::<Authenticated>(),
        Some(Authenticated(Actor::Mcp(_)))
    );
    if !is_mcp {
        return ApiError::new(
            ErrorCode::Forbidden,
            tr(
                "this endpoint requires a token of kind mcp",
                "este endpoint exige um token do tipo mcp",
            ),
        )
        .into_response();
    }
    request.extensions_mut().insert(state);
    match service.oneshot(request).await {
        Ok(response) => response.into_response(),
        Err(never) => match never {},
    }
}

async fn refuse(
    State(state): State<AppState>,
    Authed(caller): Authed,
    ApiJson(refusal): ApiJson<McpRefusal>,
) -> Result<StatusCode, ApiError> {
    // Only the MCP server records a refusal: another actor would forge entries in the trail.
    if !matches!(caller.actor, Actor::Mcp(_)) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            tr(
                "this endpoint requires a token of kind mcp",
                "este endpoint exige um token do tipo mcp",
            ),
        ));
    }
    state
        .blocking(move |manager| manager.record_refusal(&caller, &refusal.app, refusal.action))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Calls the `/v1` routes in process, with the already authenticated identity of the MCP request.
struct InProcessGateway;

impl Gateway for InProcessGateway {
    async fn call(
        &self,
        origin: Option<&axum::http::request::Parts>,
        request: ApiRequest,
    ) -> Result<ApiReply, String> {
        let parts = origin.ok_or(tr(
            "call without a request context",
            "chamada sem contexto de requisição",
        ))?;
        let state = parts.extensions.get::<AppState>().cloned().ok_or(tr(
            "daemon state unavailable",
            "estado do daemon indisponível",
        ))?;
        let authenticated = parts
            .extensions
            .get::<Authenticated>()
            .cloned()
            .ok_or(tr("call without an identity", "chamada sem identidade"))?;
        let request_id = parts.extensions.get::<RequestId>().cloned().ok_or(tr(
            "call without a request id",
            "chamada sem identificador de requisição",
        ))?;

        let body = request.wire_body().map_or_else(Body::empty, Body::from);
        let content_type = request.content_type();
        let mut inner = axum::http::Request::builder()
            .method(request.method)
            .uri(&request.path)
            .header(header::CONTENT_TYPE, content_type)
            .body(body)
            .map_err(|_| {
                tr("invalid internal request", "requisição interna inválida").to_string()
            })?;
        inner.extensions_mut().insert(authenticated);
        inner.extensions_mut().insert(request_id);

        let response = match tool_api().with_state(state).oneshot(inner).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), MAX_REPLY_BYTES)
            .await
            .map_err(|_| {
                tr(
                    "internal response over the limit",
                    "resposta interna acima do teto",
                )
                .to_string()
            })?;
        let body = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).map_err(|_| {
                tr(
                    "internal response is not JSON",
                    "resposta interna não é JSON",
                )
                .to_string()
            })?
        };
        Ok(ApiReply { status, body })
    }
}
