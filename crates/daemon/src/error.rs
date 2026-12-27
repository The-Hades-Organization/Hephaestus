//! Error at the HTTP boundary: stable enum code plus a message. The detail of an internal error stays in the
//! server log, never in the response.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use hephaestus_api::tr;
use hephaestus_api::{ErrorBody, ErrorCode};
use hephaestus_core::CoreError;

#[derive(Debug)]
pub struct ApiError {
    code: ErrorCode,
    message: String,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    pub fn unauthorized() -> Self {
        Self::new(
            ErrorCode::Unauthorized,
            tr(
                "missing or invalid credential",
                "credencial ausente ou inválida",
            ),
        )
    }

    pub fn not_found() -> Self {
        Self::new(ErrorCode::NotFound, tr("not found", "não encontrado"))
    }

    pub fn internal() -> Self {
        Self::new(ErrorCode::Internal, tr("internal error", "erro interno"))
    }

    pub const fn code(&self) -> ErrorCode {
        self.code
    }

    fn status(&self) -> StatusCode {
        match self.code {
            ErrorCode::InvalidRequest => StatusCode::BAD_REQUEST,
            ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
            ErrorCode::Forbidden => StatusCode::FORBIDDEN,
            ErrorCode::NotFound => StatusCode::NOT_FOUND,
            ErrorCode::Conflict | ErrorCode::GrantRejected | ErrorCode::StartLimitHit => {
                StatusCode::CONFLICT
            }
            ErrorCode::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Timeout => StatusCode::REQUEST_TIMEOUT,
            ErrorCode::SystemdUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::ReleaseNotFound => StatusCode::NOT_FOUND,
            ErrorCode::ChecksumMismatch | ErrorCode::SignatureInvalid => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            ErrorCode::HeaderNotAllowed | ErrorCode::HeaderValueInvalid => StatusCode::BAD_REQUEST,
            ErrorCode::UpstreamUnavailable => StatusCode::BAD_GATEWAY,
            ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            // `ErrorCode` is `non_exhaustive`: a new code without an explicit status is a server failure.
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<CoreError> for ApiError {
    fn from(error: CoreError) -> Self {
        match &error {
            CoreError::Internal(detail) => {
                tracing::error!(detail = %detail, "internal error");
                Self::internal()
            }
            CoreError::Unavailable(detail) => {
                tracing::warn!(detail = %detail, "unavailable");
                Self::new(
                    error.code(),
                    // systemd, Caddy or an app that did not open its port: the detail stays in the log.
                    tr(
                        "unavailable at the moment; the daemon's log says why",
                        "indisponível no momento; o log do daemon diz por quê",
                    ),
                )
            }
            CoreError::Invalid(_) | CoreError::Conflict(_) | CoreError::GrantRejected(_) => {
                Self::new(error.code(), error.to_string())
            }
            CoreError::Source(code, detail) => {
                if *code == ErrorCode::UpstreamUnavailable {
                    tracing::warn!(detail = %detail, "release source unavailable");
                }
                Self::new(*code, detail.clone())
            }
            CoreError::NotFound | CoreError::Forbidden | CoreError::StartLimitHit => {
                Self::new(error.code(), error.to_string())
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let body = ErrorBody {
            code: self.code,
            message: self.message,
        };
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_detail_never_reaches_the_body() {
        let error = ApiError::from(CoreError::Internal("tabela apps: /var/lib/x".into()));
        assert_eq!(error.code(), ErrorCode::Internal);
        assert!(!error.message.contains("apps"));
        assert!(!error.message.contains("/var"));
    }

    #[test]
    fn unavailable_detail_is_hidden_too() {
        let error = ApiError::from(CoreError::Unavailable("dbus: socket /run/x".into()));
        assert_eq!(error.code(), ErrorCode::SystemdUnavailable);
        assert!(!error.message.contains("/run"));
    }

    #[test]
    fn each_code_has_the_documented_status() {
        let cases = [
            (ErrorCode::InvalidRequest, StatusCode::BAD_REQUEST),
            (ErrorCode::Unauthorized, StatusCode::UNAUTHORIZED),
            (ErrorCode::Forbidden, StatusCode::FORBIDDEN),
            (ErrorCode::NotFound, StatusCode::NOT_FOUND),
            (ErrorCode::Conflict, StatusCode::CONFLICT),
            (ErrorCode::GrantRejected, StatusCode::CONFLICT),
            (ErrorCode::StartLimitHit, StatusCode::CONFLICT),
            (ErrorCode::PayloadTooLarge, StatusCode::PAYLOAD_TOO_LARGE),
            (ErrorCode::Timeout, StatusCode::REQUEST_TIMEOUT),
            (
                ErrorCode::SystemdUnavailable,
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (ErrorCode::HeaderNotAllowed, StatusCode::BAD_REQUEST),
            (ErrorCode::HeaderValueInvalid, StatusCode::BAD_REQUEST),
            (ErrorCode::ReleaseNotFound, StatusCode::NOT_FOUND),
            (
                ErrorCode::ChecksumMismatch,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                ErrorCode::SignatureInvalid,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (ErrorCode::UpstreamUnavailable, StatusCode::BAD_GATEWAY),
            (ErrorCode::Internal, StatusCode::INTERNAL_SERVER_ERROR),
        ];
        for (code, status) in cases {
            assert_eq!(ApiError::new(code, "x").status(), status, "{code:?}");
        }
    }
}
