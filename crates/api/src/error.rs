use serde::{Deserialize, Serialize};

/// Código estável de erro. Só ganha variantes: nunca renomeia nem remove, e não se traduz.
/// Quem consome ramifica pelo código, não pelo texto nem só pelo status HTTP.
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
    /// O systemd recusou iniciar a unit: reinícios demais num intervalo curto.
    StartLimitHit,
}

impl ErrorCode {
    /// Forma textual estável, a mesma do fio. Vai para a auditoria.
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
        }
    }
}

/// Corpo de toda resposta de erro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// Texto para humanos. Em erro interno é genérico: o detalhe fica no log do servidor.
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
        ];
        for code in all {
            let wire = serde_json::to_string(&code).unwrap();
            assert_eq!(wire, format!("\"{}\"", code.as_str()));
        }
    }
}
