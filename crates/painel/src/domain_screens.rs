//! Domains and their certificates: the page with the hosts of every app and the block of one app,
//! which the app page loads only when the section is opened (each read does a TLS handshake).

use askama::Template;
use axum::extract::{Path, State};
use axum::response::Html;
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

const fn state_text(state: CertificateState) -> (&'static str, &'static str, &'static str) {
    match state {
        CertificateState::Valid => ("", "Válido", ""),
        CertificateState::Expiring => (
            "pill-wait",
            "Renovação atrasada",
            "O Caddy já devia ter renovado: veja o log dele.",
        ),
        CertificateState::Expired => (
            "pill-err",
            "Vencido",
            "O Caddy não conseguiu renovar: veja o log dele.",
        ),
        CertificateState::NotYetValid => (
            "pill-err",
            "Ainda não vale",
            "A validade começa no futuro: confira o relógio do servidor.",
        ),
        CertificateState::Missing => (
            "pill-err",
            "Sem certificado",
            "Confira se o DNS aponta para este servidor e se as portas 80 e 443 estão abertas.",
        ),
        CertificateState::WrongHost => (
            "pill-err",
            "De outro domínio",
            "O Caddy respondeu com o certificado de outro domínio.",
        ),
        CertificateState::Untrusted => (
            "pill-wait",
            "Autoridade privada",
            "Os navegadores não reconhecem o emissor. Normal com CA interna ou certificado de origem de CDN.",
        ),
        CertificateState::Unreachable => (
            "pill-idle",
            "Sem resposta",
            "Nada respondeu em TLS no endereço do Caddy (caddy_tls_addr).",
        ),
        _ => ("pill-idle", "Desconhecido", ""),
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
                match backend.list_domains(&caller) {
                    Ok(list) => Ok(Some(list)),
                    Err(error) if no_domains_here(&error) => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .await?
    };
    render(&DomainsPage {
        chrome: state.chrome(&session.info),
        rows: found.map(rows),
    })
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
                match backend.app_domains(&caller, &name) {
                    Ok(list) => Ok(Some(list)),
                    Err(error) if no_domains_here(&error) => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .await?
    };
    render(&DomainBlock {
        rows: found.map(rows),
    })
}
