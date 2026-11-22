use axum::routing::get;
use axum::{Json, Router};
use hephaestus_api::Health;

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/health", get(health))
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}
