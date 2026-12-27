use serde::{Deserialize, Serialize};

/// Stable error code. It only gains variants: never renamed, never removed, and not translated.
/// Consumers branch on the code, not on the text nor on the HTTP status alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    InvalidRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    PayloadTooLarge,
    Timeout,
    SystemdUnavailable,
    GrantRejected,
    Internal,
    /// Systemd refused to start the unit: too many restarts in a short interval.
    StartLimitHit,
    /// The requested release (or its asset) does not exist on the configured source.
    ReleaseNotFound,
    /// The sha256 of the downloaded asset does not match the one in the checksums file.
    ChecksumMismatch,
    /// The minisign signature is missing, invalid or not from the configured key.
    SignatureInvalid,
    /// The source (GitHub) did not answer, refused or sent something unexpected.
    UpstreamUnavailable,
    /// Rate limit of the peer route; `Retry-After` says when to try again.
    RateLimited,
    /// The response header is not in the allowed list.
    HeaderNotAllowed,
    /// The value of the response header is invalid (empty, too large, CR/LF or outside ASCII).
    HeaderValueInvalid,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// Stable text form, the same as on the wire. It goes into the audit trail.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::PayloadTooLarge => "payload_too_large",
            Self::Timeout => "timeout",
            Self::SystemdUnavailable => "systemd_unavailable",
            Self::GrantRejected => "grant_rejected",
            Self::Internal => "internal",
            Self::StartLimitHit => "start_limit_hit",
            Self::ReleaseNotFound => "release_not_found",
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::SignatureInvalid => "signature_invalid",
            Self::UpstreamUnavailable => "upstream_unavailable",
            Self::RateLimited => "rate_limited",
            Self::HeaderNotAllowed => "header_not_allowed",
            Self::HeaderValueInvalid => "header_value_invalid",
            Self::Unknown => "unknown",
        }
    }
}

/// Body of every error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// Text for humans. For an internal error it is generic: the detail stays in the server log.
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_str_matches_wire_form() {
        let all = [
            ErrorCode::InvalidRequest,
            ErrorCode::Unauthorized,
            ErrorCode::Forbidden,
            ErrorCode::NotFound,
            ErrorCode::Conflict,
            ErrorCode::PayloadTooLarge,
            ErrorCode::Timeout,
            ErrorCode::SystemdUnavailable,
            ErrorCode::GrantRejected,
            ErrorCode::Internal,
            ErrorCode::StartLimitHit,
            ErrorCode::ReleaseNotFound,
            ErrorCode::ChecksumMismatch,
            ErrorCode::SignatureInvalid,
            ErrorCode::UpstreamUnavailable,
            ErrorCode::RateLimited,
            ErrorCode::HeaderNotAllowed,
            ErrorCode::HeaderValueInvalid,
        ];
        for code in all {
            let wire = serde_json::to_string(&code).unwrap();
            assert_eq!(wire, format!("\"{}\"", code.as_str()));
        }
    }
}
