use hephaestus_api::ErrorCode;
use hephaestus_api::tr;

/// Core error. The daemon translates it to [`ErrorCode`] and hides the detail of `Internal`.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("{}", hephaestus_api::tr!("invalid input: {}", "entrada inválida: {}", .0))]
    Invalid(String),
    #[error("{}", hephaestus_api::tr("not found", "não encontrado"))]
    NotFound,
    #[error("{}", hephaestus_api::tr("access denied", "acesso negado"))]
    Forbidden,
    #[error("{}", hephaestus_api::tr!("conflict: {}", "conflito: {}", .0))]
    Conflict(String),
    #[error("{}", hephaestus_api::tr!("systemd unavailable: {}", "systemd indisponível: {}", .0))]
    Unavailable(String),
    #[error(
        "{}",
        hephaestus_api::tr(
            "systemd refused to start the unit: too many restarts in a short time",
            "o systemd recusou iniciar a unit: reinícios demais num intervalo curto"
        )
    )]
    StartLimitHit,
    #[error("{}", hephaestus_api::tr!("permission change refused: {}", "mudança de permissão recusada: {}", .0))]
    GrantRejected(String),
    /// Failure when pulling a release from the source: the code is stable and the message carries
    /// no URL or token.
    #[error("{1}")]
    Source(ErrorCode, String),
    /// Internal detail (database driver, path, I/O): goes only to the log.
    #[error("{}", hephaestus_api::tr!("internal error: {}", "erro interno: {}", .0))]
    Internal(String),
}

impl CoreError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Invalid(_) => ErrorCode::InvalidRequest,
            Self::NotFound => ErrorCode::NotFound,
            Self::Forbidden => ErrorCode::Forbidden,
            Self::Conflict(_) => ErrorCode::Conflict,
            Self::Unavailable(_) => ErrorCode::SystemdUnavailable,
            Self::StartLimitHit => ErrorCode::StartLimitHit,
            Self::GrantRejected(_) => ErrorCode::GrantRejected,
            Self::Source(code, _) => *code,
            Self::Internal(_) => ErrorCode::Internal,
        }
    }

    pub fn source(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Source(code, message.into())
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(error: rusqlite::Error) -> Self {
        if let rusqlite::Error::SqliteFailure(failure, _) = &error
            && failure.code == rusqlite::ErrorCode::ConstraintViolation
        {
            return Self::Conflict(tr("value already in use", "valor já em uso").to_string());
        }
        Self::Internal(error.to_string())
    }
}

impl From<std::io::Error> for CoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_variant_has_a_stable_code() {
        assert_eq!(CoreError::NotFound.code(), ErrorCode::NotFound);
        assert_eq!(CoreError::Forbidden.code(), ErrorCode::Forbidden);
        assert_eq!(CoreError::invalid("x").code(), ErrorCode::InvalidRequest);
        assert_eq!(CoreError::Internal("x".into()).code(), ErrorCode::Internal);
    }
}
