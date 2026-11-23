//! Aba Ambiente, parte do histórico: lista de versões, diff de nomes contra a versão atual e o
//! voltar com confirmação pelo nome do app. O `Manager` decide o acesso (`app.env`), audita e
//! confere a confirmação de novo; aqui só se valida a forma e se traduz. Valores nunca aparecem.

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use hephaestus_api::{EnvDiffView, EnvHistoryView, EnvRollbackRequest};
use hephaestus_core::CoreError;
use serde::Deserialize;

use crate::auth::Session;
use crate::demo;
use crate::error::PanelError;
use crate::global_screens::when_text;
use crate::state::{Chrome, PanelState};

/// Uma versão pronta para a tela: instante legível e os nomes já separados por sinal.
pub struct VersionRow {
    pub version: u32,
    pub at: String,
    pub actor: String,
    pub interface: String,
    pub origin: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

pub struct HistoryRows {
    pub rows: Vec<VersionRow>,
    pub retention: u32,
}

pub fn history_rows(view: EnvHistoryView) -> HistoryRows {
    let rows = view
        .versions
        .into_iter()
        .map(|version| {
            let origin = match version.restored_from {
                Some(from) => format!("{} (v{from})", version.origin.as_str()),
                None => version.origin.as_str().to_string(),
            };
            VersionRow {
                version: version.version,
                at: when_text(&version.at),
                actor: version.actor,
                interface: version.interface,
                origin,
                added: version.added,
                removed: version.removed,
                changed: version.changed,
            }
        })
        .collect();
    HistoryRows {
        rows,
        retention: view.retention,
    }
}

/// O histórico desta tela: `None` quando o daemon roda sem ele (a aba segue sem a seção).
pub async fn load_history(
    state: &PanelState,
    caller: hephaestus_core::actor::Caller,
    app: String,
) -> Result<Option<HistoryRows>, PanelError> {
    if state.demo {
        return Ok(Some(history_rows(demo::env_history())));
    }
    let view = state
        .blocking(move |manager| match manager.env_history(&caller, &app) {
            Ok(view) => Ok(Some(view)),
            Err(CoreError::Conflict(_)) => Ok(None),
            Err(error) => Err(error),
        })
        .await?;
    Ok(view.map(history_rows))
}

#[derive(Template)]
#[template(path = "env_version.html")]
struct VersionPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    version: u32,
    latest: u32,
    diff: EnvDiffView,
    can_restore: bool,
}

pub async fn version(
    State(state): State<PanelState>,
    session: Session,
    Path((name, version)): Path<(String, u32)>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let target = name.clone();
    let (latest, diff) = if state.demo {
        demo::env_diff(&name, version).ok_or(PanelError::NotFound)?
    } else {
        state
            .blocking(move |manager| {
                let latest = manager
                    .env_history(&caller, &target)?
                    .versions
                    .first()
                    .map(|latest| latest.version)
                    .ok_or(CoreError::NotFound)?;
                let diff = manager.env_diff(&caller, &target, version, Some(latest))?;
                Ok((latest, diff))
            })
            .await?
    };
    let page = VersionPage {
        chrome: state.chrome(&session.info.csrf),
        name,
        tab: "env",
        version,
        latest,
        diff,
        can_restore: version != latest,
    };
    Ok(Html(page.render().map_err(|error| {
        tracing::error!(error = %error, "falha ao montar a página de versão do env");
        PanelError::Internal
    })?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackForm {
    version: u32,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    restart: Option<String>,
}

/// O rollback troca todas as variáveis: só segue se o nome digitado é o do app (o `Manager`
/// confere de novo).
pub async fn rollback(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<RollbackForm>,
) -> Result<Response, PanelError> {
    if form.confirm != name {
        return Err(PanelError::Invalid);
    }
    if state.demo {
        return Err(PanelError::Demo);
    }
    let caller = session.caller()?;
    let target = name.clone();
    let request = EnvRollbackRequest {
        version: form.version,
        confirm: form.confirm,
        restart: form.restart.is_some(),
    };
    state
        .blocking(move |manager| manager.env_rollback(&caller, &target, &request))
        .await?;
    let path = format!("/apps/{name}/env");
    Ok(([("hx-redirect", path.clone())], Redirect::to(&path)).into_response())
}
