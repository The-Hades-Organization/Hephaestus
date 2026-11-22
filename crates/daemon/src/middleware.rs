//! Camada externa de toda rota: identificador de requisição, span de log e timeout total.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hephaestus_api::ErrorCode;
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

pub async fn request_context(
    State(timeout): State<Duration>,
    mut request: Request,
    next: Next,
) -> Response {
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
            tracing::warn!("requisição estourou o tempo limite");
            ApiError::new(ErrorCode::Timeout, "tempo limite da requisição excedido").into_response()
        });
        tracing::info!(status = response.status().as_u16(), "requisição concluída");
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
    fn request_ids_are_unique_and_header_safe() {
        let first = new_request_id();
        let second = new_request_id();
        assert_ne!(first, second);
        assert!(HeaderValue::from_str(&first).is_ok());
    }
}
