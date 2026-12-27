//! Camada externa de toda rota: identificador de requisição, span de log e timeout total.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use tracing::Instrument;

use crate::error::ApiError;

pub const REQUEST_ID_HEADER: &str = "x-request-id";

#[derive(Debug, Clone)]
pub struct RequestId(pub String);

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Sempre gerado aqui: o valor que o cliente mandar não entra na trilha de auditoria.
fn new_request_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    format!("{millis:x}-{:x}", SEQUENCE.fetch_add(1, Ordering::Relaxed))
}

/// Tempo limite por classe de rota.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub default: Duration,
    pub deploy: Duration,
}

impl Timeouts {
    /// Upload, pull e rollback de release esperam a fila, a migração e a saúde; o resto usa o padrão.
    fn for_request(&self, method: &Method, path: &str) -> Duration {
        let is_deploy = method == Method::POST
            && path.strip_prefix("/v1/apps/").is_some_and(|rest| {
                matches!(
                    rest.split_once('/').map(|(_, tail)| tail),
                    Some("releases" | "releases/pull" | "rollback")
                )
            });
        if is_deploy { self.deploy } else { self.default }
    }
}

pub async fn request_context(
    State(timeouts): State<Timeouts>,
    mut request: Request,
    next: Next,
) -> Response {
    let timeout = timeouts.for_request(request.method(), request.uri().path());
    let id = new_request_id();
    request.extensions_mut().insert(RequestId(id.clone()));
    let span = tracing::info_span!(
        "request",
        request_id = %id,
        method = %request.method(),
        path = %request.uri().path(),
    );
    let mut response = async {
        let outcome = tokio::time::timeout(timeout, next.run(request)).await;
        let response = outcome.unwrap_or_else(|_| {
            tracing::warn!("the request went over the time limit");
            ApiError::new(
                ErrorCode::Timeout,
                tr(
                    "request time limit exceeded",
                    "tempo limite da requisição excedido",
                ),
            )
            .into_response()
        });
        tracing::info!(status = response.status().as_u16(), "request done");
        response
    }
    .instrument(span)
    .await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_deploy_posts_get_the_long_timeout() {
        let timeouts = Timeouts {
            default: Duration::from_secs(15),
            deploy: Duration::from_secs(120),
        };
        let long = |method, path| timeouts.for_request(&method, path) == timeouts.deploy;
        assert!(long(Method::POST, "/v1/apps/api/releases"));
        assert!(long(Method::POST, "/v1/apps/api/releases/pull"));
        assert!(long(Method::POST, "/v1/apps/api/rollback"));
        assert!(!long(Method::GET, "/v1/apps/api/releases"));
        assert!(!long(Method::POST, "/v1/apps/api/restart"));
        assert!(!long(Method::POST, "/v1/apps"));
    }

    #[test]
    fn request_ids_are_unique_and_header_safe() {
        let first = new_request_id();
        let second = new_request_id();
        assert_ne!(first, second);
        assert!(HeaderValue::from_str(&first).is_ok());
    }
}
