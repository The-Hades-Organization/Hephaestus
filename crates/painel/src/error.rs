//! Panel errors as an HTML response: the message comes from the catalog, never from the internal
//! detail.

use askama::Template;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use hephaestus_core::CoreError;

use crate::state::Chrome;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelError {
    NotFound,
    Forbidden,
    Invalid,
    /// Too many checks of this kind at the same time.
    Busy,
    Unavailable,
    /// The operation belongs to a module that is not in this version.
    NotInstalled,
    /// Action requested in demo mode, which is read-only.
    Demo,
    Internal,
    /// The screen or the action only exists on the local host and a peer is selected.
    LocalOnly,
    /// The selected peer did not answer.
    PeerUnavailable,
}

impl PanelError {
    pub const fn status(self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::Invalid => StatusCode::BAD_REQUEST,
            Self::Busy => StatusCode::CONFLICT,
            Self::Unavailable | Self::PeerUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::NotInstalled | Self::Demo | Self::LocalOnly => StatusCode::NOT_IMPLEMENTED,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::NotFound => tr("Not found.", "Não encontrado."),
            Self::Forbidden => tr(
                "You do not have permission for that.",
                "Você não tem permissão para isso.",
            ),
            Self::Invalid => tr("Invalid request.", "Pedido inválido."),
            Self::Busy => tr(
                "Another check is still running. Try again in a moment.",
                "Outra checagem ainda está em andamento. Tente de novo em instantes.",
            ),
            Self::Unavailable => tr(
                "systemd is unavailable right now.",
                "O systemd está indisponível agora.",
            ),
            Self::NotInstalled => tr("Unavailable in this version.", "Indisponível nesta versão."),
            Self::LocalOnly => tr(
                "This screen only exists on the local host. Change the host in the bar.",
                "Esta tela só existe no host local. Troque o host na barra.",
            ),
            Self::PeerUnavailable => tr(
                "The other host did not answer just now.",
                "O outro host não respondeu agora.",
            ),
            Self::Demo => crate::demo::unavailable(),
            Self::Internal => tr(
                "Something went wrong on our side.",
                "Algo deu errado do nosso lado.",
            ),
        }
    }
}

impl PanelError {
    fn title(self) -> &'static str {
        match self {
            Self::NotFound => tr("Not found", "Não encontrado"),
            Self::Forbidden => tr("No permission", "Sem permissão"),
            Self::Invalid => tr("Invalid request", "Pedido inválido"),
            Self::Busy => tr("Check in progress", "Checagem em andamento"),
            Self::Unavailable => tr("Down for now", "Fora do ar por enquanto"),
            Self::NotInstalled | Self::Demo | Self::LocalOnly => tr("Unavailable", "Indisponível"),
            Self::PeerUnavailable => tr("Host down for now", "Host fora do ar por enquanto"),
            Self::Internal => tr("Something went wrong", "Algo deu errado"),
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::NotFound => tr(
                "The address does not exist, or the app is not visible to your user.",
                "O endereço não existe, ou o app não é visível para o seu usuário.",
            ),
            Self::Forbidden => tr(
                "Ask an admin for the missing role or grant. The attempt is in the audit trail.",
                "Peça a um admin o papel ou o grant que falta. A tentativa ficou na trilha de \
                 auditoria.",
            ),
            Self::Invalid => tr(
                "Go back and check the form fields.",
                "Volte e confira os campos do formulário.",
            ),
            Self::Busy => tr(
                "Each check takes a few seconds.",
                "Cada checagem leva alguns segundos.",
            ),
            Self::Unavailable => tr(
                "The daemon could not talk to systemd. Try again in a moment.",
                "O daemon não conseguiu falar com o systemd. Tente de novo em instantes.",
            ),
            Self::NotInstalled => tr(
                "This part of Hephaestus is not installed in this version.",
                "Esta parte do Hephaestus não está instalada nesta versão.",
            ),
            Self::LocalOnly => tr(
                "Live logs, env, releases and databases stay on the local host; reads and \
                 lifecycle actions work for peers.",
                "Logs ao vivo, env, releases e bancos ficam no host local; leitura e ações de \
                 ciclo de vida valem para pares.",
            ),
            Self::PeerUnavailable => tr(
                "The panel could not talk to the peer's daemon. The Fleet shows the short error.",
                "O painel não conseguiu falar com o daemon do par. A Frota mostra o erro curto.",
            ),
            Self::Demo => tr(
                "The data is an example and the screen is read-only.",
                "Os dados são de exemplo e a tela é só leitura.",
            ),
            Self::Internal => tr(
                "The detail went to the daemon's log, not to this screen.",
                "O detalhe foi para o log do daemon, não para esta tela.",
            ),
        }
    }
}

/// Plain text of the message, for answers to htmx requests (htmx puts it in the `#msg` region).
#[derive(Clone, Copy)]
pub struct ErrorText(pub &'static str);

/// Mark of the error response: lets the router rebuild the page with the logged-in layout.
#[derive(Clone, Copy)]
pub struct ErrorKind(pub PanelError);

/// Header tab that is active on the error page.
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
                tracing::error!(detail = %detail, "internal error in the panel");
                Self::Internal
            }
        }
    }
}

impl PanelError {
    /// The error page with the given header: anonymous, or the logged-in one (active tab and Sign
    /// out).
    pub fn page(self, chrome: Chrome, tab: ActiveTab) -> Response {
        let page = ErrorPage {
            chrome,
            tab,
            status: self.status().as_u16(),
            title: self.title(),
            message: self.message(),
            hint: self.hint(),
        };
        // If not even the page renders, the plain text still goes out.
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
