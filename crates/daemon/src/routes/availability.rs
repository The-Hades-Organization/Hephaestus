//! `GET /v1/apps/{name}/availability?range=24h|7d|30d` and `GET /v1/availability/summary`:
//! continuous availability of the apps. Read-only (`app.read`).

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::tr;
use hephaestus_api::{AvailabilityRange, AvailabilityReport, AvailabilitySummary};
use serde::Deserialize;

use crate::error::ApiError;
use crate::extract::{ApiQuery, Authed};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/apps/{name}/availability", get(show))
        .route("/v1/availability/summary", get(summary))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    range: Option<String>,
}

fn parse_range(text: Option<&str>) -> Result<AvailabilityRange, ApiError> {
    match text {
        None => Ok(AvailabilityRange::Day),
        Some(text) => AvailabilityRange::parse(text).ok_or_else(|| {
            ApiError::invalid(tr(
                "range must be 24h, 7d or 30d",
                "range deve ser 24h, 7d ou 30d",
            ))
        }),
    }
}

async fn show(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiQuery(params): ApiQuery<Params>,
) -> Result<Json<AvailabilityReport>, ApiError> {
    let range = parse_range(params.range.as_deref())?;
    let report = state
        .blocking(move |manager| manager.app_availability(&caller, &name, range))
        .await?;
    Ok(Json(report))
}

/// State and percentages of all the apps visible to the caller.
async fn summary(
    State(state): State<AppState>,
    Authed(caller): Authed,
) -> Result<Json<AvailabilitySummary>, ApiError> {
    let summary = state
        .blocking(move |manager| manager.availability_summary(&caller))
        .await?;
    Ok(Json(summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_defaults_to_a_day_and_rejects_unknown() {
        assert_eq!(parse_range(None).unwrap(), AvailabilityRange::Day);
        assert_eq!(parse_range(Some("30d")).unwrap(), AvailabilityRange::Month);
        assert!(parse_range(Some("1h")).is_err());
    }
}
