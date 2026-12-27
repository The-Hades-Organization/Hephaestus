//! Panel session events (login, failed login, logout) in the audit trail.
//!
//! The session itself lives in the panel crate; the core only writes the fact, with the same hash
//! chaining as the other operations. The record is a `decision` built by hand: no grant is
//! involved, the reason is the `panel_session` override.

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
/// User recorded when the login attempt brings a name that is not a valid label.
const UNKNOWN_USER: &str = "unknown";

/// What happened to a panel user's session.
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
    /// Writes a session event as `panel:<user>`. A name that is not a valid label (a login attempt
    /// with garbage) becomes `panel:unknown`, without the typed text, so that the trail does not
    /// carry arbitrary input. A failed write is an error: without a record, the login does not count.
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
