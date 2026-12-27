//! `GET /v1/apps/{nome}/logs`: últimas linhas em JSON, ou fluxo SSE com `follow=true`.
//!
//! O fluxo ocupa uma das threads de bloqueio enquanto durar, então o número de acompanhamentos
//! simultâneos tem teto. A thread para quando o cliente sai (o canal fecha) ou o journal acaba.

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_core::Stream;
use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use hephaestus_core::CoreError;
use hephaestus_core::logs::{self, LogQuery, Next, OpenedLogs};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

use crate::error::ApiError;
use crate::extract::{ApiQuery, Authed};
use crate::state::AppState;

/// Acompanhamentos simultâneos: cada um segura uma das quatro threads de bloqueio do daemon.
pub const MAX_FOLLOWERS: usize = 2;
const IDLE_TICK: Duration = Duration::from_secs(1);
const KEEP_ALIVE: Duration = Duration::from_secs(15);
const CHANNEL_DEPTH: usize = 64;
/// A client that takes longer than this to accept a line loses the stream and gives its slot back.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Pause between two tries to hand over a line while the client is behind.
const FULL_WAIT: Duration = Duration::from_millis(20);
/// How often a stream checks that the caller still has access.
const ACCESS_INTERVAL: Duration = Duration::from_secs(2);

static FOLLOWERS: AtomicUsize = AtomicUsize::new(0);

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/apps/{name}/logs", get(read))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    lines: Option<usize>,
    since: Option<String>,
    #[serde(default)]
    follow: bool,
}

fn query_of(params: &Params) -> Result<LogQuery, ApiError> {
    Ok(LogQuery {
        lines: logs::check_lines(params.lines)?,
        since: params.since.as_deref().map(logs::parse_since).transpose()?,
        follow: params.follow,
    })
}

async fn read(
    State(state): State<AppState>,
    Authed(caller): Authed,
    Path(name): Path<String>,
    ApiQuery(params): ApiQuery<Params>,
) -> Result<Response, ApiError> {
    let query = query_of(&params)?;
    if !query.follow {
        let page = state
            .blocking(move |manager| manager.read_logs(&caller, &name, &query))
            .await?;
        return Ok(Json(page).into_response());
    }
    let slot = FollowSlot::take()?;
    let manager = state.manager();
    let (viewer, app) = (caller.clone(), name.clone());
    let opened = state
        .blocking(move |manager| manager.follow_logs(&caller, &name, &query))
        .await?;
    let allowed = move || manager.check_logs_access(&viewer, &app).is_ok();
    Ok(sse(opened, slot, allowed).into_response())
}

/// Vaga de acompanhamento; devolvida ao soltar.
struct FollowSlot;

impl FollowSlot {
    fn take() -> Result<Self, ApiError> {
        let taken = FOLLOWERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_FOLLOWERS).then_some(n + 1)
        });
        match taken {
            Ok(_) => Ok(Self),
            Err(_) => Err(ApiError::new(
                ErrorCode::Conflict,
                tr(
                    "too many log follows open; try again in a moment",
                    "acompanhamentos de log demais abertos; tente de novo em instantes",
                ),
            )),
        }
    }
}

impl Drop for FollowSlot {
    fn drop(&mut self) {
        FOLLOWERS.fetch_sub(1, Ordering::AcqRel);
    }
}

type Line = Result<Event, std::convert::Infallible>;

struct Receiving(mpsc::Receiver<Line>);

impl Stream for Receiving {
    type Item = Line;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

fn sse(
    opened: OpenedLogs,
    slot: FollowSlot,
    allowed: impl Fn() -> bool + Send + 'static,
) -> impl IntoResponse {
    let (sender, receiver) = mpsc::channel(CHANNEL_DEPTH);
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        pump(opened, &sender, SEND_TIMEOUT, ACCESS_INTERVAL, allowed);
    });
    Sse::new(Receiving(receiver)).keep_alive(KeepAlive::new().interval(KEEP_ALIVE))
}

/// Passa as linhas do journal para o canal até o cliente sair (canal fechado), parar de ler,
/// perder o acesso ou o fluxo acabar. Roda numa thread de bloqueio do runtime.
fn pump(
    mut opened: OpenedLogs,
    sender: &mpsc::Sender<Line>,
    send_timeout: Duration,
    access_interval: Duration,
    allowed: impl Fn() -> bool,
) {
    let mut checked = Instant::now();
    while !sender.is_closed() {
        let next = opened.next(IDLE_TICK);
        if checked.elapsed() >= access_interval {
            if !allowed() {
                break;
            }
            checked = Instant::now();
        }
        match next {
            Ok(Next::Line(line)) => {
                let Ok(event) = Event::default().json_data(&line) else {
                    break;
                };
                if !send_within(sender, Ok(event), send_timeout) {
                    break;
                }
            }
            Ok(Next::Idle) => {}
            Ok(Next::End) => break,
            Err(error) => {
                log_stream_error(&error);
                break;
            }
        }
    }
}

/// `false` if the client left or did not make room for the line in time.
fn send_within(sender: &mpsc::Sender<Line>, line: Line, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let mut line = line;
    loop {
        match sender.try_send(line) {
            Ok(()) => return true,
            Err(TrySendError::Full(back)) if Instant::now() < deadline => {
                line = back;
                std::thread::sleep(FULL_WAIT);
            }
            Err(_) => return false,
        }
    }
}

fn log_stream_error(error: &CoreError) {
    tracing::warn!(error = %error, "the log stream ended with an error");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_validates_lines_and_since() {
        let ok = Params {
            lines: Some(10),
            since: Some("5m".into()),
            follow: true,
        };
        let query = query_of(&ok).unwrap();
        assert_eq!(query.lines, 10);
        assert!(query.follow);
        for bad in [
            Params {
                lines: Some(0),
                since: None,
                follow: false,
            },
            Params {
                lines: Some(logs::MAX_LINES + 1),
                since: None,
                follow: false,
            },
            Params {
                lines: None,
                since: Some("ontem".into()),
                follow: false,
            },
        ] {
            assert!(query_of(&bad).is_err());
        }
    }

    /// A journal that always has another line.
    struct Endless;

    impl logs::LogStream for Endless {
        fn next(&mut self, _wait: Duration) -> Result<Next, CoreError> {
            Ok(Next::Line(hephaestus_api::LogLine {
                at: "2026-01-01T00:00:00.000Z".into(),
                message: "x".into(),
            }))
        }
    }

    fn endless() -> OpenedLogs {
        OpenedLogs::new(Box::new(Endless))
    }

    #[test]
    fn a_client_that_stops_reading_loses_the_stream() {
        let (sender, mut receiver) = mpsc::channel(2);
        let hour = Duration::from_secs(3_600);
        pump(endless(), &sender, Duration::from_millis(50), hour, || true);
        assert!(receiver.try_recv().is_ok() && receiver.try_recv().is_ok());
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn a_caller_who_lost_access_gets_no_more_lines() {
        let (sender, mut receiver) = mpsc::channel(2);
        let hour = Duration::from_secs(3_600);
        pump(endless(), &sender, hour, Duration::ZERO, || false);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn follow_slots_are_capped_and_returned() {
        let first = FollowSlot::take().unwrap();
        let second = FollowSlot::take().unwrap();
        assert!(FollowSlot::take().is_err());
        drop(first);
        let third = FollowSlot::take().unwrap();
        drop((second, third));
    }
}
