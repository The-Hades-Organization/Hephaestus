//! `GET /v1/apps/{name}/metrics?range=1h|24h|7d`: historical series of CPU, memory and health.

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::tr;
use hephaestus_api::{MetricsRange, MetricsSeries, MetricsSummary};
use serde::Deserialize;

use crate::error::ApiError;
use crate::extract::{ApiQuery, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/apps/{name}/metrics", get(show))
        .route("/v1/metrics/summary", get(summary))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    range: Option<String>,
}

fn parse_range(text: Option<&str>) -> Result<MetricsRange, ApiError> {
    match text {
        None => Ok(MetricsRange::Hour),
        Some(text) => MetricsRange::parse(text).ok_or_else(|| {
            ApiError::invalid(tr(
                "range must be 1h, 24h or 7d",
                "range deve ser 1h, 24h ou 7d",
            ))
        }),
    }
}

async fn show(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiQuery(params): ApiQuery<Params>,
) -> Result<Json<MetricsSeries>, ApiError> {
    let range = parse_range(params.range.as_deref())?;
    let series = state
        .blocking(move |manager| manager.app_metrics(&caller, &name, range))
        .await?;
    Ok(Json(series))
}

/// 24 h summary of all the apps visible to the caller.
async fn summary(
    State(state): State<AppState>,
    Authed(caller): Authed,
) -> Result<Json<MetricsSummary>, ApiError> {
    let summary = state
        .blocking(move |manager| manager.metrics_summary(&caller))
        .await?;
    Ok(Json(summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_defaults_to_one_hour_and_rejects_unknown() {
        assert_eq!(parse_range(None).unwrap(), MetricsRange::Hour);
        assert_eq!(parse_range(Some("7d")).unwrap(), MetricsRange::Week);
        assert!(parse_range(Some("30d")).is_err());
    }
}
