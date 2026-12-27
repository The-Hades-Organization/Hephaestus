//! Linha do tempo no painel: a aba "Eventos", a lista curta da Visão e os dados que os gráficos e
//! a Frota usam. Cada tipo aparece com forma, glifo e rótulo, nunca só com cor. O texto livre
//! (`detail`) só vai para a lista, onde o askama escapa; o SVG leva rótulo e hora e mais nada.

use std::collections::HashMap;
use std::time::Duration;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::Html;
use hephaestus_api::tr;
use hephaestus_api::{EventKind, EventView};
use hephaestus_core::logs::Since;
use hephaestus_core::manager::EventsQuery;
use serde::Deserialize;

use crate::auth::Session;
use crate::chart::EventStrip;
use crate::demo;
use crate::error::PanelError;
use crate::global_screens::when_text;
use crate::state::{Chrome, PanelState};

/// Itens por página na aba "Eventos".
const PAGE: usize = 50;
/// Itens da lista curta na Visão do app.
pub const RECENT: usize = 10;
/// Teto de marcadores desenhados sobre um gráfico (o teto da API).
const STRIP_LIMIT: usize = 200;

/// Forma do marcador no SVG.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Shape {
    TriUp,
    TriDown,
    Circle,
    Square,
    Diamond,
    Cross,
    Plus,
    Dash,
    Chevron,
    Pipe,
}

/// Como um tipo de evento aparece: glifo e rótulo no texto, forma e tom no gráfico.
#[derive(Clone, Copy)]
pub struct Look {
    pub glyph: &'static str,
    pub label: &'static str,
    pub shape: Shape,
    /// Contorno sem preenchimento: separa o par que usa a mesma forma.
    pub hollow: bool,
    /// Classe CSS do tom (`ev-ok`, `ev-bad`, `ev-warn`, `ev-idle`).
    pub tone: &'static str,
}

const fn look_of(
    glyph: &'static str,
    label: &'static str,
    shape: Shape,
    hollow: bool,
    tone: &'static str,
) -> Look {
    Look {
        glyph,
        label,
        shape,
        hollow,
        tone,
    }
}

pub fn look(kind: EventKind) -> Look {
    match kind {
        EventKind::Deploy => look_of("▲", "Deploy", Shape::TriUp, false, "ev-ok"),
        EventKind::DeployFailed => look_of(
            "△",
            tr("Deploy failed", "Deploy falhou"),
            Shape::TriUp,
            true,
            "ev-bad",
        ),
        EventKind::Rollback => look_of("▼", "Rollback", Shape::TriDown, false, "ev-warn"),
        EventKind::Start => look_of("●", tr("Start", "Início"), Shape::Circle, false, "ev-ok"),
        EventKind::Stop => look_of(
            "■",
            tr("Stopped", "Parada"),
            Shape::Square,
            false,
            "ev-idle",
        ),
        EventKind::Restart => look_of(
            "○",
            tr("Restart", "Reinício"),
            Shape::Circle,
            true,
            "ev-idle",
        ),
        EventKind::Crash => look_of("✕", tr("Crash", "Queda"), Shape::Cross, false, "ev-bad"),
        EventKind::OomKill => look_of(
            "◆",
            tr("Out of memory (OOM)", "Sem memória (OOM)"),
            Shape::Diamond,
            false,
            "ev-bad",
        ),
        EventKind::HealthDown => look_of(
            "▽",
            tr("Down", "Fora do ar"),
            Shape::TriDown,
            true,
            "ev-bad",
        ),
        EventKind::HealthUp => look_of(
            "◇",
            tr("Back up", "Voltou ao ar"),
            Shape::Diamond,
            true,
            "ev-ok",
        ),
        EventKind::EnvChanged => look_of(
            "□",
            tr("Environment changed", "Ambiente alterado"),
            Shape::Square,
            true,
            "ev-idle",
        ),
        EventKind::RestartBurst => look_of(
            "✚",
            tr("Restart loop", "Reinícios em sequência"),
            Shape::Plus,
            false,
            "ev-warn",
        ),
        EventKind::DeployStaged => look_of(
            "▭",
            tr("New release under test", "Release nova em teste"),
            Shape::Dash,
            false,
            "ev-idle",
        ),
        EventKind::DeploySwitched => look_of(
            "›",
            tr("Route switched", "Rota trocada"),
            Shape::Chevron,
            false,
            "ev-ok",
        ),
        EventKind::DeployDrained => look_of(
            "¦",
            tr("Old release drained", "Release antiga drenada"),
            Shape::Pipe,
            false,
            "ev-idle",
        ),
        // O enum cresce; um tipo novo ainda aparece, sem forma própria.
        _ => look_of("•", tr("Event", "Evento"), Shape::Circle, true, "ev-idle"),
    }
}

/// Uma linha da lista de eventos.
pub struct EventRow {
    pub glyph: &'static str,
    pub label: &'static str,
    pub tone: &'static str,
    pub at: String,
    pub detail: String,
    pub actor: String,
    pub release: String,
}

pub fn rows(events: &[EventView]) -> Vec<EventRow> {
    events
        .iter()
        .map(|event| {
            let look = look(event.kind);
            EventRow {
                glyph: look.glyph,
                label: look.label,
                tone: look.tone,
                at: when_text(&event.at),
                detail: event.detail.clone().unwrap_or_default(),
                actor: event.actor.clone().unwrap_or_default(),
                release: event.release.clone().unwrap_or_default(),
            }
        })
        .collect()
}

/// Eventos de um app dentro da janela, para os marcadores dos gráficos. Falha de leitura não
/// derruba a tela: o gráfico sai sem marcadores.
pub async fn window_events(
    state: &PanelState,
    session: &Session,
    name: &str,
    window_secs: u64,
) -> Vec<EventView> {
    let window_secs = window_secs.max(60);
    if state.demo {
        return demo::events(name);
    }
    let Ok(caller) = session.caller() else {
        return Vec::new();
    };
    let name = name.to_string();
    state
        .read(session, move |manager| {
            manager.app_events(
                &caller,
                &name,
                &EventsQuery {
                    since: Some(Since::Ago(Duration::from_secs(window_secs))),
                    limit: Some(STRIP_LIMIT),
                    ..EventsQuery::default()
                },
            )
        })
        .await
        .map(|page| page.events)
        .unwrap_or_default()
}

/// Os últimos eventos do app (a lista da Visão), do mais novo para o mais antigo.
pub async fn recent_events(state: &PanelState, session: &Session, name: &str) -> Vec<EventView> {
    if state.demo {
        let mut events = demo::events(name);
        events.truncate(RECENT);
        return events;
    }
    let Ok(caller) = session.caller() else {
        return Vec::new();
    };
    let name = name.to_string();
    state
        .read(session, move |manager| {
            manager.app_events(
                &caller,
                &name,
                &EventsQuery {
                    limit: Some(RECENT),
                    ..EventsQuery::default()
                },
            )
        })
        .await
        .map(|page| page.events)
        .unwrap_or_default()
}

/// O último evento relevante de cada app, por nome, para a Frota.
pub async fn fleet_summary(state: &PanelState, session: &Session) -> HashMap<String, EventView> {
    let rows = if state.demo {
        demo::events_summary().apps
    } else {
        let Ok(caller) = session.caller() else {
            return HashMap::new();
        };
        match state
            .read(session, move |manager| manager.events_summary(&caller))
            .await
        {
            Ok(summary) => summary.apps,
            Err(_) => return HashMap::new(),
        }
    };
    rows.into_iter().map(|row| (row.app, row.last)).collect()
}

#[derive(Template)]
#[template(path = "events.html")]
struct EventsPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    events: Vec<EventRow>,
    next_before_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    before_id: Option<i64>,
}

pub async fn events(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Query(params): Query<Params>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let (list, next) = if state.demo {
        demo::app(&name).ok_or(PanelError::NotFound)?;
        (demo::events(&name), None)
    } else {
        let page = state
            .read(&session, {
                let name = name.clone();
                move |manager| {
                    manager.app_events(
                        &caller,
                        &name,
                        &EventsQuery {
                            before_id: params.before_id,
                            limit: Some(PAGE),
                            ..EventsQuery::default()
                        },
                    )
                }
            })
            .await?;
        (page.events, page.next_before_id)
    };
    let page = EventsPage {
        chrome: state.chrome(&session.info),
        name,
        tab: "eventos",
        events: rows(&list),
        next_before_id: next,
    };
    page.render().map(Html).map_err(|error| {
        tracing::error!(%error, "could not render the template");
        PanelError::Internal
    })
}

/// Marcadores prontos para o template, ou vazio sem eventos.
pub fn strip(events: &[EventView], window_secs: u64) -> EventStrip {
    crate::chart::event_strip(events, window_secs.max(60), time::OffsetDateTime::now_utc())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_its_own_shape_and_fill_pair_and_glyph() {
        let mut seen = std::collections::HashSet::new();
        for kind in EventKind::ALL {
            let look = look(kind);
            assert!(!look.glyph.is_empty() && !look.label.is_empty());
            assert!(
                seen.insert((look.shape, look.hollow)),
                "forma repetida em {kind:?}"
            );
        }
        let glyphs: std::collections::HashSet<_> = EventKind::ALL
            .iter()
            .map(|kind| look(*kind).glyph)
            .collect();
        assert_eq!(glyphs.len(), EventKind::ALL.len());
    }

    #[test]
    fn rows_keep_detail_for_the_escaped_list() {
        let event = EventView {
            id: 1,
            app: "x".into(),
            kind: EventKind::Crash,
            at: "2026-01-02T03:04:05Z".into(),
            actor: None,
            detail: Some("<b>saída 1</b>".into()),
            audit_id: None,
            release: Some("r3".into()),
        };
        let rows = rows(&[event]);
        assert_eq!(rows[0].label, "Crash");
        assert_eq!(rows[0].detail, "<b>saída 1</b>");
        assert_eq!(rows[0].release, "r3");
        assert!(rows[0].at.contains("03:04"));
    }
}
