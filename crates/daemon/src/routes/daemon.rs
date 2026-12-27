//! `GET /v1/daemon?range=1h|24h|7d`: the daemon itself (uptime, version, memory, CPU, peaks). Requires
//! `system.read`.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::tr;
use hephaestus_api::{DaemonStatus, MetricsRange};
use serde::Deserialize;

use crate::error::ApiError;
use crate::extract::{ApiQuery, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/daemon", get(show))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    range: Option<String>,
}

async fn show(
    State(state): State<AppState>,
    Authed(caller): Authed,
    ApiQuery(params): ApiQuery<Params>,
) -> Result<Json<DaemonStatus>, ApiError> {
    let range = match params.range.as_deref() {
        None => MetricsRange::Hour,
        Some(text) => MetricsRange::parse(text).ok_or_else(|| {
            ApiError::invalid(tr(
                "range must be 1h, 24h or 7d",
                "range deve ser 1h, 24h ou 7d",
            ))
        })?,
    };
    let status = state
        .blocking(move |manager| manager.daemon_status(&caller, range))
        .await?;
    Ok(Json(status))
}
