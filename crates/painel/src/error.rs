//! Erros do painel como resposta HTML: a mensagem sai do catálogo, nunca do detalhe interno.

use askama::Template;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use hephaestus_api::ErrorCode;
use hephaestus_core::CoreError;

use crate::state::Chrome;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelError {
    NotFound,
    Forbidden,
    Invalid,
    Unavailable,
    /// A operação é de uma unidade que não está nesta versão.
    NotInstalled,
    /// Ação pedida no modo demonstração, que é só leitura.
    Demo,
    Internal,
    /// A tela ou a ação só existe no host local e há um par selecionado.
    LocalOnly,
    /// O par selecionado não respondeu.
    PeerUnavailable,
}

impl PanelError {
    pub const fn status(self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::Invalid => StatusCode::BAD_REQUEST,
            Self::Unavailable | Self::PeerUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::NotInstalled | Self::Demo | Self::LocalOnly => StatusCode::NOT_IMPLEMENTED,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::NotFound => "Não encontrado.",
            Self::Forbidden => "Você não tem permissão para isso.",
            Self::Invalid => "Pedido inválido.",
            Self::Unavailable => "O systemd está indisponível agora.",
            Self::NotInstalled => "Indisponível nesta versão.",
            Self::LocalOnly => "Esta tela só existe no host local. Troque o host na barra.",
            Self::PeerUnavailable => "O outro host não respondeu agora.",
            Self::Demo => crate::demo::UNAVAILABLE,
            Self::Internal => "Algo deu errado do nosso lado.",
        }
    }
}

impl PanelError {
    const fn title(self) -> &'static str {
        match self {
            Self::NotFound => "Não encontrado",
            Self::Forbidden => "Sem permissão",
            Self::Invalid => "Pedido inválido",
            Self::Unavailable => "Fora do ar por enquanto",
            Self::NotInstalled | Self::Demo | Self::LocalOnly => "Indisponível",
            Self::PeerUnavailable => "Host fora do ar por enquanto",
            Self::Internal => "Algo deu errado",
        }
    }

    const fn hint(self) -> &'static str {
        match self {
            Self::NotFound => "O endereço não existe, ou o app não é visível para o seu usuário.",
            Self::Forbidden => {
                "Peça a um admin o papel ou o grant que falta. A tentativa ficou na trilha de auditoria."
            }
            Self::Invalid => "Volte e confira os campos do formulário.",
            Self::Unavailable => {
                "O daemon não conseguiu falar com o systemd. Tente de novo em instantes."
            }
            Self::NotInstalled => "Esta parte do Hephaestus não está instalada nesta versão.",
            Self::LocalOnly => {
                "Logs ao vivo, env, releases e bancos ficam no host local; leitura e ações de ciclo de vida valem para pares."
            }
            Self::PeerUnavailable => {
                "O painel não conseguiu falar com o daemon do par. A Frota mostra o erro curto."
            }
            Self::Demo => "Os dados são de exemplo e a tela é só leitura.",
            Self::Internal => "O detalhe foi para o log do daemon, não para esta tela.",
        }
    }
}

/// Texto puro da mensagem, para respostas a pedidos do htmx (o htmx a coloca na região `#msg`).
#[derive(Clone, Copy)]
pub struct ErrorText(pub &'static str);

/// Marca da resposta de erro: deixa o roteador refazer a página com o layout logado.
#[derive(Clone, Copy)]
pub struct ErrorKind(pub PanelError);

/// Aba do cabeçalho que fica ativa na página de erro.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Domains,
    None,
    Fleet,
    Banks,
    Audit,
    Access,
    System,
    Hosts,
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage {
    chrome: Chrome,
    tab: ActiveTab,
    status: u16,
    title: &'static str,
    message: &'static str,
    hint: &'static str,
}

impl From<CoreError> for PanelError {
    fn from(error: CoreError) -> Self {
        match error {
            CoreError::NotFound => Self::NotFound,
            CoreError::Forbidden | CoreError::GrantRejected(_) => Self::Forbidden,
            CoreError::Invalid(_) | CoreError::Conflict(_) => Self::Invalid,
            CoreError::Source(ErrorCode::HeaderNotAllowed | ErrorCode::HeaderValueInvalid, _) => {
                Self::Invalid
            }
            CoreError::Unavailable(_) | CoreError::Source(..) | CoreError::StartLimitHit => {
                Self::Unavailable
            }
            CoreError::Internal(detail) => {
                tracing::error!(detail = %detail, "erro interno no painel");
                Self::Internal
            }
        }
    }
}

impl PanelError {
    /// A página de erro com o cabeçalho dado: anônimo, ou o logado (aba ativa e Sair).
    pub fn page(self, chrome: Chrome, tab: ActiveTab) -> Response {
        let page = ErrorPage {
            chrome,
            tab,
            status: self.status().as_u16(),
            title: self.title(),
            message: self.message(),
            hint: self.hint(),
        };
        // Se nem a página renderiza, o texto puro ainda sai.
        let body = page.render().unwrap_or_else(|_| self.message().to_string());
        let mut response = (
            self.status(),
            [(CONTENT_TYPE, "text/html; charset=utf-8")],
            body,
        )
            .into_response();
        response.extensions_mut().insert(ErrorText(self.message()));
        response.extensions_mut().insert(ErrorKind(self));
        response
    }
}

impl IntoResponse for PanelError {
    fn into_response(self) -> Response {
        self.page(Chrome::anonymous(), ActiveTab::None)
    }
}
