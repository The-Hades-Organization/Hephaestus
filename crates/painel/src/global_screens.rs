//! The global screens: Databases, Access and System. Every read goes through the `Manager`, which
//! decides access; what the caller cannot see is left out of the screen or becomes the "no
//! permission" state, never a bare error.

use askama::Template;
use axum::extract::{Query, State};
use axum::response::Html;
use hephaestus_api::tr;
use hephaestus_api::{
    BackupView, DaemonStatus, DatabaseView, EffectView, GrantList, GrantSubject, MetricsRange,
    ObservedState, WhoAmI,
};
use hephaestus_core::CoreError;
use time::OffsetDateTime;

use crate::auth::Session;
use crate::chart;
use crate::demo;
use crate::error::PanelError;
use crate::host::{self, HostInfo};
use crate::state::{Chrome, PanelState};

fn render<T: Template>(page: &T) -> Result<Html<String>, PanelError> {
    page.render().map(Html).map_err(|error| {
        tracing::error!(%error, "could not render the template");
        PanelError::Internal
    })
}

/// Readable size in KB, MB or GB.
pub fn size_text(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    match bytes {
        b if b >= GB => crate::decimal(format!("{:.1} GB", b as f64 / GB as f64)),
        b if b >= MB => format!("{} MB", b / MB),
        b => format!("{} KB", b / KB),
    }
}

/// "7 h ago", "2 days ago" or "now" from an ISO 8601 time in UTC.
fn ago(iso: &str, now: OffsetDateTime) -> String {
    let Some(at) = crate::screens::parse_time(iso) else {
        return String::new();
    };
    let elapsed = now - at;
    match (elapsed.whole_days(), elapsed.whole_hours()) {
        (days, _) if days >= 1 => tr!(
            "{days} day{} ago",
            "há {days} dia{}",
            if days == 1 { "" } else { "s" }
        ),
        (_, hours) if hours >= 1 => tr!("{hours} h ago", "há {hours} h"),
        _ => tr("now", "agora").to_string(),
    }
}

/// "2026-11-23 04:12 UTC" (day first in Portuguese) from an ISO 8601 time; the original text if it
/// cannot be parsed.
pub fn when_text(iso: &str) -> String {
    crate::screens::parse_time(iso).map_or_else(
        || iso.to_string(),
        |at| {
            let (year, month, day) = (at.year(), u8::from(at.month()), at.day());
            let (hour, minute) = (at.hour(), at.minute());
            tr!(
                "{year}-{month:02}-{day:02} {hour:02}:{minute:02} UTC",
                "{day:02}/{month:02}/{year} {hour:02}:{minute:02} UTC"
            )
        },
    )
}

// ---- databases ----

struct BankRow {
    app: String,
    database: String,
    size: String,
    backup: String,
    /// No backup, or the last one is more than a day and a half old: the row asks for attention.
    stale: bool,
}

#[derive(Template)]
#[template(path = "banks.html")]
struct BanksPage {
    chrome: Chrome,
    rows: Option<Vec<BankRow>>,
}

/// Longer than this without a scheduled backup is a sign that the scheduler stopped.
const BACKUP_STALE_HOURS: i64 = 36;

fn bank_row(app: String, view: &DatabaseView, now: OffsetDateTime) -> BankRow {
    let backup = view.last_backup.as_ref();
    let stale = backup.is_none_or(|backup: &BackupView| {
        crate::screens::parse_time(&backup.created_at)
            .is_none_or(|at| (now - at).whole_hours() >= BACKUP_STALE_HOURS)
    });
    BankRow {
        app,
        database: view.name.clone(),
        size: size_text(view.size_bytes),
        backup: backup.map_or_else(
            || tr("no backups", "nenhum backup").to_string(),
            |backup| {
                format!(
                    "{} · {}",
                    ago(&backup.created_at, now),
                    size_text(backup.size_bytes)
                )
            },
        ),
        stale,
    }
}

/// The databases of all the apps that the caller can read. `None` when managed Postgres
/// is not available on this host.
pub async fn banks(
    State(state): State<PanelState>,
    session: Session,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let found: Option<Vec<(String, DatabaseView)>> = if state.demo {
        Some(demo::databases())
    } else {
        state
            .read(&session, move |backend| {
                let mut found = Vec::new();
                for app in backend.list_apps(&caller)? {
                    match backend.get_database(&caller, &app.name) {
                        Ok(view) => found.push((app.name, view)),
                        // App without a database yet: not in the list.
                        Err(CoreError::NotFound) => {}
                        Err(CoreError::Unavailable(_) | CoreError::Conflict(_)) => return Ok(None),
                        Err(error) => return Err(error),
                    }
                }
                Ok(Some(found))
            })
            .await?
    };
    let now = OffsetDateTime::now_utc();
    render(&BanksPage {
        chrome: state.chrome(&session.info),
        rows: found.map(|found| {
            found
                .into_iter()
                .map(|(app, view)| bank_row(app, &view, now))
                .collect()
        }),
    })
}

// ---- access ----

struct GrantRow {
    subject: String,
    permission: String,
    target: String,
    allow: bool,
}

struct Assignment {
    subject: String,
    role: String,
}

#[derive(Template)]
#[template(path = "access.html")]
struct AccessPage {
    chrome: Chrome,
    actor: String,
    interface: String,
    roles: String,
    /// `None`: the user does not have `grants.read`.
    grants: Option<Vec<GrantRow>>,
    assignments: Vec<Assignment>,
}

fn grant_rows(list: GrantList) -> (Vec<GrantRow>, Vec<Assignment>) {
    let grants = list
        .grants
        .into_iter()
        .map(|grant| GrantRow {
            subject: match grant.subject {
                GrantSubject::User { id } => id,
                GrantSubject::Role { id } => tr!("role {id}", "papel {id}"),
                GrantSubject::Any => tr("any actor", "qualquer ator").to_string(),
            },
            permission: grant.permission,
            target: match grant.target.id {
                Some(id) => format!("{} {id}", grant.target.kind),
                None => grant.target.kind,
            },
            allow: grant.effect == EffectView::Allow,
        })
        .collect();
    let assignments = list
        .assignments
        .into_iter()
        .map(|assignment| Assignment {
            subject: assignment.subject,
            role: assignment.role,
        })
        .collect();
    (grants, assignments)
}

pub async fn access(
    State(state): State<PanelState>,
    session: Session,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let (who, list): (WhoAmI, Option<GrantList>) = if state.demo {
        (demo::whoami(), Some(demo::grants()))
    } else {
        state
            .blocking(move |manager| {
                let who = manager.whoami(&caller)?;
                // Without `grants.read` the list is left out; the rest of the screen stays.
                let list = match manager.list_grants(&caller) {
                    Ok(list) => Some(list),
                    Err(CoreError::Forbidden) => None,
                    Err(error) => return Err(error),
                };
                Ok((who, list))
            })
            .await?
    };
    let (grants, assignments) = match list {
        Some(list) => {
            let (grants, assignments) = grant_rows(list);
            (Some(grants), assignments)
        }
        None => (None, Vec::new()),
    };
    render(&AccessPage {
        chrome: state.chrome(&session.info),
        actor: who.actor,
        interface: who.interface,
        roles: who.roles.join(", "),
        grants,
        assignments,
    })
}

// ---- system ----

struct Fact {
    label: &'static str,
    value: String,
    /// `Some(true)` ok, `Some(false)` problem, `None` neutral.
    mark: Option<bool>,
}

#[derive(Template)]
#[template(path = "system.html")]
struct SystemPage {
    chrome: Chrome,
    host: Vec<Fact>,
    daemon: Vec<Fact>,
    services: Vec<Fact>,
    /// The daemon's series only exists with `system.read`.
    charts: Option<chart::Charts>,
    range: &'static str,
    /// The memory peak went over 80% of `MemoryMax`.
    peak_warning: bool,
    peak_text: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemParams {
    range: Option<String>,
}

fn pct(ratio: f64) -> String {
    format!("{:.0}%", ratio * 100.0)
}

/// The daemon's facts from its own sampler, in place of the two that the panel used to read by
/// itself.
fn daemon_facts(status: &DaemonStatus) -> Vec<Fact> {
    let mut facts = vec![
        Fact {
            label: tr("Version", "Versão"),
            value: format!("v{}", status.version),
            mark: Some(true),
        },
        Fact {
            label: tr("Up for", "No ar há"),
            value: host::duration_text(status.uptime_secs),
            mark: None,
        },
    ];
    if let Some(current) = &status.current {
        if let Some(rss) = current.rss_bytes {
            facts.push(Fact {
                label: tr("Process memory", "Memória do processo"),
                value: size_text(rss),
                mark: None,
            });
        }
        if let Some(cpu) = current.cpu_percent {
            facts.push(Fact {
                label: "CPU",
                value: crate::decimal(format!("{cpu:.1}%")),
                mark: None,
            });
        }
        if let (Some(threads), Some(fds)) = (current.threads, current.open_fds) {
            facts.push(Fact {
                label: tr("Threads · descriptors", "Threads · descritores"),
                value: format!("{threads} · {fds}"),
                mark: None,
            });
        }
        if let Some(db) = current.db_bytes {
            facts.push(Fact {
                label: tr("Database", "Banco"),
                value: size_text(db),
                mark: None,
            });
        }
        if let Some(entries) = current.audit_entries {
            facts.push(Fact {
                label: tr("Trail", "Trilha"),
                value: tr!("{entries} records", "{entries} registros"),
                mark: None,
            });
        }
    }
    facts
}

fn peak_text(status: &DaemonStatus) -> String {
    match (status.memory_peak_bytes, status.memory_limit_bytes) {
        (Some(peak), Some(limit)) => tr!(
            "{} of {} ({})",
            "{} de {} ({})",
            size_text(peak),
            size_text(limit),
            pct(status.peak_ratio.unwrap_or_default())
        ),
        (Some(peak), None) => tr!("{} (no limit)", "{} (sem teto)", size_text(peak)),
        _ => String::new(),
    }
}

/// Host load over 1, 5 and 15 minutes (`/proc/loadavg`).
fn load_text() -> Option<String> {
    let text = std::fs::read_to_string("/proc/loadavg").ok()?;
    let mut parts = text.split_whitespace();
    let (one, five, fifteen) = (parts.next()?, parts.next()?, parts.next()?);
    Some(crate::decimal(format!("{one} · {five} · {fifteen}")))
}

fn service_word(state: ObservedState) -> (&'static str, Option<bool>) {
    match state {
        ObservedState::Running => (tr("active", "ativo"), Some(true)),
        ObservedState::Unknown => (tr("not installed", "não instalado"), None),
        ObservedState::Failed => (tr("failed", "falhou"), Some(false)),
        _ => (tr("stopped", "parado"), Some(false)),
    }
}

pub async fn system(
    State(state): State<PanelState>,
    session: Session,
    Query(params): Query<SystemParams>,
) -> Result<Html<String>, PanelError> {
    let range = match params.range.as_deref() {
        None => MetricsRange::Hour,
        Some(text) => MetricsRange::parse(text).ok_or(PanelError::Invalid)?,
    };
    let caller = session.caller()?;
    let daemon_caller = caller.clone();
    let info = HostInfo::read();
    let mut host = vec![Fact {
        label: tr("Name", "Nome"),
        value: info.name.clone(),
        mark: None,
    }];
    if let Some(secs) = host::uptime_secs() {
        host.push(Fact {
            label: tr("On for", "Ligado há"),
            value: host::duration_text(secs),
            mark: None,
        });
    }
    if let Some(load) = load_text() {
        host.push(Fact {
            label: tr("Load (1 · 5 · 15 min)", "Carga (1 · 5 · 15 min)"),
            value: load,
            mark: None,
        });
    }
    if let Some((used, total)) = info.ram_mb {
        host.push(Fact {
            label: tr("Memory", "Memória"),
            value: tr!("{used} of {total} MB", "{used} de {total} MB"),
            mark: None,
        });
    }
    if let Some((used, total)) = info.disk_gb {
        host.push(Fact {
            label: tr("Disk", "Disco"),
            value: tr!("{used} of {total} GB", "{used} de {total} GB"),
            mark: None,
        });
    }
    let mut daemon = vec![Fact {
        label: tr("Version", "Versão"),
        value: format!("v{}", env!("CARGO_PKG_VERSION")),
        mark: Some(true),
    }];
    if let Some(mb) = host::own_rss_mb() {
        daemon.push(Fact {
            label: tr("Daemon memory", "Memória do daemon"),
            value: format!("{mb} MB"),
            mark: None,
        });
    }
    // Without `system.read` (or on error) the section falls back to the two facts that the panel
    // reads from its own process.
    let status = if state.demo {
        Some(demo::daemon(range))
    } else {
        state
            .read(&session, move |manager| {
                manager.daemon_status(&daemon_caller, range)
            })
            .await
            .ok()
    };
    if let Some(status) = &status {
        daemon = daemon_facts(status);
    }
    let units = if state.demo {
        Some(vec![
            ("Caddy", ObservedState::Running),
            ("Postgres", ObservedState::Running),
        ])
    } else {
        state
            .read(&session, move |manager| manager.host_services(&caller))
            .await
            .ok()
    };
    let services = units
        .into_iter()
        .flatten()
        .map(|(label, unit)| {
            let (word, mark) = service_word(unit);
            Fact {
                label,
                value: word.to_string(),
                mark,
            }
        })
        .collect();
    render(&SystemPage {
        chrome: state.chrome(&session.info),
        host,
        daemon,
        services,
        peak_warning: status.as_ref().is_some_and(|s| s.peak_warning),
        peak_text: status.as_ref().map(peak_text).unwrap_or_default(),
        charts: status.as_ref().map(chart::daemon_charts),
        range: range.as_str(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_use_the_unit_that_fits() {
        assert_eq!(size_text(900), "0 KB");
        assert_eq!(size_text(31 * 1024 * 1024), "31 MB");
        assert_eq!(size_text(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }

    #[test]
    fn a_database_without_backup_is_stale() {
        let view = DatabaseView {
            name: "hph_x".into(),
            role: "hph_x".into(),
            size_bytes: 1,
            last_backup: None,
        };
        let row = bank_row("x".into(), &view, OffsetDateTime::now_utc());
        assert!(row.stale);
        assert_eq!(row.backup, "no backups");
    }
}
