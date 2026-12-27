use hephaestus_api::ErrorCode;

/// Falha ao falar com um par. A mensagem é curta e nunca leva o token nem a URL completa.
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
    /// O par respondeu com erro; `code` é o código estável do contrato, quando veio.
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
    /// Texto curto para a coluna de estado do par.
    pub fn short(&self) -> String {
        let text = self.to_string();
        text.chars().take(80).collect()
    }

    /// Papel do token não permite a ação (decisão do daemon remoto).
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
