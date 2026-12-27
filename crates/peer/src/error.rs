use hephaestus_api::ErrorCode;

/// Failure when talking to a peer. The message is short and never carries the token or the full URL.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeerError {
    #[error("{}", hephaestus_api::tr!("invalid peer configuration: {}", "configuração de par inválida: {}", .0))]
    Config(String),
    #[error("{}", hephaestus_api::tr!("peer unreachable: {}", "par inalcançável: {}", .0))]
    Unreachable(String),
    #[error(
        "{}",
        hephaestus_api::tr("time limit reached", "tempo limite esgotado")
    )]
    Timeout,
    /// The peer answered with an error; `code` is the contract's stable code, when it came.
    #[error("{message}")]
    Api {
        status: u16,
        code: Option<ErrorCode>,
        message: String,
    },
    #[error("{}", hephaestus_api::tr!("peer response outside the contract: {}", "resposta do par fora do contrato: {}", .0))]
    Protocol(String),
}

impl PeerError {
    /// Short text for the peer's state column.
    pub fn short(&self) -> String {
        let text = self.to_string();
        text.chars().take(80).collect()
    }

    /// The token's role does not allow the action (decision of the remote daemon).
    pub fn is_forbidden(&self) -> bool {
        matches!(
            self,
            Self::Api {
                code: Some(ErrorCode::Forbidden),
                ..
            }
        )
    }
}
