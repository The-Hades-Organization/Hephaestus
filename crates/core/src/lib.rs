//! Hephaestus core: rules and domain, without an HTTP framework.
//!
//! - [`app`], [`layout`]: app model and layout on disk.
//! - [`store`]: state in SQLite with embedded migrations.
//! - [`authz`]: authorization through Strig (catalog, roles, grants, governance).
//! - [`audit`]: single trail, Strig's `AuditSink` over SQLite.
//! - [`systemd`], [`host`]: drivers behind traits, to test without systemd or root.
//! - [`manager`]: the facade that the daemon calls; every operation goes through authorization and audit
//!   here.

pub mod actor;
pub mod app;
pub mod audit;
pub mod authz;
pub mod availability;
pub mod caddy;
pub mod certificates;
pub mod daemon_metrics;
pub mod declarative;
pub mod deploy;
pub mod env;
pub mod env_history;
pub mod error;
pub mod events;
pub mod headers;
pub mod host;
pub mod instances;
pub mod layout;
pub mod logs;
pub mod manager;
pub mod metrics;
pub mod net;
pub mod panel;
pub mod postgres;
pub mod store;
pub mod systemd;

pub use error::CoreError;

/// Injectable clock: milliseconds since the Unix epoch, in UTC.
pub type Clock = std::sync::Arc<dyn Fn() -> u64 + Send + Sync>;

/// System clock.
pub fn system_clock() -> Clock {
    std::sync::Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    })
}

/// Instant in ISO 8601 UTC, with `Z`.
pub fn iso_utc(ms: i64) -> String {
    use time::format_description::well_known::Rfc3339;
    let nanos = i128::from(ms) * 1_000_000;
    time::OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_utc_formats_with_z() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }
}
