//! Declarative config in the panel: the Config tab of each app (the `hephaestus.toml` of the current state,
//! with download) and the screen where a file is pasted, compared and applied. The `Manager` decides the
//! access, validates the file and audits; the panel only shows the result and asks for the confirmation.

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::header;
use axum::response::{Html, IntoResponse, Response};
use hephaestus_api::tr;
use hephaestus_api::{ApplyReport, PlanReport, StepStatus};
use hephaestus_core::actor::Caller;
use serde::Deserialize;

use crate::auth::Session;
use crate::demo;
use crate::error::PanelError;
use crate::state::{Chrome, PanelState};

/// Limit of the pasted text; the `Manager`'s own limit applies on top.
const MAX_CONFIG_CHARS: usize = 64 * 1024;

fn render<T: Template>(page: &T) -> Result<Html<String>, PanelError> {
    page.render().map(Html).map_err(|error| {
        tracing::error!(%error, "could not render the template");
        PanelError::Internal
    })
}

// ---- Config tab ----

#[derive(Template)]
#[template(path = "declarative_export.html")]
struct ExportPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    toml: String,
}

async fn export_text(
    state: &PanelState,
    caller: Caller,
    name: String,
) -> Result<String, PanelError> {
    if state.demo {
        return demo::app(&name)
            .map(|view| demo::export_toml(&view.name))
            .ok_or(PanelError::NotFound);
    }
    state
        .blocking(move |manager| manager.export_config(&caller, &name))
        .await
        .map(|view| view.toml)
}

pub async fn export(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let toml = export_text(&state, caller, name.clone()).await?;
    render(&ExportPage {
        chrome: state.chrome(&session.info),
        name,
        tab: "config",
        toml,
    })
}

pub async fn export_download(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Response, PanelError> {
    let caller = session.caller()?;
    let toml = export_text(&state, caller, name.clone()).await?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "text/plain; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}.hephaestus.toml\""),
            ),
        ],
        toml,
    )
        .into_response())
}

// ---- plan and apply ----

#[derive(Template)]
#[template(path = "declarative.html")]
struct ConfigPage {
    chrome: Chrome,
}

pub async fn page(
    State(state): State<PanelState>,
    session: Session,
) -> Result<Html<String>, PanelError> {
    session.caller()?;
    render(&ConfigPage {
        chrome: state.chrome(&session.info),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigForm {
    #[serde(default)]
    config: String,
    /// Checked: the plan may take something down.
    #[serde(default)]
    confirm: Option<String>,
}

pub struct ChangeRow {
    field: String,
    action: &'static str,
    from: String,
    to: String,
    note: String,
    applicable: bool,
}

pub struct StepRow {
    field: String,
    status: &'static str,
    detail: String,
}

struct PlanView {
    app: String,
    app_exists: bool,
    rows: Vec<ChangeRow>,
    pending: usize,
    not_applicable: usize,
    removals: usize,
    warnings: Vec<String>,
}

fn plan_view(plan: PlanReport) -> PlanView {
    PlanView {
        app: plan.app,
        app_exists: plan.app_exists,
        rows: plan
            .changes
            .into_iter()
            .map(|change| ChangeRow {
                field: change.field,
                action: change.action.as_str(),
                from: change.from.unwrap_or_default(),
                to: change.to.unwrap_or_default(),
                note: change.note.unwrap_or_default(),
                applicable: change.applicable,
            })
            .collect(),
        pending: plan.pending,
        not_applicable: plan.not_applicable,
        removals: plan.removals,
        warnings: plan.warnings,
    }
}

#[derive(Template)]
#[template(path = "declarative_plan.html")]
struct PlanFragment {
    plan: PlanView,
}

#[derive(Template)]
#[template(path = "declarative_apply.html")]
struct ApplyFragment {
    plan: PlanView,
    steps: Vec<StepRow>,
    complete: bool,
}

fn checked(form: &ConfigForm) -> Result<String, PanelError> {
    let text = form.config.trim();
    if text.is_empty() || text.chars().count() > MAX_CONFIG_CHARS {
        return Err(PanelError::Invalid);
    }
    Ok(format!("{text}\n"))
}

pub async fn plan(
    State(state): State<PanelState>,
    session: Session,
    Form(form): Form<ConfigForm>,
) -> Result<Html<String>, PanelError> {
    let text = checked(&form)?;
    if state.demo {
        return Err(PanelError::Demo);
    }
    let caller = session.caller()?;
    let report = state
        .blocking(move |manager| manager.plan_config(&caller, &text))
        .await?;
    render(&PlanFragment {
        plan: plan_view(report),
    })
}

pub async fn apply(
    State(state): State<PanelState>,
    session: Session,
    Form(form): Form<ConfigForm>,
) -> Result<Html<String>, PanelError> {
    let text = checked(&form)?;
    if state.demo {
        return Err(PanelError::Demo);
    }
    let caller = session.caller()?;
    let confirm = form.confirm.is_some();
    let report: ApplyReport = state
        .blocking(move |manager| manager.apply_config(&caller, &text, confirm))
        .await?;
    let steps = report
        .steps
        .into_iter()
        .map(|step| StepRow {
            field: step.field,
            status: match step.status {
                StepStatus::Applied => tr("applied", "aplicado"),
                StepStatus::Failed => tr("failed", "falhou"),
                StepStatus::Skipped => tr("skipped", "pulado"),
                _ => tr("unknown", "desconhecido"),
            },
            detail: step.detail.unwrap_or_default(),
        })
        .collect();
    render(&ApplyFragment {
        plan: plan_view(report.plan),
        steps,
        complete: report.complete,
    })
}
