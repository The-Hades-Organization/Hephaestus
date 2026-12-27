//! Extractors that speak the API's error contract instead of axum's default text.

use axum::extract::rejection::{JsonRejection, QueryRejection, StringRejection};
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use hephaestus_core::actor::Caller;
use serde::de::DeserializeOwned;

use crate::auth::Authenticated;
use crate::error::ApiError;
use crate::middleware::RequestId;

/// The already authenticated caller, with the request identifier. Without an identity, 401: a route
/// that someone forgets to put behind the authentication fails closed.
pub struct Authed(pub Caller);

impl<S: Send + Sync> FromRequestParts<S> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let actor = parts
            .extensions
            .get::<Authenticated>()
            .map(|authenticated| authenticated.0.clone())
            .ok_or_else(ApiError::unauthorized)?;
        let request_id = parts
            .extensions
            .get::<RequestId>()
            .map(|id| id.0.clone())
            .ok_or_else(ApiError::internal)?;
        Ok(Self(Caller { actor, request_id }))
    }
}

/// JSON body with a size cap (the router's `DefaultBodyLimit`) and errors in the API's format.
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match axum::Json::<T>::from_request(request, state).await {
            Ok(axum::Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(json_error(&rejection)),
        }
    }
}

fn json_error(rejection: &JsonRejection) -> ApiError {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::new(
            ErrorCode::PayloadTooLarge,
            tr("body too large", "corpo grande demais"),
        )
    } else {
        ApiError::invalid(tr("invalid JSON body", "corpo JSON inválido"))
    }
}

/// UTF-8 text body with a size cap (the router's `DefaultBodyLimit`) and errors in the API's format.
pub struct ApiText(pub String);

impl<S: Send + Sync> FromRequest<S> for ApiText {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match String::from_request(request, state).await {
            Ok(text) => Ok(Self(text)),
            Err(rejection) => Err(text_error(&rejection)),
        }
    }
}

fn text_error(rejection: &StringRejection) -> ApiError {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::new(
            ErrorCode::PayloadTooLarge,
            tr("body too large", "corpo grande demais"),
        )
    } else {
        ApiError::invalid(tr(
            "invalid UTF-8 text body",
            "corpo de texto UTF-8 inválido",
        ))
    }
}

/// Query parameters with errors in the API's format.
pub struct ApiQuery<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(Self(value)),
            Err(rejection) => Err(query_error(&rejection)),
        }
    }
}

fn query_error(_rejection: &QueryRejection) -> ApiError {
    ApiError::invalid(tr(
        "invalid query parameters",
        "parâmetros de consulta inválidos",
    ))
}
