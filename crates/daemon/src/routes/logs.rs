//! `GET /v1/apps/{name}/logs`: the last lines in JSON, or an SSE stream with `follow=true`.
//!
//! The stream takes one of the blocking threads while it lasts, so the number of simultaneous follows
//! is capped, in total and per caller. The thread stops when the client leaves (the channel closes),
//! falls behind or loses access, or when the journal ends.

use std::pin::Pin;
use std::sync::{Mutex, PoisonError};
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
use hephaestus_core::actor::Actor;
use hephaestus_core::logs::{self, LogQuery, Next, OpenedLogs};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

use crate::error::ApiError;
use crate::extract::{ApiQuery, Authed};
use crate::state::AppState;

/// Simultaneous follows: each one holds one of the five blocking threads of the daemon.
pub const MAX_FOLLOWERS: usize = 3;
/// Follows of one caller, so that one caller never takes every place.
pub const MAX_FOLLOWERS_PER_CALLER: usize = 2;
const IDLE_TICK: Duration = Duration::from_secs(1);
const KEEP_ALIVE: Duration = Duration::from_secs(15);
const CHANNEL_DEPTH: usize = 64;
/// A client that is behind has this long to catch up or to take a whole queue of lines
/// ([`CHANNEL_DEPTH`]). If it does neither, the stream ends.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Pause between two tries to hand over a line while the client is behind.
const FULL_WAIT: Duration = Duration::from_millis(20);
/// How often a stream checks that the caller still has access.
const ACCESS_INTERVAL: Duration = Duration::from_secs(2);

/// The caller of each open follow.
static FOLLOWERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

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
    let slot = FollowSlot::take(&follower_name(&caller.actor))?;
    let manager = state.manager();
    let (viewer, app) = (caller.clone(), name.clone());
    let opened = state
        .blocking(move |manager| manager.follow_logs(&caller, &name, &query))
        .await?;
    let allowed = move || manager.check_logs_access(&viewer, &app).is_ok();
    Ok(sse(opened, slot, allowed).into_response())
}

/// The name that the limit per caller counts. For a peer, the host.
fn follower_name(actor: &Actor) -> String {
    match actor {
        Actor::Peer { host, .. } => format!("peer:{host}"),
        other => other.to_string(),
    }
}

/// A place to follow logs, given back on drop. Holds the name of the caller.
struct FollowSlot(String);

impl FollowSlot {
    fn take(caller: &str) -> Result<Self, ApiError> {
        let mut open = FOLLOWERS.lock().unwrap_or_else(PoisonError::into_inner);
        let own = open.iter().filter(|name| *name == caller).count();
        if open.len() >= MAX_FOLLOWERS || own >= MAX_FOLLOWERS_PER_CALLER {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                tr(
                    "too many log follows open; try again in a moment",
                    "acompanhamentos de log demais abertos; tente de novo em instantes",
                ),
            ));
        }
        open.push(caller.to_string());
        Ok(Self(caller.to_string()))
    }
}

impl Drop for FollowSlot {
    fn drop(&mut self) {
        let mut open = FOLLOWERS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = open.iter().position(|name| *name == self.0) {
            open.swap_remove(index);
        }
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

/// Hands the lines of the journal to the channel until the client leaves (channel closed), falls
/// behind or loses access, or the stream ends. Runs on a blocking thread of the runtime.
fn pump(
    mut opened: OpenedLogs,
    sender: &mpsc::Sender<Line>,
    send_timeout: Duration,
    access_interval: Duration,
    allowed: impl Fn() -> bool,
) {
    let mut checked = Instant::now();
    let mut pace = Pace::new(send_timeout);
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
                if !pace.send(sender, Ok(event)) {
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

/// Watches a client that is behind, that is, one that let the queue fill up.
struct Pace {
    limit: Duration,
    /// When the current period started, and the lines that the client took in it.
    behind: Option<(Instant, usize)>,
}

impl Pace {
    fn new(limit: Duration) -> Self {
        Self {
            limit,
            behind: None,
        }
    }

    /// `false` if the client left, or is behind and did not take a whole queue of lines in time.
    fn send(&mut self, sender: &mpsc::Sender<Line>, line: Line) -> bool {
        let mut line = line;
        loop {
            match sender.try_send(line) {
                Ok(()) => {
                    let depth = sender.max_capacity();
                    if sender.capacity() >= depth.div_ceil(2) {
                        self.behind = None;
                    } else if let Some((_, taken)) = &mut self.behind {
                        *taken += 1;
                        if *taken >= depth {
                            self.behind = Some((Instant::now(), 0));
                        }
                    }
                    return true;
                }
                Err(TrySendError::Full(back)) => {
                    let (since, _) = *self.behind.get_or_insert_with(|| (Instant::now(), 0));
                    if since.elapsed() >= self.limit {
                        return false;
                    }
                    line = back;
                    std::thread::sleep(FULL_WAIT);
                }
                Err(TrySendError::Closed(_)) => return false,
            }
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

    /// Runs `pump` over an endless journal and takes one line every `every`, up to `lines`.
    /// Gives how many lines arrived.
    fn read_slowly(every: Duration, lines: usize, limit: Duration) -> usize {
        let (sender, mut receiver) = mpsc::channel(4);
        let hour = Duration::from_secs(3_600);
        let pumping = std::thread::spawn(move || pump(endless(), &sender, limit, hour, || true));
        let mut taken = 0;
        while taken < lines && receiver.blocking_recv().is_some() {
            taken += 1;
            std::thread::sleep(every);
        }
        drop(receiver);
        pumping.join().unwrap();
        taken
    }

    #[test]
    fn a_client_below_the_minimum_pace_loses_the_stream() {
        // Each line comes well before the limit, but the queue of 4 does not empty within it.
        let taken = read_slowly(Duration::from_millis(100), 100, Duration::from_millis(250));
        assert!(taken < 100, "the client kept the stream");
    }

    #[test]
    fn a_client_that_is_behind_but_keeps_reading_stays() {
        // Slower than FULL_WAIT, so that the queue stays full for longer than the limit.
        let taken = read_slowly(Duration::from_millis(50), 40, Duration::from_secs(1));
        assert_eq!(taken, 40);
    }

    #[test]
    fn a_caller_who_lost_access_gets_no_more_lines() {
        let (sender, mut receiver) = mpsc::channel(2);
        let hour = Duration::from_secs(3_600);
        pump(endless(), &sender, hour, Duration::ZERO, || false);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn users_of_one_peer_count_as_one_caller() {
        let role = hephaestus_core::actor::PeerRole::Operator;
        let ana = Actor::peer("vps2", "ana", role).unwrap();
        let bia = Actor::peer("vps2", "bia", role).unwrap();
        let other = Actor::peer("vps3", "ana", role).unwrap();
        assert_eq!(follower_name(&ana), follower_name(&bia));
        assert_ne!(follower_name(&ana), follower_name(&other));
        assert_eq!(follower_name(&Actor::cli("ana").unwrap()), "cli:ana");
    }

    #[test]
    fn follow_slots_are_capped_in_total_and_per_caller_and_returned() {
        let first = FollowSlot::take("cli:ana").unwrap();
        let second = FollowSlot::take("cli:ana").unwrap();
        assert!(FollowSlot::take("cli:ana").is_err());
        let other = FollowSlot::take("mcp:bot").unwrap();
        assert!(FollowSlot::take("mcp:other").is_err());
        drop(first);
        let third = FollowSlot::take("cli:ana").unwrap();
        drop((second, third, other));
        assert!(FOLLOWERS.lock().unwrap().is_empty());
    }
}
