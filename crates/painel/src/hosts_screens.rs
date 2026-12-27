//! `/hosts`: a Frota de todos os hosts. Cada par responde por si; um fora do ar vira uma linha
//! "indisponível" com o erro curto e não derruba a página.

use std::sync::Arc;
use std::time::Duration;

use askama::Template;
use axum::extract::State;
use axum::response::Html;
use hephaestus_api::AppView;
use hephaestus_api::tr;
use hephaestus_core::actor::Caller;
use hephaestus_peer::PeerStatus;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::auth::Session;
use crate::backend::PeerBackend;
use crate::error::PanelError;
use crate::state::{Chrome, PanelState};

/// Pares consultados ao mesmo tempo: o daemon local tem 64 MiB e cada consulta é uma conexão TLS.
const MAX_CONCURRENT_PEERS: usize = 4;

struct AppLine {
    name: String,
    state: &'static str,
    pill_class: &'static str,
    release: String,
    domain: String,
}

struct HostRow {
    /// Valor enviado em `POST /host`: vazio é o host local.
    value: String,
    label: String,
    reachable: bool,
    latency: String,
    version: String,
    error: String,
    apps: Vec<AppLine>,
}

#[derive(Template)]
#[template(path = "hosts.html")]
struct HostsPage {
    chrome: Chrome,
    hosts: Vec<HostRow>,
}

pub async fn hosts(
    State(state): State<PanelState>,
    session: Session,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let mut rows = Vec::with_capacity(state.peers.len() + 1);
    rows.push(local_row(&state, &caller).await);
    rows.extend(peer_rows(&state, &caller).await);
    let page = HostsPage {
        chrome: state.chrome(&session.info),
        hosts: rows,
    };
    page.render().map(Html).map_err(|_| PanelError::Internal)
}

async fn local_row(state: &PanelState, caller: &Caller) -> HostRow {
    let manager = Arc::clone(&state.manager);
    let caller = caller.clone();
    let apps = tokio::task::spawn_blocking(move || manager.list_apps(&caller)).await;
    let (reachable, error, apps) = match apps {
        Ok(Ok(apps)) => (true, String::new(), apps),
        Ok(Err(error)) => (false, error.to_string(), Vec::new()),
        Err(_) => (
            false,
            tr("task interrupted", "tarefa interrompida").to_string(),
            Vec::new(),
        ),
    };
    HostRow {
        value: String::new(),
        label: tr("This host", "Este host").to_string(),
        reachable,
        latency: "local".to_string(),
        version: format!("v{}", env!("CARGO_PKG_VERSION")),
        error,
        apps: apps.iter().map(app_line).collect(),
    }
}

/// Consulta os pares com concorrência limitada e teto de tempo por par; a ordem é a do config.
async fn peer_rows(state: &PanelState, caller: &Caller) -> Vec<HostRow> {
    let gate = Arc::new(Semaphore::new(MAX_CONCURRENT_PEERS));
    let mut tasks = JoinSet::new();
    for (index, (_, backend)) in state.peers.iter().enumerate() {
        let backend = Arc::clone(backend);
        let caller = caller.clone();
        let gate = Arc::clone(&gate);
        tasks.spawn(async move {
            let Ok(_permit) = gate.acquire().await else {
                return (
                    index,
                    unavailable(backend.name(), tr("queue closed", "fila fechada")),
                );
            };
            (index, survey_with_deadline(backend, caller).await)
        });
    }
    let mut rows: Vec<(usize, HostRow)> = Vec::with_capacity(state.peers.len());
    while let Some(done) = tasks.join_next().await {
        match done {
            Ok(row) => rows.push(row),
            Err(error) => tracing::error!(error = %error, "peer query ended without a result"),
        }
    }
    rows.sort_by_key(|(index, _)| *index);
    rows.into_iter().map(|(_, row)| row).collect()
}

async fn survey_with_deadline(backend: Arc<PeerBackend>, caller: Caller) -> HostRow {
    let name = backend.name().to_string();
    let budget: Duration = backend.round_trip_budget();
    let work = tokio::task::spawn_blocking(move || backend.survey(&caller));
    match tokio::time::timeout(budget, work).await {
        Ok(Ok((status, apps))) => peer_row(&status, &apps),
        Ok(Err(_)) => unavailable(&name, tr("query interrupted", "consulta interrompida")),
        Err(_) => unavailable(&name, tr("timed out", tr("timed out", "tempo esgotado"))),
    }
}

fn peer_row(status: &PeerStatus, apps: &[AppView]) -> HostRow {
    HostRow {
        value: status.name.clone(),
        label: status.name.clone(),
        reachable: status.reachable,
        latency: if status.reachable {
            format!("{} ms", status.latency_ms)
        } else {
            String::new()
        },
        version: status
            .version
            .as_ref()
            .map_or_else(String::new, |v| format!("v{v}")),
        error: status.error.clone().unwrap_or_default(),
        apps: apps.iter().map(app_line).collect(),
    }
}

fn unavailable(name: &str, error: &str) -> HostRow {
    HostRow {
        value: name.to_string(),
        label: name.to_string(),
        reachable: false,
        latency: String::new(),
        version: String::new(),
        error: error.to_string(),
        apps: Vec::new(),
    }
}

fn app_line(app: &AppView) -> AppLine {
    AppLine {
        name: app.name.clone(),
        state: crate::screens::state_label(app.observed_state),
        pill_class: crate::screens::pill_class(app.observed_state),
        release: app
            .current_release
            .clone()
            .unwrap_or_else(|| "—".to_string()),
        domain: app.domain.clone().unwrap_or_else(|| "—".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreachable_peer_row_keeps_short_error_and_no_apps() {
        let row = unavailable("vps2", "timed out");
        assert!(!row.reachable);
        assert_eq!(row.error, "timed out");
        assert!(row.apps.is_empty());
    }
}
