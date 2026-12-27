//! What each route reads from a request. The extractors refuse an unknown name on the routes that read a query or a
//! JSON body, and [`refuse_unknown`] refuses it on all the others, so that a typo never goes unnoticed.

use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, MatchedPath, Query, Request};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hephaestus_api::{ErrorCode, tr};
use serde_json::{Map, Value};

use crate::error::ApiError;
use crate::extract::printable;

/// The part of a request that the handler reads by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Input {
    /// With `ApiQuery`, on a type with `deny_unknown_fields`.
    query: bool,
    /// With `ApiJson`, on a type with `deny_unknown_fields`, or a body that is not JSON.
    body: bool,
}

const NOTHING: Input = Input {
    query: false,
    body: false,
};
const QUERY: Input = Input {
    query: true,
    body: false,
};
const BODY: Input = Input {
    query: false,
    body: true,
};
const BOTH: Input = Input {
    query: true,
    body: true,
};

/// A route that is not here reads nothing, so a new one that needs a query or a body does not work until it has a line.
fn of(method: &Method, path: &str) -> Input {
    match (method.as_str(), path) {
        // The MCP transport has its own protocol.
        (_, "/mcp") => BOTH,
        (
            "GET" | "HEAD",
            "/v1/audit"
            | "/v1/daemon"
            | "/v1/events"
            | "/v1/apps/{name}/availability"
            | "/v1/apps/{name}/env/diff"
            | "/v1/apps/{name}/events"
            | "/v1/apps/{name}/logs"
            | "/v1/apps/{name}/metrics",
        ) => QUERY,
        ("POST", "/v1/declarative/apply") => BOTH,
        (
            "POST",
            "/v1/apps"
            | "/v1/apps/{name}/aliases"
            | "/v1/apps/{name}/database/restore"
            | "/v1/apps/{name}/env/rollback"
            | "/v1/apps/{name}/releases"
            | "/v1/apps/{name}/releases/pull"
            | "/v1/apps/{name}/rollback"
            | "/v1/apps/{name}/scale"
            | "/v1/declarative/plan"
            | "/v1/grants"
            | "/v1/mcp/refusals",
        )
        | (
            "PUT",
            "/v1/apps/{name}/deploy-options"
            | "/v1/apps/{name}/deploy-strategy"
            | "/v1/apps/{name}/domain"
            | "/v1/apps/{name}/env"
            | "/v1/apps/{name}/headers"
            | "/v1/apps/{name}/limits",
        )
        | ("DELETE", "/v1/apps/{name}") => BODY,
        _ => NOTHING,
    }
}

/// Refuses query parameters and JSON fields on a route that does not read them. An empty object is accepted: the CLI
/// and the panel send one to a peer in a POST without options.
pub async fn refuse_unknown(request: Request, next: Next) -> Response {
    // Without a route there is only the 404 to give.
    let Some(path) = request.extensions().get::<MatchedPath>() else {
        return next.run(request).await;
    };
    let path = path.as_str();
    let input = of(request.method(), path.strip_prefix("/peer").unwrap_or(path));
    if !input.query
        && let Err(error) = check_query(&request)
    {
        return error.into_response();
    }
    if input.body {
        return next.run(request).await;
    }
    match check_body(request).await {
        Ok(request) => next.run(request).await,
        Err(error) => error.into_response(),
    }
}

fn check_query(request: &Request) -> Result<(), ApiError> {
    let parameters = Query::<Vec<(String, String)>>::try_from_uri(request.uri())
        .map(|Query(parameters)| parameters)
        .map_err(|_| {
            ApiError::invalid(tr(
                "invalid query parameters",
                "parâmetros de consulta inválidos",
            ))
        })?;
    match parameters.first() {
        None => Ok(()),
        Some((name, _)) => Err(ApiError::invalid(tr!(
            "unknown query parameter `{}`; this route takes none",
            "parâmetro de consulta desconhecido `{}`; esta rota não aceita nenhum",
            printable(name)
        ))),
    }
}

/// Only an object has fields: another body was never read here, and still is not.
async fn check_body(request: Request) -> Result<Request, ApiError> {
    let (parts, body) = request.into_parts();
    let mut probe = Request::new(body);
    // The size cap of the route is an extension of the request.
    *probe.extensions_mut() = parts.extensions.clone();
    let bytes = Bytes::from_request(probe, &()).await.map_err(|_| {
        ApiError::new(
            ErrorCode::PayloadTooLarge,
            tr("body too large", "corpo grande demais"),
        )
    })?;
    if let Ok(fields) = serde_json::from_slice::<Map<String, Value>>(&bytes)
        && let Some(name) = fields.keys().next()
    {
        return Err(ApiError::invalid(tr!(
            "unknown field `{}` in the body; this route takes none",
            "campo desconhecido `{}` no corpo; esta rota não aceita nenhum",
            printable(name)
        )));
    }
    Ok(Request::from_parts(parts, Body::from(bytes)))
}
