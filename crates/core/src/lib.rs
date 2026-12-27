//! Núcleo do Hephaestus: regras e domínio, sem framework HTTP.
//!
//! - [`app`], [`layout`]: modelo de app e layout no disco.
//! - [`store`]: estado em SQLite com migrações embutidas.
//! - [`authz`]: autorização pelo Strig (catálogo, papéis, grants, governança).
//! - [`audit`]: trilha única, o `AuditSink` do Strig sobre o SQLite.
//! - [`systemd`], [`host`]: drivers atrás de traits, para testar sem systemd nem root.
//! - [`manager`]: a fachada que o daemon chama; toda operação passa por autorização e auditoria aqui.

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

/// Relógio injetável: milissegundos desde a época Unix, em UTC.
pub type Clock = std::sync::Arc<dyn Fn() -> u64 + Send + Sync>;

/// Relógio do sistema.
pub fn system_clock() -> Clock {
    std::sync::Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    })
}

/// Instante em ISO 8601 UTC, com `Z`.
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
