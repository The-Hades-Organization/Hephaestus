//! As telas: Frota, app e auditoria. Toda leitura passa pelo `Manager`, que decide o acesso.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{Html, IntoResponse, Redirect, Response};
use hephaestus_api::tr;
use hephaestus_api::{
    AppView, AuditEntryView, AuditPage, ControlAction, DesiredState, EventView, MetricsRange,
    ObservedState, VerifyReport,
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
        tracing::error!(%error, "could not render the template");
        PanelError::Internal
    })
}

pub(crate) fn state_label(state: ObservedState) -> &'static str {
    match state {
        ObservedState::Running => tr("Active", "Ativa"),
        ObservedState::Stopped => tr("Stopped", "Parada"),
        ObservedState::Failed => tr("Failed", "Falhou"),
        ObservedState::Transitioning => tr("Restarting", "Reiniciando"),
        _ => tr("Unknown", "Desconhecida"),
    }
}

pub(crate) fn parse_time(iso: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(iso, &Rfc3339).ok()
}

/// `HH:MM` (UTC) de um instante ISO 8601.
fn clock(iso: &str) -> Option<String> {
    parse_time(iso).map(|at| format!("{:02}:{:02}", at.hour(), at.minute()))
}

/// Quando algo começou: "há 3 dias" a partir de um dia inteiro, senão "hoje 13:12".
fn when_label(iso: Option<&str>, now: OffsetDateTime) -> String {
    let Some(at) = iso.and_then(parse_time) else {
        return String::new();
    };
    match (now - at).whole_days() {
        1 => tr("1 day ago", "há 1 dia").to_string(),
        n if n > 1 => tr!("{n} days ago", "há {n} dias"),
        _ => tr!(
            "today {:02}:{:02}",
            "hoje {:02}:{:02}",
            at.hour(),
            at.minute()
        ),
    }
}

/// A linha da Frota usa o mesmo estado e a mesma palavra do selo em todo lugar: o resumo do topo,
/// o filtro e a mensagem da linha saem das mesmas classes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowClass {
    Failed,
    Restarting,
    NearLimit,
    Active,
    Stopped,
}

impl RowClass {
    const fn css(self) -> &'static str {
        match self {
            Self::Failed => "err",
            Self::Restarting => "wait",
            Self::NearLimit => "warn",
            Self::Active => "ok",
            Self::Stopped => "idle",
        }
    }
}

/// Memória acima desta fração do limite põe a app em "perto do limite".
const NEAR_LIMIT_PERCENT: u64 = 60;

struct RowAlert {
    text: String,
    /// Falha: ganha o link para os logs; o resto é só um aviso.
    failed: bool,
}

struct FleetRow {
    name: String,
    release: String,
    release_when: String,
    state_label: &'static str,
    pill_class: &'static str,
    class: &'static str,
    spark: Option<chart::Spark>,
    /// "41 MB" e "de 256"; vazios sem leitura.
    mem_now: String,
    mem_limit: String,
    cpu_now: String,
    health_text: String,
    /// "2/3 saudáveis"; vazio com uma instância só.
    instances: String,
    avail: Option<crate::availability_screens::AvailCell>,
    domain: String,
    alert: Option<RowAlert>,
    last_event: Option<crate::event_screens::EventRow>,
}

/// Um item da linha de resumo da Frota; `strong` ganha a cor de erro e `warn` o sublinhado ondulado.
struct Problem {
    text: String,
    strong: bool,
    warn: bool,
}

/// A app com problema que ganha o painel de foco (só no celular).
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

/// Uma célula da faixa de saúde. `pct` desenha a barra de uso.
struct Cell {
    label: &'static str,
    text: String,
    pct: Option<u32>,
    /// `Some(true)` marca verde, `Some(false)` marca de erro.
    mark: Option<bool>,
}

struct Filter {
    label: &'static str,
    href: &'static str,
    count: usize,
    current: bool,
}

#[derive(Deserialize, Default)]
pub struct FleetQuery {
    /// `filtro`, with the values `problema` and `paradas`, up to 0.2.
    #[serde(alias = "filtro")]
    filter: Option<String>,
}

#[derive(Template)]
#[template(path = "fleet.html")]
struct FleetPage {
    chrome: Chrome,
    unreachable: bool,
    total: usize,
    running: usize,
    problems: Vec<Problem>,
    strip: Vec<Cell>,
    filters: Vec<Filter>,
    apps: Vec<FleetRow>,
    focus: Option<Focus>,
    trail: Option<Trail>,
}

const TRAIL_ENTRIES: usize = 6;
fn unknown() -> &'static str {
    tr("unavailable", "indisponível")
}

pub(crate) const fn pill_class(state: ObservedState) -> &'static str {
    match state {
        ObservedState::Running => "",
        ObservedState::Failed => "pill-err",
        ObservedState::Transitioning => "pill-wait",
        _ => "pill-idle",
    }
}

/// Quantas instâncias estão no ar sobre o total, só quando há mais de uma.
pub(crate) fn instance_summary(app: &AppView) -> String {
    if app.instances.len() < 2 {
        return String::new();
    }
    let running = app
        .instances
        .iter()
        .filter(|instance| instance.observed_state == ObservedState::Running)
        .count();
    tr!(
        "{running}/{} healthy",
        "{running}/{} saudáveis",
        app.instances.len()
    )
}

fn near_limit(app: &AppView) -> bool {
    app.observed_state == ObservedState::Running
        && app.memory_bytes.is_some_and(|bytes| {
            bytes / (1024 * 1024) * 100 >= u64::from(app.memory_max_mb) * NEAR_LIMIT_PERCENT
        })
}

fn row_class(app: &AppView) -> RowClass {
    match app.observed_state {
        ObservedState::Failed => RowClass::Failed,
        ObservedState::Transitioning => RowClass::Restarting,
        ObservedState::Stopped => RowClass::Stopped,
        _ if near_limit(app) => RowClass::NearLimit,
        _ => RowClass::Active,
    }
}

/// Texto sob a tira de health: há quanto tempo está no ar, ou o que aconteceu.
fn health_text(app: &AppView, now: OffsetDateTime) -> String {
    let at = app.active_since.as_deref().and_then(parse_time);
    match app.observed_state {
        ObservedState::Running => at.map_or_else(String::new, |at| {
            crate::host::duration_text(u64::try_from((now - at).whole_seconds()).unwrap_or(0))
        }),
        ObservedState::Failed => app.active_since.as_deref().and_then(clock).map_or_else(
            || tr("crashed", "caiu").to_string(),
            |hhmm| tr!("went down at {hhmm}", "caiu às {hhmm}"),
        ),
        ObservedState::Stopped => at.map_or_else(
            || tr("stopped", "parada").to_string(),
            |at| {
                let seconds = u64::try_from((now - at).whole_seconds()).unwrap_or(0);
                tr!(
                    "stopped for {}",
                    "parada há {}",
                    crate::host::duration_text(seconds)
                )
            },
        ),
        ObservedState::Transitioning => tr("restarting", "reiniciando").to_string(),
        _ => String::new(),
    }
}

fn fleet_row(
    app: &AppView,
    spark: Option<chart::Spark>,
    avail: Option<crate::availability_screens::AvailCell>,
    last_event: Option<&EventView>,
    now: OffsetDateTime,
) -> FleetRow {
    let class = row_class(app);
    let alert = match class {
        RowClass::Failed => Some(RowAlert {
            text: tr!(
                "Exited with code {} after {} restarts.",
                "Saiu com código {} depois de {} reinícios.",
                app.exit_code
                    .map_or_else(|| unknown().to_string(), |n| n.to_string()),
                app.restarts
                    .map_or_else(|| unknown().to_string(), |n| n.to_string()),
            ),
            failed: true,
        }),
        RowClass::NearLimit => app.memory_bytes.map(|bytes| RowAlert {
            text: tr!(
                "Memory at {}% of the limit.",
                "Memória a {}% do limite.",
                (bytes / (1024 * 1024) * 100 + u64::from(app.memory_max_mb) / 2)
                    / u64::from(app.memory_max_mb).max(1)
            ),
            failed: false,
        }),
        _ => None,
    };
    let running = app.observed_state == ObservedState::Running;
    // O valor atual vem da própria leitura da unidade, não da última amostra da série.
    let mem_now = app
        .memory_bytes
        .filter(|_| running || app.observed_state == ObservedState::Transitioning)
        .map(format_memory_bytes)
        .or_else(|| {
            spark
                .as_ref()
                .and_then(|spark| spark.memory_now_mb)
                .filter(|_| running)
                .map(|mb| format!("{mb:.0} MB"))
        })
        .unwrap_or_default();
    let cpu_now = spark
        .as_ref()
        .and_then(|spark| spark.cpu_now)
        .filter(|_| running || app.observed_state == ObservedState::Transitioning)
        .map(|cpu| format!("{cpu:.0}%"))
        .unwrap_or_default();
    FleetRow {
        name: app.name.clone(),
        release: app
            .current_release
            .clone()
            .unwrap_or_else(|| tr("no release", "sem release").into()),
        release_when: when_label(app.active_since.as_deref(), now),
        state_label: state_label(app.observed_state),
        pill_class: pill_class(app.observed_state),
        class: class.css(),
        spark,
        mem_limit: if mem_now.is_empty() {
            String::new()
        } else {
            tr!("of {}", "de {}", app.memory_max_mb)
        },
        mem_now,
        cpu_now,
        health_text: health_text(app, now),
        instances: instance_summary(app),
        avail,
        domain: app.domain.clone().unwrap_or_default(),
        alert,
        last_event: last_event
            .and_then(|event| crate::event_screens::rows(std::slice::from_ref(event)).pop()),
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
        .unwrap_or_else(|| tr("no release", "sem release").into());
    let at = app.active_since.as_deref().and_then(clock);
    let (summary, summary_short) = if failed {
        let when = at.map_or_else(String::new, |hhmm| tr!(" at {hhmm}", " às {hhmm}"));
        let tries = app.restarts.map_or_else(String::new, |n| {
            tr!(
                " and systemd gave up after {n} attempts",
                " e o systemd desistiu depois de {n} tentativas"
            )
        });
        let exit = app
            .exit_code
            .map_or_else(|| unknown().to_string(), |n| format!("exit {n}"));
        (
            tr!(
                "The unit failed{when}{tries}. See the logs before restarting.",
                "A unidade falhou{when}{tries}. Veja os logs antes de reiniciar."
            ),
            tr!(
                "{}Last exit: {exit} · release {release}.",
                "{}Última saída: {exit} · release {release}.",
                app.restarts.map_or_else(String::new, |n| tr!(
                    "After {n} restarts. ",
                    "Depois de {n} reinícios. "
                ))
            ),
        )
    } else {
        let text = tr(
            "It should be running and it is stopped.",
            "Ela devia estar rodando e está parada.",
        )
        .to_string();
        (text.clone(), text)
    };
    Some(Focus {
        name: app.name.clone(),
        title: format!(
            "{} {}",
            app.name,
            if failed {
                tr("failed", "falhou")
            } else {
                tr("is stopped", "está parada")
            }
        ),
        summary,
        summary_short,
        failed,
        release,
        exit_code: app
            .exit_code
            .map_or_else(|| unknown().into(), |n| n.to_string()),
        restarts: app
            .restarts
            .map_or_else(|| unknown().into(), |n| n.to_string()),
        port: app.port,
    })
}

/// O resumo do topo conta com as mesmas classes e palavras do selo de cada linha.
fn problem_labels(classes: &[RowClass]) -> Vec<Problem> {
    let count = |wanted: RowClass| classes.iter().filter(|class| **class == wanted).count();
    let mut out = Vec::new();
    let failed = count(RowClass::Failed);
    if failed > 0 {
        let word = if failed == 1 {
            tr("failed", "falhou")
        } else {
            tr("failed", "falharam")
        };
        out.push(Problem {
            text: format!("{failed} {word}"),
            strong: true,
            warn: false,
        });
    }
    let restarting = count(RowClass::Restarting);
    if restarting > 0 {
        out.push(Problem {
            text: tr!("{restarting} restarting", "{restarting} reiniciando"),
            strong: false,
            warn: false,
        });
    }
    let stopped = count(RowClass::Stopped);
    if stopped > 0 {
        let word = if stopped == 1 {
            tr("stopped", "parada")
        } else {
            tr("stopped", "paradas")
        };
        out.push(Problem {
            text: format!("{stopped} {word}"),
            strong: false,
            warn: false,
        });
    }
    let near = count(RowClass::NearLimit);
    if near > 0 {
        out.push(Problem {
            text: tr!("{near} near the limit", "{near} perto do limite"),
            strong: false,
            warn: true,
        });
    }
    out
}

/// `4,5 de 15,7 GB` a partir de MB.
fn gb_pair(used_mb: u64, total_mb: u64) -> String {
    let gb = |mb: u64| crate::decimal(format!("{:.1}", mb as f64 / 1024.0));
    tr!("{} of {} GB", "{} de {} GB", gb(used_mb), gb(total_mb))
}

fn percent(used: u64, total: u64) -> u32 {
    u32::try_from(used * 100 / total.max(1))
        .unwrap_or(100)
        .min(100)
}

/// A faixa de saúde do host e do Hephaestus: tudo lido na hora, e o que não der para ler some.
fn health_strip(
    host: Option<&crate::host::HostInfo>,
    services: Option<&[(&'static str, ObservedState)]>,
    chain: &ChainView,
) -> Vec<Cell> {
    let mut cells = Vec::new();
    if let Some(host) = host {
        let uptime = crate::host::uptime_secs()
            .map(|secs| tr!(" · up {}", " · {} ligado", crate::host::duration_text(secs)))
            .unwrap_or_default();
        cells.push(Cell {
            label: "Host",
            text: format!("{}{uptime}", host.name),
            pct: None,
            mark: None,
        });
        if let Some((used, total)) = host.ram_mb {
            cells.push(Cell {
                label: tr("Memory", "Memória"),
                text: gb_pair(used, total),
                pct: Some(percent(used, total)),
                mark: None,
            });
        }
        if let Some((used, total)) = host.disk_gb {
            cells.push(Cell {
                label: tr("Disk", "Disco"),
                text: tr!("{used} of {total} GB", "{used} de {total} GB"),
                pct: Some(percent(used, total)),
                mark: None,
            });
        }
        let rss = crate::host::own_rss_mb().map_or_else(String::new, |mb| format!(" · {mb} MB"));
        cells.push(Cell {
            label: "Daemon",
            text: format!("v{}{rss} · ok", env!("CARGO_PKG_VERSION")),
            pct: None,
            mark: None,
        });
    }
    if let Some(services) = services {
        let word = |state: ObservedState| match state {
            ObservedState::Running => tr("active", "ativo"),
            ObservedState::Unknown => tr("not installed", "não instalado"),
            ObservedState::Failed => tr("failed", "falhou"),
            _ => tr("stopped", "parado"),
        };
        let all_up = services
            .iter()
            .all(|(_, state)| *state == ObservedState::Running);
        cells.push(Cell {
            label: "Caddy · Postgres",
            text: services
                .iter()
                .map(|(_, state)| word(*state))
                .collect::<Vec<_>>()
                .join(" · "),
            pct: None,
            mark: Some(all_up),
        });
    }
    if chain.known {
        cells.push(Cell {
            label: tr("Chain", "Cadeia"),
            text: if chain.ok {
                tr!(
                    "intact · {} records",
                    "íntegra · {} registros",
                    chain.checked
                )
            } else {
                tr!("broken · {}", "quebrada · {}", chain.reason)
            },
            pct: None,
            mark: Some(chain.ok),
        });
    }
    cells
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
        tr("chain not verified", "cadeia não verificada").to_string()
    } else if chain.ok {
        tr!(
            "unbroken meander: no broken link in {} records",
            "meandro contínuo: nenhum elo quebrado em {} registros",
            chain.checked
        )
    } else {
        tr!(
            "broken meander: {}",
            "meandro interrompido: {}",
            chain.reason
        )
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
    Query(query): Query<FleetQuery>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    // Sem systemd a frota ainda abre, com o aviso; qualquer outro erro segue o caminho comum.
    let (apps, unreachable) = if state.demo {
        (demo::apps(), false)
    } else {
        match state
            .read(&session, {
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
    // Sparklines: uma chamada para todas as apps; sem elas a Frota abre igual, com "sem dados".
    let summary = if state.demo {
        Some(
            demo::apps()
                .iter()
                .map(|app| demo::series(&app.name, MetricsRange::Day))
                .collect::<Vec<_>>(),
        )
    } else {
        state
            .read(&session, {
                let caller = caller.clone();
                move |manager| manager.metrics_summary(&caller)
            })
            .await
            .ok()
            .map(|summary| summary.apps)
    };
    let mut sparks: std::collections::HashMap<String, chart::Spark> = summary
        .into_iter()
        .flatten()
        .filter_map(|series| {
            let limit = apps
                .iter()
                .find(|app| app.name == series.app)?
                .memory_max_mb;
            Some((series.app.clone(), chart::spark(&series, limit.into())?))
        })
        .collect();
    // Disponibilidade: uma chamada para todas as apps; sem ela a célula some e o resto abre igual.
    let availability = if state.demo {
        Some(demo::availability_summary())
    } else {
        state
            .read(&session, {
                let caller = caller.clone();
                move |manager| manager.availability_summary(&caller)
            })
            .await
            .ok()
            .map(|summary| summary.apps)
    };
    let mut cells: std::collections::HashMap<String, crate::availability_screens::AvailCell> =
        availability
            .into_iter()
            .flatten()
            .map(|row| {
                (
                    row.app,
                    crate::availability_screens::cell(row.state, &row.availability),
                )
            })
            .collect();
    // Sem `audit.read` o friso some; não é erro da tela.
    let entries = if state.demo {
        Some(demo::audit())
    } else {
        state
            .read(&session, {
                let caller = caller.clone();
                move |manager| manager.audit_page(&caller, None, TRAIL_ENTRIES)
            })
            .await
            .ok()
            .map(|page| page.entries)
    };
    let chain = chain_view(chain_report(&state, &session).await);
    let trail = entries.map(|entries| build_trail(entries, &chain));
    // Caddy e Postgres pelo systemd; sem permissão ou sem systemd a célula some.
    let services = if state.demo {
        Some(vec![
            ("Caddy", ObservedState::Running),
            ("Postgres", ObservedState::Running),
        ])
    } else {
        state
            .read(&session, {
                let caller = caller.clone();
                move |manager| manager.host_services(&caller)
            })
            .await
            .ok()
    };
    let mut last_events = crate::event_screens::fleet_summary(&state, &session).await;
    // Host, memória e disco são deste host: com um par selecionado a faixa leva só o que veio dele.
    let local_host = session
        .info
        .host
        .is_none()
        .then(crate::host::HostInfo::read);
    let strip = health_strip(local_host.as_ref(), services.as_deref(), &chain);
    let now = OffsetDateTime::now_utc();
    let classes: Vec<RowClass> = apps.iter().map(row_class).collect();
    let is_problem = |class: RowClass| matches!(class, RowClass::Failed | RowClass::Restarting);
    let wanted = match query.filter.as_deref() {
        Some("problem" | "problema") => "problem",
        Some("stopped" | "paradas") => "stopped",
        _ => "",
    };
    let filters = [
        (tr("All", "Todas"), "/", "", classes.len()),
        (
            tr("With a problem", "Com problema"),
            "/?filter=problem",
            "problem",
            classes.iter().filter(|class| is_problem(**class)).count(),
        ),
        (
            tr("Stopped", "Paradas"),
            "/?filter=stopped",
            "stopped",
            classes
                .iter()
                .filter(|class| **class == RowClass::Stopped)
                .count(),
        ),
    ]
    .map(|(label, href, key, count)| Filter {
        label,
        href,
        count,
        current: key == wanted,
    });
    // Ordem: falha, reiniciando, perto do limite, ativas, paradas (estável dentro de cada grupo).
    let mut ordered: Vec<(RowClass, &AppView)> = classes.iter().copied().zip(apps.iter()).collect();
    ordered.sort_by_key(|(class, _)| match class {
        RowClass::Failed => 0,
        RowClass::Restarting => 1,
        RowClass::NearLimit => 2,
        RowClass::Active => 3,
        RowClass::Stopped => 4,
    });
    let rows = ordered
        .into_iter()
        .filter(|(class, _)| match wanted {
            "problem" => is_problem(*class),
            "stopped" => *class == RowClass::Stopped,
            _ => true,
        })
        .map(|(_, app)| {
            fleet_row(
                app,
                sparks.remove(&app.name),
                cells.remove(&app.name),
                last_events.remove(&app.name).as_ref(),
                now,
            )
        })
        .collect();
    render(&FleetPage {
        chrome: state.chrome(&session.info),
        unreachable,
        total: apps.len(),
        running: apps
            .iter()
            .filter(|app| app.observed_state == ObservedState::Running)
            .count(),
        problems: problem_labels(&classes),
        strip,
        filters: filters.into(),
        focus: pick_focus(&apps),
        apps: rows,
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
    instances_summary: String,
    instance_rows: Vec<InstanceRow>,
    events: Vec<crate::event_screens::EventRow>,
    header_hosts: Vec<HeaderHost>,
    /// Estratégia de deploy; `None` em host remoto (a escolha vive no banco do daemon local).
    strategy: Option<StrategyPanel>,
    /// Opções de deploy guardadas por app; `None` em host remoto e na demonstração.
    options: Option<OptionsPanel>,
}

/// Estado do formulário de opções de deploy (`health_url`, `drain_secs`, fonte GitHub).
struct OptionsPanel {
    health_url: String,
    health_source: &'static str,
    drain_secs: String,
    drain_source: &'static str,
    github_repo: String,
    github_asset_pattern: String,
    github_checksums_name: String,
    github_source: &'static str,
}

/// Estado do seletor de estratégia de deploy.
struct StrategyPanel {
    /// Estratégia que vale hoje e o motivo, quando difere da escolhida.
    fallback: Option<String>,
    current: &'static str,
    source: &'static str,
    chosen: &'static str,
}

/// Cabeçalhos de resposta de um domínio da app, para a seção "Domínio e aliases".
struct HeaderHost {
    host: String,
    rules: Vec<HeaderRule>,
}

struct HeaderRule {
    name: String,
    /// `None`: o cabeçalho é removido da resposta do app.
    value: Option<String>,
    /// Stored by an earlier version and no longer applied.
    ignored: bool,
}

/// Uma linha da tabela de instâncias da tela do app.
struct InstanceRow {
    index: u8,
    port: u16,
    state_label: &'static str,
    pill_class: &'static str,
    memory: String,
    restarts: String,
}

fn instance_rows(app: &AppView) -> Vec<InstanceRow> {
    if app.instances.len() < 2 {
        return Vec::new();
    }
    app.instances
        .iter()
        .map(|instance| InstanceRow {
            index: instance.index,
            port: instance.port,
            state_label: state_label(instance.observed_state),
            pill_class: pill_class(instance.observed_state),
            memory: format_memory(instance.memory_bytes),
            restarts: instance
                .restarts
                .map_or_else(|| unknown().into(), |n| n.to_string()),
        })
        .collect()
}

fn format_memory(bytes: Option<u64>) -> String {
    bytes.map_or_else(
        || tr("unavailable", "indisponível").to_string(),
        format_memory_bytes,
    )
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
        return tr!("{}.{} MB", "{},{} MB", tenths / 10, tenths % 10);
    }
    format!("{} MB", bytes / MB)
}

/// Um grupo por domínio da app (principal e aliases), com as regras gravadas. Em host remoto a
/// seção fica de fora: as regras vivem no banco do daemon local.
async fn header_hosts(
    state: &PanelState,
    session: &Session,
    app: &AppView,
) -> Result<Vec<HeaderHost>, PanelError> {
    let hosts: Vec<String> = app.domain.iter().chain(&app.aliases).cloned().collect();
    if hosts.is_empty() || session.info.host.is_some() {
        return Ok(Vec::new());
    }
    let list = if state.demo {
        demo::headers(&app.name)
    } else {
        let caller = session.caller()?;
        let name = app.name.clone();
        state
            .blocking(move |manager| manager.list_headers(&caller, &name))
            .await?
    };
    Ok(hosts
        .into_iter()
        .map(|host| HeaderHost {
            rules: list
                .headers
                .iter()
                .filter(|header| header.host == host)
                .map(|header| HeaderRule {
                    name: header.name.clone(),
                    value: header.value.clone(),
                    ignored: header.is_ignored(),
                })
                .collect(),
            host,
        })
        .collect())
}

/// Estratégia de deploy do app para a seção "Deploy"; em host remoto fica de fora.
async fn strategy_panel(
    state: &PanelState,
    session: &Session,
    name: &str,
) -> Result<Option<StrategyPanel>, PanelError> {
    if session.info.host.is_some() {
        return Ok(None);
    }
    let view = if state.demo {
        hephaestus_api::DeployStrategyView {
            strategy: hephaestus_api::DeployStrategy::BlueGreen,
            source: hephaestus_api::StrategySource::Default,
            effective: Some(if name == "bot-avisos" {
                hephaestus_api::DeployStrategy::Restart
            } else {
                hephaestus_api::DeployStrategy::BlueGreen
            }),
            reason: (name == "bot-avisos")
                .then(|| tr("the app has no health_url", "o app não tem health_url").to_string()),
        }
    } else {
        let caller = session.caller()?;
        let name = name.to_string();
        state
            .blocking(move |manager| manager.deploy_strategy(&caller, &name))
            .await?
    };
    let source = match view.source {
        hephaestus_api::StrategySource::Chosen => tr("chosen here", "escolhida aqui"),
        hephaestus_api::StrategySource::Config => {
            tr("from the configuration file", "do arquivo de configuração")
        }
        _ => tr("default", "padrão"),
    };
    let fallback = view
        .effective
        .filter(|effective| *effective != view.strategy)
        .map(|effective| {
            tr!(
                "In effect today: {}, because {}.",
                "Vale hoje: {}, porque {}.",
                effective.as_str(),
                view.reason
                    .as_deref()
                    .unwrap_or(tr("one condition does not hold", "uma condição não vale"))
            )
        });
    Ok(Some(StrategyPanel {
        fallback,
        current: view.strategy.as_str(),
        source,
        chosen: if view.source == hephaestus_api::StrategySource::Chosen {
            view.strategy.as_str()
        } else {
            "default"
        },
    }))
}

fn source_label(source: hephaestus_api::StrategySource) -> &'static str {
    match source {
        hephaestus_api::StrategySource::Chosen => tr("chosen here", "escolhida aqui"),
        hephaestus_api::StrategySource::Config => {
            tr("from the configuration file", "do arquivo de configuração")
        }
        _ => tr("default", "padrão"),
    }
}

/// Opções de deploy do app; em host remoto e na demonstração ficam de fora.
async fn options_panel(
    state: &PanelState,
    session: &Session,
    name: &str,
) -> Result<Option<OptionsPanel>, PanelError> {
    if session.info.host.is_some() || state.demo {
        return Ok(None);
    }
    let caller = session.caller()?;
    let name = name.to_string();
    let view = state
        .blocking(move |manager| manager.deploy_options(&caller, &name))
        .await?;
    let (github_repo, github_asset_pattern, github_checksums_name) = match view.github.value {
        Some(github) => (
            github.repo,
            github.asset_pattern,
            github.checksums_name.unwrap_or_default(),
        ),
        None => Default::default(),
    };
    Ok(Some(OptionsPanel {
        health_url: view.health_url.value.unwrap_or_default(),
        health_source: source_label(view.health_url.source),
        drain_secs: view
            .drain_secs
            .value
            .map_or_else(String::new, |secs| secs.to_string()),
        drain_source: source_label(view.drain_secs.source),
        github_repo,
        github_asset_pattern,
        github_checksums_name,
        github_source: source_label(view.github.source),
    }))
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
            .read(&session, move |manager| manager.get_app(&caller, &name))
            .await?
    };
    let events = crate::event_screens::rows(
        &crate::event_screens::recent_events(&state, &session, &view.name).await,
    );
    let header_hosts = header_hosts(&state, &session, &view).await?;
    let strategy = strategy_panel(&state, &session, &view.name).await?;
    let options = options_panel(&state, &session, &view.name).await?;
    render(&AppPage {
        chrome: state.chrome(&session.info),
        name: view.name.clone(),
        tab: "overview",
        state_label: state_label(view.observed_state),
        pill_class: pill_class(view.observed_state),
        memory: format_memory(view.memory_bytes),
        restarts: view
            .restarts
            .map_or_else(|| unknown().into(), |n| n.to_string()),
        exit_code: view
            .exit_code
            .map_or_else(|| unknown().into(), |n| n.to_string()),
        active_since: view
            .active_since
            .as_deref()
            .map_or_else(|| unknown().into(), crate::global_screens::when_text),
        can_start: view.observed_state != ObservedState::Running,
        can_stop: view.observed_state != ObservedState::Stopped,
        instances_summary: instance_summary(&view),
        instance_rows: instance_rows(&view),
        events,
        header_hosts,
        strategy,
        options,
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
        Some("tampered") => tr("altered record", "registro alterado"),
        Some("broken_link") => tr(
            "broken link with the previous record",
            "elo quebrado com o registro anterior",
        ),
        Some("unchained") => tr("record outside the chain", "registro fora da cadeia"),
        Some("gap") => tr("missing record", "registro faltando"),
        Some("truncated") => tr("last records removed", "registros finais removidos"),
        _ => tr("unknown cause", "causa desconhecida"),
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
        .read(session, move |manager| manager.audit_verify(&caller))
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
            .read(&session, move |manager| {
                manager.audit_page(&caller, params.before_id, AUDIT_PAGE)
            })
            .await?
    };
    render(&AuditPageView {
        chrome: state.chrome(&session.info),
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
            .read(&session, move |manager| {
                manager.audit_page(&caller, Some(before), 1)
            })
            .await?
    };
    let entry = page
        .entries
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or(PanelError::NotFound)?;
    render(&AuditEntryPage {
        chrome: state.chrome(&session.info),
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
    // An exported format: the same in every language.
    let mut out = String::from("id,when,who,action,object,result\n");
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
            .read(&session, move |manager| {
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
            "audit.csv",
            entries_csv(&entries),
        ),
        "json" => (
            "application/json",
            "audit.json",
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
    events: chart::EventStrip,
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
            .read(&session, move |manager| {
                let view = manager.get_app(&caller, &name)?;
                let series = manager.app_metrics(&caller, &name, range)?;
                Ok((series, view.memory_max_mb))
            })
            .await?
    };
    let window = range.duration_secs();
    let events = crate::event_screens::strip(
        &crate::event_screens::window_events(&state, &session, &series.app, window).await,
        window,
    );
    render(&MetricsPage {
        chrome: state.chrome(&session.info),
        name: series.app.clone(),
        tab: "metrics",
        range: range.as_str(),
        charts: chart::render(&series, limit.into()),
        events,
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
        .read(&session, move |manager| {
            manager.control_app(&caller, &target, action)
        })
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
        assert_eq!(format_memory(Some(3 * 1024 * 1024)), "3.0 MB");
        assert_eq!(format_memory(Some(266_240)), "260 KB");
        assert_eq!(format_memory(None), "unavailable");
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
        assert_eq!(reason_label(Some("gap")), "missing record");
        assert_eq!(reason_label(None), "unknown cause");
    }

    fn app_with(states: &[ObservedState]) -> AppView {
        let mut app = demo::apps().remove(0);
        app.instances = states
            .iter()
            .enumerate()
            .map(|(index, state)| hephaestus_api::InstanceView {
                index: index as u8,
                port: 20_000 + index as u16,
                observed_state: *state,
                memory_bytes: None,
                cpu_usage_usec: None,
                restarts: None,
            })
            .collect();
        app
    }

    #[test]
    fn instance_summary_counts_running_over_total() {
        let app = app_with(&[
            ObservedState::Running,
            ObservedState::Running,
            ObservedState::Failed,
        ]);
        assert_eq!(instance_summary(&app), "2/3 healthy");
    }

    #[test]
    fn instance_summary_is_empty_for_a_single_instance() {
        assert_eq!(instance_summary(&app_with(&[ObservedState::Running])), "");
        assert_eq!(instance_summary(&app_with(&[])), "");
    }

    #[test]
    fn instance_rows_appear_only_with_several_instances() {
        assert!(instance_rows(&app_with(&[ObservedState::Running])).is_empty());
        let rows = instance_rows(&app_with(&[ObservedState::Running, ObservedState::Stopped]));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].state_label, state_label(ObservedState::Stopped));
    }
}
