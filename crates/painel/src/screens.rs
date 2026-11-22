//! As telas: Frota, app e auditoria. Toda leitura passa pelo `Manager`, que decide o acesso.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{Html, IntoResponse, Redirect, Response};
use hephaestus_api::{
    AppView, AuditEntryView, AuditPage, ControlAction, DesiredState, MetricsRange, ObservedState,
    VerifyReport,
};
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::auth::Session;
use crate::chart::{self, Charts};
use crate::demo;
use crate::error::PanelError;
use crate::state::{Chrome, PanelState};

const AUDIT_PAGE: usize = 50;
/// O export junta páginas do teto do núcleo (200) até este total, para não carregar a trilha inteira.
const EXPORT_PAGE: usize = 200;
const EXPORT_MAX_ENTRIES: usize = 1000;

fn render<T: Template>(page: &T) -> Result<Html<String>, PanelError> {
    page.render().map(Html).map_err(|error| {
        tracing::error!(%error, "falha ao renderizar o template");
        PanelError::Internal
    })
}

const fn state_label(state: ObservedState) -> &'static str {
    match state {
        ObservedState::Running => "Ativa",
        ObservedState::Stopped | ObservedState::Failed => "Parada",
        ObservedState::Transitioning => "Reiniciando",
        _ => "Desconhecida",
    }
}

fn parse_time(iso: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(iso, &Rfc3339).ok()
}

/// `HH:MM` (UTC) de um instante ISO 8601.
fn clock(iso: &str) -> Option<String> {
    parse_time(iso).map(|at| format!("{:02}:{:02}", at.hour(), at.minute()))
}

/// Última coluna da Frota: "3 dias" para o que está ativo há um dia ou mais, senão a hora.
fn since_label(iso: Option<&str>, now: OffsetDateTime) -> String {
    let Some(at) = iso.and_then(parse_time) else {
        return String::new();
    };
    let days = (now - at).whole_days();
    match days {
        0 => clock(iso.unwrap_or_default()).unwrap_or_default(),
        1 => "1 dia".to_string(),
        n if n > 1 => format!("{n} dias"),
        _ => clock(iso.unwrap_or_default()).unwrap_or_default(),
    }
}

struct FleetRow {
    name: String,
    release: String,
    state_label: &'static str,
    pill_class: &'static str,
    /// Falha ou transição: no celular a linha sobe para o topo da lista.
    problem: bool,
    /// Largura da barra de memória, em px; 0 sem leitura.
    bar_px: u32,
    detail: String,
    since: String,
}

/// Um item da linha de resumo da Frota; `strong` ganha a cor de erro.
struct Problem {
    text: String,
    strong: bool,
}

/// A app com problema que ganha o painel de foco.
struct Focus {
    name: String,
    title: String,
    summary: String,
    /// A mesma frase em uma linha só, para o celular.
    summary_short: String,
    failed: bool,
    release: String,
    exit_code: String,
    restarts: String,
    port: u16,
}

struct TrailEntry {
    id: i64,
    at: String,
    text: String,
    failed: bool,
}

/// O friso da auditoria: os últimos registros e o estado da cadeia.
struct Trail {
    caption: String,
    broken: bool,
    /// Onde o meandro se interrompe, em % da largura.
    cut_pct: u32,
    entries: Vec<TrailEntry>,
}

#[derive(Template)]
#[template(path = "fleet.html")]
struct FleetPage {
    chrome: Chrome,
    unreachable: bool,
    total: usize,
    running: usize,
    problems: Vec<Problem>,
    apps: Vec<FleetRow>,
    focus: Option<Focus>,
    trail: Option<Trail>,
}

const TRAIL_ENTRIES: usize = 6;
const UNKNOWN: &str = "indisponível";

const fn pill_class(state: ObservedState) -> &'static str {
    match state {
        ObservedState::Running => "",
        ObservedState::Failed => "pill-err",
        ObservedState::Transitioning => "pill-wait",
        _ => "pill-idle",
    }
}

fn fleet_row(app: &AppView) -> FleetRow {
    let used_mb = app.memory_bytes.map_or(0, |bytes| bytes / (1024 * 1024));
    let detail = match app.observed_state {
        ObservedState::Failed => format!(
            "{} reinícios · exit {}",
            app.restarts
                .map_or_else(|| UNKNOWN.to_string(), |n| n.to_string()),
            app.exit_code
                .map_or_else(|| UNKNOWN.to_string(), |n| n.to_string()),
        ),
        _ => format_memory(app.memory_bytes),
    };
    FleetRow {
        name: app.name.clone(),
        release: app
            .current_release
            .clone()
            .unwrap_or_else(|| "sem release".into()),
        state_label: state_label(app.observed_state),
        pill_class: pill_class(app.observed_state),
        problem: matches!(
            app.observed_state,
            ObservedState::Failed | ObservedState::Transitioning
        ),
        // Escala absoluta do esboço (12 MB = 46 px), com teto de 96 px.
        bar_px: u32::try_from((used_mb * 19 / 5).clamp(u64::from(app.memory_bytes.is_some()), 96))
            .unwrap_or(96),
        detail,
        since: since_label(app.active_since.as_deref(), OffsetDateTime::now_utc()),
    }
}

/// Primeiro app com falha; senão o primeiro que devia rodar e está parado.
fn pick_focus(apps: &[AppView]) -> Option<Focus> {
    let app = apps
        .iter()
        .find(|app| app.observed_state == ObservedState::Failed)
        .or_else(|| {
            apps.iter().find(|app| {
                app.desired_state == DesiredState::Running
                    && app.observed_state == ObservedState::Stopped
            })
        })?;
    let failed = app.observed_state == ObservedState::Failed;
    let release = app
        .current_release
        .clone()
        .unwrap_or_else(|| "sem release".into());
    let at = app.active_since.as_deref().and_then(clock);
    let (summary, summary_short) = if failed {
        let when = at.map_or_else(String::new, |hhmm| format!(" às {hhmm}"));
        let tries = app.restarts.map_or_else(String::new, |n| {
            format!(" e o systemd desistiu depois de {n} tentativas")
        });
        let exit = app
            .exit_code
            .map_or_else(|| UNKNOWN.to_string(), |n| format!("exit {n}"));
        (
            format!("A unidade falhou{when}{tries}. Veja os logs antes de reiniciar."),
            format!(
                "{}Última saída: {exit} · release {release}.",
                app.restarts
                    .map_or_else(String::new, |n| format!("Depois de {n} reinícios. "))
            ),
        )
    } else {
        let text = "Ela devia estar rodando e está parada.".to_string();
        (text.clone(), text)
    };
    Some(Focus {
        name: app.name.clone(),
        title: format!(
            "{} {}",
            app.name,
            if failed { "parou" } else { "está parada" }
        ),
        summary,
        summary_short,
        failed,
        release,
        exit_code: app
            .exit_code
            .map_or_else(|| UNKNOWN.into(), |n| n.to_string()),
        restarts: app
            .restarts
            .map_or_else(|| UNKNOWN.into(), |n| n.to_string()),
        port: app.port,
    })
}

fn problem_labels(apps: &[AppView]) -> Vec<Problem> {
    apps.iter()
        .filter_map(|app| {
            let (text, strong) = match app.observed_state {
                ObservedState::Failed => (format!("{} parada", app.name), true),
                ObservedState::Stopped if app.desired_state == DesiredState::Running => {
                    (format!("{} parada", app.name), true)
                }
                ObservedState::Transitioning => (format!("{} reiniciando", app.name), false),
                _ => return None,
            };
            Some(Problem { text, strong })
        })
        .collect()
}

fn build_trail(entries: Vec<AuditEntryView>, chain: &ChainView) -> Trail {
    let mut entries = entries;
    entries.truncate(TRAIL_ENTRIES);
    entries.reverse();
    let cut_pct = chain
        .first_bad_id
        .and_then(|bad| entries.iter().position(|entry| entry.id == bad))
        .map_or(85, |index| {
            u32::try_from(index * 100 / entries.len().max(1)).unwrap_or(85)
        });
    let caption = if !chain.known {
        "cadeia não verificada".to_string()
    } else if chain.ok {
        format!(
            "meandro contínuo: nenhum elo quebrado em {} registros",
            chain.checked
        )
    } else {
        format!("meandro interrompido: {}", chain.reason)
    };
    Trail {
        caption,
        broken: chain.known && !chain.ok,
        cut_pct,
        entries: entries
            .into_iter()
            .map(|entry| TrailEntry {
                id: entry.id,
                at: entry.at.chars().skip(11).take(5).collect(),
                failed: matches!(entry.outcome.as_str(), "denied" | "rejected")
                    || entry.result.as_deref().is_some_and(|result| result != "ok"),
                text: format!("{} {} · {}", entry.action, entry.object, entry.actor),
            })
            .collect(),
    }
}

pub async fn fleet(
    State(state): State<PanelState>,
    session: Session,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    // Sem systemd a frota ainda abre, com o aviso; qualquer outro erro segue o caminho comum.
    let (apps, unreachable) = if state.demo {
        (demo::apps(), false)
    } else {
        match state
            .blocking({
                let caller = caller.clone();
                move |manager| manager.list_apps(&caller)
            })
            .await
        {
            Ok(apps) => (apps, false),
            Err(PanelError::Unavailable) => (Vec::new(), true),
            Err(error) => return Err(error),
        }
    };
    // Sem `audit.read` o friso some; não é erro da tela.
    let entries = if state.demo {
        Some(demo::audit())
    } else {
        state
            .blocking({
                let caller = caller.clone();
                move |manager| manager.audit_page(&caller, None, TRAIL_ENTRIES)
            })
            .await
            .ok()
            .map(|page| page.entries)
    };
    let trail = match entries {
        Some(entries) => {
            let chain = chain_view(chain_report(&state, &session).await);
            Some(build_trail(entries, &chain))
        }
        None => None,
    };
    render(&FleetPage {
        chrome: state.chrome(&session.info.csrf),
        unreachable,
        total: apps.len(),
        running: apps
            .iter()
            .filter(|app| app.observed_state == ObservedState::Running)
            .count(),
        problems: problem_labels(&apps),
        focus: pick_focus(&apps),
        apps: apps.iter().map(fleet_row).collect(),
        trail,
    })
}

#[derive(Template)]
#[template(path = "app.html")]
struct AppPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    app: AppView,
    state_label: &'static str,
    pill_class: &'static str,
    memory: String,
    restarts: String,
    exit_code: String,
    active_since: String,
    can_start: bool,
    can_stop: bool,
}

fn format_memory(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "indisponível".to_string(), format_memory_bytes)
}

/// Memória em uso com unidade legível: KB abaixo de 1 MB, MB com uma casa abaixo de 10 MB e
/// MB inteiro daí em diante (truncado, sem arredondar para cima).
fn format_memory_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    if bytes < MB {
        return format!("{} KB", bytes / KB);
    }
    if bytes < 10 * MB {
        let tenths = bytes * 10 / MB;
        return format!("{},{} MB", tenths / 10, tenths % 10);
    }
    format!("{} MB", bytes / MB)
}

pub async fn app(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let view = if state.demo {
        demo::app(&name).ok_or(PanelError::NotFound)?
    } else {
        state
            .blocking(move |manager| manager.get_app(&caller, &name))
            .await?
    };
    render(&AppPage {
        chrome: state.chrome(&session.info.csrf),
        name: view.name.clone(),
        tab: "visao",
        state_label: state_label(view.observed_state),
        pill_class: pill_class(view.observed_state),
        memory: format_memory(view.memory_bytes),
        restarts: view
            .restarts
            .map_or_else(|| UNKNOWN.into(), |n| n.to_string()),
        exit_code: view
            .exit_code
            .map_or_else(|| UNKNOWN.into(), |n| n.to_string()),
        active_since: view.active_since.clone().unwrap_or_else(|| UNKNOWN.into()),
        can_start: view.observed_state != ObservedState::Running,
        can_stop: view.observed_state != ObservedState::Stopped,
        app: view,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditParams {
    before_id: Option<i64>,
    #[serde(default)]
    q: Option<String>,
}

#[derive(Template)]
#[template(path = "audit.html")]
struct AuditPageView {
    chrome: Chrome,
    chain: ChainView,
    query: String,
    entries: Vec<AuditEntryView>,
    next_before_id: Option<i64>,
}

/// Resultado da verificação da cadeia, já em texto, para a tela.
pub struct ChainView {
    pub known: bool,
    pub ok: bool,
    pub checked: u64,
    pub first_bad_id: Option<i64>,
    pub reason: &'static str,
}

fn reason_label(reason: Option<&str>) -> &'static str {
    match reason {
        Some("tampered") => "registro alterado",
        Some("broken_link") => "elo quebrado com o registro anterior",
        Some("unchained") => "registro fora da cadeia",
        Some("gap") => "registro faltando",
        Some("truncated") => "registros finais removidos",
        _ => "causa desconhecida",
    }
}

fn chain_view(report: Option<VerifyReport>) -> ChainView {
    report.map_or(
        ChainView {
            known: false,
            ok: false,
            checked: 0,
            first_bad_id: None,
            reason: "",
        },
        |report| ChainView {
            known: true,
            ok: report.ok,
            checked: report.checked,
            first_bad_id: report.first_bad_id,
            reason: reason_label(report.reason.as_deref()),
        },
    )
}

async fn chain_report(state: &PanelState, session: &Session) -> Option<VerifyReport> {
    if state.demo {
        return Some(demo::chain());
    }
    let user = session.info.user.clone();
    if let Some(cached) = state.cached_chain(&user) {
        return Some(cached);
    }
    let caller = session.caller().ok()?;
    // Sem a permissão `audit.verify` (ou com erro) a tela só omite o selo.
    let report = state
        .blocking(move |manager| manager.audit_verify(&caller))
        .await
        .ok()?;
    state.store_chain(&user, report.clone());
    Some(report)
}

fn matches_query(entry: &AuditEntryView, query: &str) -> bool {
    let query = query.to_lowercase();
    [&entry.actor, &entry.action, &entry.object, &entry.outcome]
        .iter()
        .any(|field| field.to_lowercase().contains(&query))
}

pub async fn audit(
    State(state): State<PanelState>,
    session: Session,
    Query(params): Query<AuditParams>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let query = params
        .q
        .map(|text| text.chars().take(100).collect::<String>());
    let page = if state.demo {
        AuditPage {
            entries: demo::audit(),
            next_before_id: None,
        }
    } else {
        state
            .blocking(move |manager| manager.audit_page(&caller, params.before_id, AUDIT_PAGE))
            .await?
    };
    render(&AuditPageView {
        chrome: state.chrome(&session.info.csrf),
        chain: chain_view(chain_report(&state, &session).await),
        entries: match query.as_deref() {
            Some(text) if !text.is_empty() => page
                .entries
                .into_iter()
                .filter(|entry| matches_query(entry, text))
                .collect(),
            _ => page.entries,
        },
        query: query.unwrap_or_default(),
        next_before_id: page.next_before_id,
    })
}

#[derive(Template)]
#[template(path = "audit_entry.html")]
struct AuditEntryPage {
    chrome: Chrome,
    entry: AuditEntryView,
}

pub async fn audit_entry(
    State(state): State<PanelState>,
    session: Session,
    Path(id): Path<i64>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let before = id.checked_add(1).ok_or(PanelError::NotFound)?;
    let page = if state.demo {
        AuditPage {
            entries: demo::audit(),
            next_before_id: None,
        }
    } else {
        state
            .blocking(move |manager| manager.audit_page(&caller, Some(before), 1))
            .await?
    };
    let entry = page
        .entries
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or(PanelError::NotFound)?;
    render(&AuditEntryPage {
        chrome: state.chrome(&session.info.csrf),
        entry,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportParams {
    format: String,
}

/// Evita que uma planilha trate o texto como fórmula.
fn csv_cell(text: &str) -> String {
    let guarded = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_string()
    };
    format!("\"{}\"", guarded.replace('"', "\"\""))
}

fn entries_csv(entries: &[AuditEntryView]) -> String {
    let mut out = String::from("id,quando,quem,acao,objeto,resultado\n");
    for entry in entries {
        out.push_str(&format!(
            "{},{},{},{},{},{}\n",
            entry.id,
            csv_cell(&entry.at),
            csv_cell(&entry.actor),
            csv_cell(&entry.action),
            csv_cell(&entry.object),
            csv_cell(&entry.outcome)
        ));
    }
    out
}

pub async fn audit_export(
    State(state): State<PanelState>,
    session: Session,
    Query(params): Query<ExportParams>,
) -> Result<Response, PanelError> {
    let caller = session.caller()?;
    let entries = if state.demo {
        demo::audit()
    } else {
        state
            .blocking(move |manager| {
                let mut entries = Vec::new();
                let mut before = None;
                while entries.len() < EXPORT_MAX_ENTRIES {
                    let page = manager.audit_page(&caller, before, EXPORT_PAGE)?;
                    entries.extend(page.entries);
                    match page.next_before_id {
                        Some(next) => before = Some(next),
                        None => break,
                    }
                }
                Ok(entries)
            })
            .await?
    };
    let (kind, name, body) = match params.format.as_str() {
        "csv" => (
            "text/csv; charset=utf-8",
            "auditoria.csv",
            entries_csv(&entries),
        ),
        "json" => (
            "application/json",
            "auditoria.json",
            serde_json::to_string_pretty(&entries).map_err(|_| PanelError::Internal)?,
        ),
        _ => return Err(PanelError::Invalid),
    };
    Ok((
        [
            (CONTENT_TYPE, kind.to_string()),
            (
                CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        body,
    )
        .into_response())
}

#[derive(Template)]
#[template(path = "metrics.html")]
struct MetricsPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    range: &'static str,
    charts: Charts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsParams {
    range: Option<String>,
}

pub async fn metrics(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Query(params): Query<MetricsParams>,
) -> Result<Html<String>, PanelError> {
    let range = match params.range.as_deref() {
        None => MetricsRange::Hour,
        Some(text) => MetricsRange::parse(text).ok_or(PanelError::Invalid)?,
    };
    let caller = session.caller()?;
    let (series, limit) = if state.demo {
        let view = demo::app(&name).ok_or(PanelError::NotFound)?;
        (demo::series(&name, range), view.memory_max_mb)
    } else {
        state
            .blocking(move |manager| {
                let view = manager.get_app(&caller, &name)?;
                let series = manager.app_metrics(&caller, &name, range)?;
                Ok((series, view.memory_max_mb))
            })
            .await?
    };
    render(&MetricsPage {
        chrome: state.chrome(&session.info.csrf),
        name: series.app.clone(),
        tab: "metricas",
        range: range.as_str(),
        charts: chart::render(&series, limit.into()),
    })
}

fn parse_action(text: &str) -> Option<ControlAction> {
    match text {
        "start" => Some(ControlAction::Start),
        "stop" => Some(ControlAction::Stop),
        "restart" => Some(ControlAction::Restart),
        _ => None,
    }
}

/// `POST /apps/{name}/{action}`: o `csrf_guard` já exigiu o token; o `Manager` decide o acesso.
pub async fn control(
    State(state): State<PanelState>,
    session: Session,
    Path((name, action)): Path<(String, String)>,
) -> Result<Response, PanelError> {
    let action = parse_action(&action).ok_or(PanelError::NotFound)?;
    if state.demo {
        return Err(PanelError::Demo);
    }
    let caller = session.caller()?;
    let target = name.clone();
    state
        .blocking(move |manager| manager.control_app(&caller, &target, action))
        .await?;
    // htmx segue o `HX-Redirect`; sem htmx, o 303 volta à tela do app.
    let location = format!("/apps/{name}");
    Ok(([("hx-redirect", location.clone())], Redirect::to(&location)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_shown_with_a_fitting_unit_or_marked_unavailable() {
        assert_eq!(format_memory(Some(3 * 1024 * 1024)), "3,0 MB");
        assert_eq!(format_memory(Some(266_240)), "260 KB");
        assert_eq!(format_memory(None), "indisponível");
    }

    #[test]
    fn csv_cells_are_quoted_and_cannot_start_a_formula() {
        assert_eq!(csv_cell("a\"b"), "\"a\"\"b\"");
        assert_eq!(csv_cell("=1+1"), "\"'=1+1\"");
        assert_eq!(csv_cell("panel:ana"), "\"panel:ana\"");
    }

    #[test]
    fn actions_parse_only_the_three_known_names() {
        assert_eq!(parse_action("restart"), Some(ControlAction::Restart));
        assert_eq!(parse_action("delete"), None);
    }

    #[test]
    fn chain_reasons_have_labels() {
        assert_eq!(reason_label(Some("gap")), "registro faltando");
        assert_eq!(reason_label(None), "causa desconhecida");
    }
}
