//! Eventos de sessão do painel (login, falha de login, logout) na trilha de auditoria.
//!
//! A sessão em si vive no crate do painel; o núcleo só grava o fato, com o mesmo encadeamento por
//! hash das demais operações. O registro é um `decision` montado à mão: não há grant envolvido, a
//! razão é o override `panel_session`.

use std::time::Instant;

use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use strig::{Context, Effect, Grant, Request, Subject};

use crate::actor::Actor;
use crate::audit::{Operation, OperationReport};
use crate::authz::{override_decision, system_resource};
use crate::error::CoreError;
use crate::manager::Manager;

const PERM_PANEL_SESSION: &str = "panel.session";
const OVERRIDE_NAME: &str = "panel_session";
/// Usuário registrado quando a tentativa de login traz um nome que não é um rótulo válido.
const UNKNOWN_USER: &str = "unknown";

/// O que aconteceu com a sessão de um usuário do painel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent {
    Login,
    LoginFailed,
    Logout,
}

impl SessionEvent {
    const fn operation(self) -> Operation {
        match self {
            Self::Login => Operation::PanelLogin,
            Self::LoginFailed => Operation::PanelLoginFailed,
            Self::Logout => Operation::PanelLogout,
        }
    }

    const fn effect(self) -> Effect {
        match self {
            Self::Login | Self::Logout => Effect::Allow,
            Self::LoginFailed => Effect::Deny,
        }
    }
}

impl Manager {
    /// Grava um evento de sessão como `panel:<usuário>`. Nome que não é rótulo válido (tentativa
    /// de login com lixo) vira `panel:desconhecido`, sem o texto digitado, para a trilha não
    /// carregar entrada arbitrária. Falha ao gravar é erro: sem registro, o login não vale.
    pub fn record_session_event(
        &self,
        user: &str,
        event: SessionEvent,
        request_id: &str,
    ) -> Result<(), CoreError> {
        let started = Instant::now();
        let actor = Actor::panel(user).or_else(|_| Actor::panel(UNKNOWN_USER))?;
        let subject = Subject::user(actor.to_string());
        let resource = system_resource();
        let request = Request::new(&subject, PERM_PANEL_SESSION, &resource);
        let decision = override_decision(
            self.authz
                .engine()
                .decide(&Context::new(&Vec::<Grant>::new()), &request),
            event.effect(),
            OVERRIDE_NAME,
        );
        let report = OperationReport {
            interface: actor.interface(),
            operation: event.operation(),
            request_id: request_id.to_string(),
            params: serde_json::json!({}),
            result: match event {
                SessionEvent::LoginFailed => Err(ErrorCode::Unauthorized),
                SessionEvent::Login | SessionEvent::Logout => Ok(()),
            },
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        self.auditor
            .decision(&request, &decision, &report.into_meta())
            .map(|_| ())
            .map_err(|error| {
                tracing::error!(request_id, error = %error, "could not audit the session event");
                CoreError::Internal(
                    tr(
                        "could not write the audit record",
                        "falha ao gravar a auditoria",
                    )
                    .to_string(),
                )
            })
    }
}
