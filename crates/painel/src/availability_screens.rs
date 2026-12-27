//! The app's "Health" tab and the availability summary of the Fleet. Read-only: the `Manager`
//! decides access (`app.read`) and the panel only formats. The state always comes with a label and
//! a glyph, never with colour alone.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::Html;
use hephaestus_api::tr;
use hephaestus_api::{
    AvailabilityPercent, AvailabilityRange, AvailabilityReport, AvailabilityState, CheckResult,
};
use serde::Deserialize;

use crate::auth::Session;
use crate::chart::{self, AvailabilityCharts};
use crate::demo;
use crate::error::PanelError;
use crate::global_screens::when_text;
use crate::state::{Chrome, PanelState};

/// How a state is shown: glyph, label and CSS class.
#[derive(Clone, Copy)]
pub struct StateLook {
    pub glyph: &'static str,
    pub label: &'static str,
    pub class: &'static str,
}

pub fn state_look(state: AvailabilityState) -> StateLook {
    match state {
        AvailabilityState::Healthy => StateLook {
            glyph: "✓",
            label: tr("Healthy", "Saudável"),
            class: "disp-ok",
        },
        AvailabilityState::Unhealthy => StateLook {
            glyph: "✕",
            label: tr("Down", "Fora do ar"),
            class: "disp-bad",
        },
        AvailabilityState::Stopped => StateLook {
            glyph: "❚❚",
            label: tr("Stopped", "Parada"),
            class: "disp-idle",
        },
        _ => StateLook {
            glyph: "–",
            label: tr("No checks", "Sem checagem"),
            class: "disp-idle",
        },
    }
}

/// "99.9%" or "—" when the window has no checks.
pub fn percent_text(value: Option<f64>) -> String {
    value.map_or_else(
        || "—".into(),
        |percent| crate::decimal(format!("{percent:.1}%")),
    )
}

fn duration_text(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s if s < 86_400 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        s => format!("{} d {} h", s / 86_400, s % 86_400 / 3600),
    }
}

/// Fleet cell: glyph, label and the 24 h availability.
pub struct AvailCell {
    pub look: StateLook,
    pub percent: String,
}

pub fn cell(state: AvailabilityState, percent: &AvailabilityPercent) -> AvailCell {
    AvailCell {
        look: state_look(state),
        percent: percent_text(percent.last_24h),
    }
}

struct IncidentRow {
    started: String,
    ended: String,
    duration: String,
    detail: String,
}

struct CheckRow {
    at: String,
    ok: bool,
    label: &'static str,
    probe: &'static str,
    latency: String,
    detail: String,
}

#[derive(Template)]
#[template(path = "availability.html")]
struct AvailabilityPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    range: &'static str,
    look: StateLook,
    since: String,
    last_check: String,
    p24: String,
    p7: String,
    p30: String,
    charts: AvailabilityCharts,
    empty: bool,
    incidents: Vec<IncidentRow>,
    checks: Vec<CheckRow>,
    events: chart::EventStrip,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    range: Option<String>,
}

fn build(
    chrome: Chrome,
    report: &AvailabilityReport,
    events: chart::EventStrip,
) -> AvailabilityPage {
    let incidents = report
        .incidents
        .iter()
        .map(|incident| IncidentRow {
            started: when_text(&incident.started_at),
            ended: incident
                .ended_at
                .as_deref()
                .map_or_else(|| tr("ongoing", "em andamento").into(), when_text),
            duration: duration_text(incident.duration_secs),
            detail: incident.detail.clone().unwrap_or_default(),
        })
        .collect();
    let checks = report
        .recent_checks
        .iter()
        .map(|check| CheckRow {
            at: when_text(&check.at),
            ok: check.result == CheckResult::Ok,
            label: match check.result {
                CheckResult::Ok => "ok",
                CheckResult::Failed => tr("failed", "falhou"),
                CheckResult::Stopped => tr("stopped", "parada"),
                _ => tr("unknown", "desconhecida"),
            },
            probe: check.probe.as_str(),
            latency: check
                .latency_ms
                .map_or_else(|| "—".into(), |ms| format!("{ms} ms")),
            detail: check.detail.clone().unwrap_or_default(),
        })
        .collect();
    AvailabilityPage {
        chrome,
        name: report.app.clone(),
        tab: "health",
        range: report.range.as_str(),
        look: state_look(report.state),
        since: report.since.as_deref().map(when_text).unwrap_or_default(),
        last_check: report
            .last_check_at
            .as_deref()
            .map_or_else(|| tr("none yet", "nenhuma ainda").into(), when_text),
        p24: percent_text(report.availability.last_24h),
        p7: percent_text(report.availability.last_7d),
        p30: percent_text(report.availability.last_30d),
        charts: chart::availability_charts(report),
        empty: report.points.iter().all(|point| point.checks == 0),
        incidents,
        checks,
        events,
    }
}

pub async fn availability(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Query(params): Query<Params>,
) -> Result<Html<String>, PanelError> {
    let range = match params.range.as_deref() {
        None => AvailabilityRange::Day,
        Some(text) => AvailabilityRange::parse(text).ok_or(PanelError::Invalid)?,
    };
    let caller = session.caller()?;
    let report = if state.demo {
        demo::availability(&name, range).ok_or(PanelError::NotFound)?
    } else {
        state
            .read(&session, move |manager| {
                manager.app_availability(&caller, &name, range)
            })
            .await?
    };
    let window = report.points.len() as u64 * report.step_secs;
    let events = crate::event_screens::strip(
        &crate::event_screens::window_events(&state, &session, &report.app, window).await,
        window,
    );
    let page = build(state.chrome(&session.info), &report, events);
    page.render().map(Html).map_err(|error| {
        tracing::error!(%error, "could not render the template");
        PanelError::Internal
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_has_a_glyph_and_a_label() {
        for state in [
            AvailabilityState::Healthy,
            AvailabilityState::Unhealthy,
            AvailabilityState::Stopped,
            AvailabilityState::Unknown,
        ] {
            let look = state_look(state);
            assert!(!look.glyph.is_empty() && !look.label.is_empty());
        }
    }

    #[test]
    fn percent_uses_a_comma_and_a_dash_without_data() {
        assert_eq!(percent_text(Some(99.5)), "99.5%");
        assert_eq!(percent_text(None), "—");
    }

    #[test]
    fn durations_pick_a_fitting_unit() {
        assert_eq!(duration_text(45), "45 s");
        assert_eq!(duration_text(125), "2 min");
        assert_eq!(duration_text(3720), "1 h 2 min");
        assert_eq!(duration_text(90_000), "1 d 1 h");
    }
}
