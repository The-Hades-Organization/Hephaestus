//! CLI errors and the stable exit code of each one.
//!
//! An exit code never changes meaning (new values are only added), so that a script can branch on it. A
//! server error is mapped by the stable code in the body, not by the text.

use hephaestus_api::ErrorCode;
use hephaestus_api::tr;

/// Unreadable local file (`plan`, `apply`): fails before talking to the daemon.
pub const EXIT_FILE: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_UNREACHABLE: u8 = 3;
pub const EXIT_INVALID_REQUEST: u8 = 4;
pub const EXIT_DENIED: u8 = 5;
pub const EXIT_NOT_FOUND: u8 = 6;
pub const EXIT_CONFLICT: u8 = 7;
pub const EXIT_UNAVAILABLE: u8 = 8;
pub const EXIT_INTERNAL: u8 = 9;
pub const EXIT_PROTOCOL: u8 = 10;
pub const EXIT_TRAIL_INVALID: u8 = 11;
pub const EXIT_DEPLOY_FAILED: u8 = 12;
pub const EXIT_CONFIRMATION_REFUSED: u8 = 13;
pub const EXIT_START_LIMIT: u8 = 14;
/// The checksum or signature of the pulled release does not match.
pub const EXIT_VERIFICATION_FAILED: u8 = 15;
/// `apply` stopped at a step that failed; what was already applied stays.
pub const EXIT_APPLY_INCOMPLETE: u8 = 16;
/// `plan` found a difference between the file and the current state (not a failure). It is not 2 (invalid
/// usage) or 3 (daemon unreachable), which the CLI already used.
pub const EXIT_PLAN_DIFFERS: u8 = 17;
/// `apply` finished without a failure, but skipped a field that does not apply to an existing app.
pub const EXIT_APPLY_SKIPPED: u8 = 18;

#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    /// An argument that clap let through but that makes no sense.
    Usage(String),
    /// Could not talk to the daemon (socket missing, no permission, connection lost midway).
    Unreachable(String),
    /// The daemon answered with an error. `code` is the stable text in the body.
    Server {
        status: u16,
        code: String,
        message: String,
    },
    /// A response that does not follow the contract (malformed HTTP, a body that is not the expected type).
    Protocol(String),
    /// The audit trail did not pass the verification.
    TrailInvalid(String),
    /// The daemon finished the deploy or rollback, but the requested release did not become active.
    DeployFailed(String),
    /// Destructive action without a `--confirm` equal to the app name; refused before talking to the daemon.
    ConfirmationRefused(String),
    /// Could not read the configuration file.
    File(String),
    /// `plan` with a difference: exit code 17, no error message (the diff was already printed).
    PlanDiffers,
    /// `apply` stopped because a step failed (a field that does not apply only appears as skipped).
    ApplyIncomplete(String),
    /// `apply` did not fail, but skipped a field that does not apply: the state did not fully converge.
    ApplySkipped(String),
}

impl CliError {
    pub fn from_reply(status: u16, body: &[u8]) -> Self {
        let parsed: Option<serde_json::Value> = serde_json::from_slice(body).ok();
        let field = |name: &str| {
            parsed
                .as_ref()
                .and_then(|value| value.get(name))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        Self::Server {
            status,
            code: field("code").unwrap_or_else(|| "unknown".to_string()),
            message: field("message").unwrap_or_else(|| {
                tr!(
                    "the daemon answered {status}",
                    "o daemon respondeu {status}"
                )
            }),
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => EXIT_USAGE,
            Self::Unreachable(_) => EXIT_UNREACHABLE,
            Self::Protocol(_) => EXIT_PROTOCOL,
            Self::TrailInvalid(_) => EXIT_TRAIL_INVALID,
            Self::DeployFailed(_) => EXIT_DEPLOY_FAILED,
            Self::ConfirmationRefused(_) => EXIT_CONFIRMATION_REFUSED,
            Self::File(_) => EXIT_FILE,
            Self::PlanDiffers => EXIT_PLAN_DIFFERS,
            Self::ApplyIncomplete(_) => EXIT_APPLY_INCOMPLETE,
            Self::ApplySkipped(_) => EXIT_APPLY_SKIPPED,
            Self::Server { status, code, .. } => server_exit_code(*status, code),
        }
    }

    /// Stable code for the `--json` output.
    pub fn code(&self) -> &str {
        match self {
            Self::Usage(_) => "usage",
            Self::Unreachable(_) => "unreachable",
            Self::Protocol(_) => "protocol",
            Self::TrailInvalid(_) => "trail_invalid",
            Self::DeployFailed(_) => "deploy_failed",
            Self::ConfirmationRefused(_) => "confirmation_refused",
            Self::File(_) => "file_unreadable",
            Self::PlanDiffers => "plan_differs",
            Self::ApplyIncomplete(_) => "apply_incomplete",
            Self::ApplySkipped(_) => "apply_skipped",
            Self::Server { code, .. } => code,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Usage(message)
            | Self::Unreachable(message)
            | Self::Protocol(message)
            | Self::TrailInvalid(message)
            | Self::DeployFailed(message)
            | Self::ConfirmationRefused(message)
            | Self::File(message)
            | Self::ApplyIncomplete(message)
            | Self::ApplySkipped(message)
            | Self::Server { message, .. } => message,
            Self::PlanDiffers => tr(
                "the file differs from the current state",
                "o arquivo difere do estado atual",
            ),
        }
    }
}

/// By the code in the body; if that comes from a version newer than the CLI, by the HTTP status.
fn server_exit_code(status: u16, code: &str) -> u8 {
    let known: Option<ErrorCode> = serde_json::from_value(serde_json::Value::from(code)).ok();
    match known {
        Some(
            ErrorCode::InvalidRequest
            | ErrorCode::PayloadTooLarge
            | ErrorCode::HeaderNotAllowed
            | ErrorCode::HeaderValueInvalid,
        ) => EXIT_INVALID_REQUEST,
        Some(ErrorCode::Unauthorized | ErrorCode::Forbidden) => EXIT_DENIED,
        Some(ErrorCode::NotFound | ErrorCode::ReleaseNotFound) => EXIT_NOT_FOUND,
        Some(ErrorCode::ChecksumMismatch | ErrorCode::SignatureInvalid) => EXIT_VERIFICATION_FAILED,
        Some(ErrorCode::Conflict | ErrorCode::GrantRejected) => EXIT_CONFLICT,
        Some(
            ErrorCode::Timeout
            | ErrorCode::SystemdUnavailable
            | ErrorCode::UpstreamUnavailable
            | ErrorCode::RateLimited,
        ) => EXIT_UNAVAILABLE,
        Some(ErrorCode::StartLimitHit) => EXIT_START_LIMIT,
        Some(ErrorCode::Internal) => EXIT_INTERNAL,
        // `ErrorCode` is `non_exhaustive`: a code that this CLI knows but does not map falls back to the
        // status.
        Some(_) | None => match status {
            400 | 413 => EXIT_INVALID_REQUEST,
            401 | 403 => EXIT_DENIED,
            404 => EXIT_NOT_FOUND,
            409 => EXIT_CONFLICT,
            408 | 429 | 503 => EXIT_UNAVAILABLE,
            _ => EXIT_INTERNAL,
        },
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl From<hephaestus_peer::PeerError> for CliError {
    /// The peer's stable code becomes the one in the server's body; anything else is a peer that is
    /// unreachable or outside the contract.
    fn from(error: hephaestus_peer::PeerError) -> Self {
        use hephaestus_peer::PeerError;
        match error {
            PeerError::Api {
                status,
                code,
                message,
            } => Self::Server {
                status,
                code: code.map_or_else(|| "unknown".to_string(), |code| code.as_str().to_string()),
                message,
            },
            PeerError::Config(message) => Self::Usage(message),
            PeerError::Unreachable(_) | PeerError::Timeout => Self::Unreachable(error.short()),
            PeerError::Protocol(message) => Self::Protocol(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(status: u16, code: &str) -> CliError {
        CliError::Server {
            status,
            code: code.to_string(),
            message: "x".to_string(),
        }
    }

    #[test]
    fn each_server_code_has_its_own_exit_code() {
        let cases = [
            ("invalid_request", EXIT_INVALID_REQUEST),
            ("payload_too_large", EXIT_INVALID_REQUEST),
            ("unauthorized", EXIT_DENIED),
            ("forbidden", EXIT_DENIED),
            ("not_found", EXIT_NOT_FOUND),
            ("conflict", EXIT_CONFLICT),
            ("grant_rejected", EXIT_CONFLICT),
            ("timeout", EXIT_UNAVAILABLE),
            ("systemd_unavailable", EXIT_UNAVAILABLE),
            ("internal", EXIT_INTERNAL),
            ("start_limit_hit", EXIT_START_LIMIT),
            ("release_not_found", EXIT_NOT_FOUND),
            ("checksum_mismatch", EXIT_VERIFICATION_FAILED),
            ("signature_invalid", EXIT_VERIFICATION_FAILED),
            ("upstream_unavailable", EXIT_UNAVAILABLE),
            ("rate_limited", EXIT_UNAVAILABLE),
            ("header_not_allowed", EXIT_INVALID_REQUEST),
            ("header_value_invalid", EXIT_INVALID_REQUEST),
        ];
        for (code, expected) in cases {
            assert_eq!(server(500, code).exit_code(), expected, "{code}");
        }
    }

    #[test]
    fn exit_codes_are_distinct_and_never_zero_or_one() {
        let all = [
            EXIT_USAGE,
            EXIT_UNREACHABLE,
            EXIT_INVALID_REQUEST,
            EXIT_DENIED,
            EXIT_NOT_FOUND,
            EXIT_CONFLICT,
            EXIT_UNAVAILABLE,
            EXIT_INTERNAL,
            EXIT_PROTOCOL,
            EXIT_TRAIL_INVALID,
            EXIT_DEPLOY_FAILED,
            EXIT_CONFIRMATION_REFUSED,
            EXIT_START_LIMIT,
            EXIT_VERIFICATION_FAILED,
            EXIT_APPLY_INCOMPLETE,
            EXIT_PLAN_DIFFERS,
            EXIT_APPLY_SKIPPED,
        ];
        let mut sorted = all.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len());
        assert!(all.iter().all(|code| *code >= 2));
    }

    #[test]
    fn refused_confirmation_has_its_own_code_and_exit() {
        let error = CliError::ConfirmationRefused("x".to_string());
        assert_eq!(error.exit_code(), EXIT_CONFIRMATION_REFUSED);
        assert_eq!(error.code(), "confirmation_refused");
    }

    #[test]
    fn unknown_code_from_a_newer_daemon_falls_back_to_the_status() {
        assert_eq!(server(404, "novo_codigo").exit_code(), EXIT_NOT_FOUND);
        assert_eq!(server(409, "novo_codigo").exit_code(), EXIT_CONFLICT);
        assert_eq!(server(429, "novo_codigo").exit_code(), EXIT_UNAVAILABLE);
        assert_eq!(server(502, "novo_codigo").exit_code(), EXIT_INTERNAL);
    }

    #[test]
    fn reply_body_gives_code_and_the_servers_message() {
        let body = r#"{"code":"not_found","message":"não encontrado"}"#.as_bytes();
        let error = CliError::from_reply(404, body);
        assert_eq!(error.code(), "not_found");
        assert_eq!(error.message(), "não encontrado");
        assert_eq!(error.exit_code(), EXIT_NOT_FOUND);
    }

    #[test]
    fn reply_without_a_json_body_still_reports_the_status() {
        let error = CliError::from_reply(502, b"<html>");
        assert_eq!(error.code(), "unknown");
        assert!(error.message().contains("502"));
    }
}
