//! Domains and their certificates: the page with the hosts of every app and the block of one app,
//! which the app page loads only when the section is opened (each read does a TLS handshake).

use askama::Template;
use axum::extract::{Path, State};
use axum::response::Html;
use hephaestus_api::tr;
use hephaestus_api::{CertificateState, DomainList, DomainView, ErrorCode};
use hephaestus_core::CoreError;

use crate::auth::Session;
use crate::demo;
use crate::error::PanelError;
use crate::global_screens::when_text;
use crate::state::{Chrome, PanelState};

struct DomainRow {
    app: String,
    host: String,
    primary: bool,
    pill_class: &'static str,
    label: &'static str,
    /// What to check, for the states that need someone to act.
    hint: &'static str,
    not_after: String,
    issuer: String,
}

#[derive(Template)]
#[template(path = "domains.html")]
struct DomainsPage {
    chrome: Chrome,
    /// `None`: this host cannot answer (no proxy configured, or an older peer).
    rows: Option<Vec<DomainRow>>,
}

#[derive(Template)]
#[template(path = "domain_list.html")]
struct DomainBlock {
    rows: Option<Vec<DomainRow>>,
}

fn state_text(state: CertificateState) -> (&'static str, &'static str, &'static str) {
    match state {
        CertificateState::Valid => ("", tr("Valid", "Válido"), ""),
        CertificateState::Expiring => (
            "pill-wait",
            tr("Renewal is late", "Renovação atrasada"),
            tr(
                "Caddy should have renewed it already: see its log.",
                "O Caddy já devia ter renovado: veja o log dele.",
            ),
        ),
        CertificateState::Expired => (
            "pill-err",
            tr("Expired", "Vencido"),
            tr(
                "Caddy could not renew it: see its log.",
                "O Caddy não conseguiu renovar: veja o log dele.",
            ),
        ),
        CertificateState::NotYetValid => (
            "pill-err",
            tr("Not valid yet", "Ainda não vale"),
            tr(
                "It becomes valid in the future: check the server's clock.",
                "A validade começa no futuro: confira o relógio do servidor.",
            ),
        ),
        CertificateState::Missing => (
            "pill-err",
            tr("No certificate", "Sem certificado"),
            tr(
                "Check that DNS points to this server and that ports 80 and 443 are open.",
                "Confira se o DNS aponta para este servidor e se as portas 80 e 443 estão abertas.",
            ),
        ),
        CertificateState::WrongHost => (
            "pill-err",
            tr("For another domain", "De outro domínio"),
            tr(
                "Caddy answered with the certificate of another domain.",
                "O Caddy respondeu com o certificado de outro domínio.",
            ),
        ),
        CertificateState::Untrusted => (
            "pill-wait",
            tr("Private authority", "Autoridade privada"),
            tr(
                "Browsers do not know the issuer. Normal with an internal CA or a CDN origin \
             certificate.",
                "Os navegadores não reconhecem o emissor. Normal com CA interna ou certificado \
             de origem de CDN.",
            ),
        ),
        CertificateState::Unreachable => (
            "pill-idle",
            tr("No answer", "Sem resposta"),
            tr(
                "Nothing answered TLS at Caddy's address (caddy_tls_addr).",
                "Nada respondeu em TLS no endereço do Caddy (caddy_tls_addr).",
            ),
        ),
        _ => ("pill-idle", tr("Unknown", "Desconhecido"), ""),
    }
}

fn row(domain: DomainView) -> DomainRow {
    let (pill_class, label, hint) = state_text(domain.certificate.state);
    DomainRow {
        app: domain.app,
        host: domain.host,
        primary: domain.primary,
        pill_class,
        label,
        hint,
        not_after: domain
            .certificate
            .not_after
            .as_deref()
            .map_or_else(|| "—".to_string(), when_text),
        issuer: domain.certificate.issuer.unwrap_or_else(|| "—".to_string()),
    }
}

fn rows(list: DomainList) -> Vec<DomainRow> {
    list.domains.into_iter().map(row).collect()
}

fn render<T: Template>(page: &T) -> Result<Html<String>, PanelError> {
    page.render().map(Html).map_err(|error| {
        tracing::error!(%error, "could not render the template");
        PanelError::Internal
    })
}

pub async fn domains(
    State(state): State<PanelState>,
    session: Session,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let found = if state.demo {
        Some(demo::domains())
    } else {
        state
            .read(&session, move |backend| {
                answer(backend.list_domains(&caller))
            })
            .await??
    };
    render(&DomainsPage {
        chrome: state.chrome(&session.info),
        rows: found.map(rows),
    })
}

/// The inner result is what the page shows: no list where the host has none, and its own message
/// when too many checks are running (the general one for a conflict talks about form fields).
fn answer(
    result: Result<DomainList, CoreError>,
) -> Result<Result<Option<DomainList>, PanelError>, CoreError> {
    match result {
        Ok(list) => Ok(Ok(Some(list))),
        Err(CoreError::Conflict(_)) => Ok(Err(PanelError::Busy)),
        Err(error) if no_domains_here(&error) => Ok(Ok(None)),
        Err(error) => Err(error),
    }
}

/// A peer from before this route answers 404, and one without a proxy says that it is unavailable.
const fn no_domains_here(error: &CoreError) -> bool {
    matches!(
        error,
        CoreError::Unavailable(_)
            | CoreError::NotFound
            | CoreError::Source(ErrorCode::SystemdUnavailable, _)
    )
}

/// The block of one app. An app that the caller cannot read is a 404, as on every screen.
pub async fn app_domains(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let found = if state.demo {
        let mut list = demo::domains();
        list.domains.retain(|domain| domain.app == name);
        Some(list)
    } else {
        state
            .read(&session, move |backend| {
                backend.get_app(&caller, &name)?;
                answer(backend.app_domains(&caller, &name))
            })
            .await??
    };
    render(&DomainBlock {
        rows: found.map(rows),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_many_checks_ask_to_try_again_instead_of_blaming_a_form() {
        let busy = answer(Err(CoreError::Conflict("another check".into())));
        assert!(matches!(busy, Ok(Err(PanelError::Busy))));
        let absent = answer(Err(CoreError::NotFound));
        assert!(matches!(absent, Ok(Ok(None))));
        assert!(answer(Err(CoreError::Forbidden)).is_err());
    }
}
