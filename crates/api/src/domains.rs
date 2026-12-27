//! Hosts of the apps and the state of their TLS certificates.

use serde::{Deserialize, Serialize};

/// What a TLS handshake with the proxy says about a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CertificateState {
    /// Issued by a public authority, for this host and in date.
    Valid,
    /// Still in date, but the renewal is late: less than a fifth of its lifetime is left.
    Expiring,
    Expired,
    /// Its validity has not started. The clock of the server is probably behind.
    NotYetValid,
    /// The proxy has no certificate for the host.
    Missing,
    /// The proxy answered with a certificate for another host.
    WrongHost,
    /// In date, but from an authority that browsers do not know.
    Untrusted,
    /// Nothing answered TLS at the configured address.
    Unreachable,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

impl CertificateState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::Expiring => "expiring",
            Self::Expired => "expired",
            Self::NotYetValid => "not_yet_valid",
            Self::Missing => "missing",
            Self::WrongHost => "wrong_host",
            Self::Untrusted => "untrusted",
            Self::Unreachable => "unreachable",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertificateView {
    pub state: CertificateState,
    /// End of validity, ISO 8601 in UTC. Absent when no certificate was seen or it was unreadable.
    #[serde(default)]
    pub not_after: Option<String>,
    /// Organization and common name of the issuer.
    #[serde(default)]
    pub issuer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainView {
    pub app: String,
    pub host: String,
    /// `false` for an alias.
    pub primary: bool,
    pub certificate: CertificateView,
}

/// Answer of `GET /v1/domains` and `GET /v1/apps/{name}/domains`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainList {
    pub domains: Vec<DomainView>,
}
