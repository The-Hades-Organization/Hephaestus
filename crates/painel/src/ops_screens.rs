//! Screens and actions that depend on [`AppOps`]: env, releases and rollback, domain and live logs.
//! Every route first checks read access to the app through `Manager` (a denied app answers 404, the same
//! as one that does not exist); the operation itself is decided again by the `AppOps` implementation.

use std::convert::Infallible;
use std::time::Duration;

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use hephaestus_api::AppView;
use hephaestus_core::actor::Caller;
use serde::Deserialize;
use tokio_stream::wrappers::ReceiverStream;

use crate::auth::Session;
use crate::demo;
use crate::env_history_screens::{HistoryRows, load_history};
use crate::error::PanelError;
use crate::ops::{self, AppOps, EnvEdit, EnvRow, LogRow, OpsError, ReleaseRow, RemoteReleases};
use crate::state::{Chrome, PanelState};

/// History lines sent when the logs screen opens.
const LOG_BACKLOG_LINES: usize = 200;
/// Lines per continuation query.
const LOG_POLL_LINES: usize = 500;
const LOG_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// The connection closes by itself; the browser reconnects and the session is checked again.
const LOG_STREAM_MAX_AGE: Duration = Duration::from_secs(30 * 60);
const LOG_STREAM_BUFFER: usize = 64;
/// How long a page may take to accept one line before it loses its place.
const LOG_SEND_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ENV_VALUE_BYTES: usize = 8 * 1024;

fn render<T: Template>(page: &T) -> Result<Html<String>, PanelError> {
    page.render().map(Html).map_err(|error| {
        tracing::error!(%error, "could not render the template");
        PanelError::Internal
    })
}

fn map_ops(error: OpsError) -> PanelError {
    match error {
        OpsError::NotInstalled => PanelError::NotInstalled,
        OpsError::Core(error) => PanelError::from(error),
    }
}

/// Checks read access to the app and runs the operation outside the event loop. `Ok(None)` when the
/// module that owns the operation is not in this version (the screen shows the "unavailable" state).
async fn with_app<T, F>(
    state: &PanelState,
    caller: Caller,
    name: String,
    work: F,
) -> Result<(AppView, Option<T>), PanelError>
where
    T: Send + 'static,
    F: FnOnce(&dyn AppOps, &Caller, &str) -> Result<T, OpsError> + Send + 'static,
{
    if state.demo {
        // Demo: the app exists, but its operations do not.
        return demo::app(&name)
            .map(|view| (view, None))
            .ok_or(PanelError::NotFound);
    }
    let ops = std::sync::Arc::clone(&state.ops);
    let outcome = state
        .blocking(move |manager| {
            let view = manager.get_app(&caller, &name)?;
            Ok((view, work(ops.as_ref(), &caller, &name)))
        })
        .await?;
    match outcome {
        (view, Ok(value)) => Ok((view, Some(value))),
        (view, Err(OpsError::NotInstalled)) => Ok((view, None)),
        (_, Err(error)) => Err(map_ops(error)),
    }
}

/// Mutation: `get_app` hides a denied app; the operation returns 501 when the module is missing.
async fn mutate<F>(
    state: &PanelState,
    session: &Session,
    name: String,
    work: F,
) -> Result<(), PanelError>
where
    F: FnOnce(&dyn AppOps, &Caller, &str) -> Result<(), OpsError> + Send + 'static,
{
    if state.demo {
        return Err(PanelError::Demo);
    }
    let caller = session.caller()?;
    match with_app(state, caller, name, work).await? {
        (_, Some(())) => Ok(()),
        (_, None) => Err(PanelError::NotInstalled),
    }
}

fn back_to(path: String) -> Response {
    ([("hx-redirect", path.clone())], Redirect::to(&path)).into_response()
}

// ---- env ----

#[derive(Template)]
#[template(path = "env.html")]
struct EnvPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    /// `None`: the env module is not in this version.
    vars: Option<Vec<EnvRow>>,
    /// `None`: the daemon runs without env history.
    history: Option<HistoryRows>,
}

pub async fn env(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let history_caller = caller.clone();
    let (view, vars) = with_app(&state, caller, name, |ops, caller, app| {
        ops.env(caller, app)
    })
    .await?;
    let vars = if state.demo {
        Some(demo::env_rows())
    } else {
        vars
    };
    let history = if vars.is_some() {
        load_history(&state, history_caller, view.name.clone()).await?
    } else {
        None
    };
    render(&EnvPage {
        chrome: state.chrome(&session.info),
        name: view.name,
        tab: "env",
        vars,
        history,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvForm {
    name: String,
    #[serde(default)]
    value: String,
    /// `set` or `unset`.
    op: String,
    #[serde(default)]
    restart: Option<String>,
}

fn parse_env_form(form: EnvForm) -> Result<(EnvEdit, bool), PanelError> {
    if !ops::valid_env_name(&form.name) || form.value.len() > MAX_ENV_VALUE_BYTES {
        return Err(PanelError::Invalid);
    }
    let edit = match form.op.as_str() {
        "set" => EnvEdit::Set {
            name: form.name,
            value: form.value,
        },
        "unset" => EnvEdit::Unset { name: form.name },
        _ => return Err(PanelError::Invalid),
    };
    Ok((edit, form.restart.is_some()))
}

pub async fn env_edit(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<EnvForm>,
) -> Result<Response, PanelError> {
    let (edit, restart) = parse_env_form(form)?;
    let target = name.clone();
    mutate(&state, &session, name, move |ops, caller, app| {
        ops.edit_env(caller, app, edit, restart)
    })
    .await?;
    Ok(back_to(format!("/apps/{target}/env")))
}

// ---- releases and rollback ----

#[derive(Template)]
#[template(path = "releases.html")]
struct ReleasesPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    releases: Option<Vec<ReleaseRow>>,
    remote: Option<RemoteView>,
}

/// The app's GitHub source: the list, or the notice that it did not answer.
enum RemoteView {
    Listed(RemoteReleases),
    Failed,
}

pub async fn releases(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let (view, loaded) = with_app(&state, caller, name, |ops, caller, app| {
        let releases = ops.releases(caller, app)?;
        // Without a configured source (or without deploy permission) the section goes away; only a
        // network failure shows a notice.
        let remote = match ops.remote_releases(caller, app) {
            Ok(list) => Some(RemoteView::Listed(list)),
            Err(OpsError::Core(hephaestus_core::CoreError::Source(..))) => Some(RemoteView::Failed),
            Err(_) => None,
        };
        Ok((releases, remote))
    })
    .await?;
    let (releases, remote) = match loaded {
        Some((releases, remote)) => (Some(releases), remote),
        None if state.demo => (None, Some(RemoteView::Listed(demo::remote_releases()))),
        None => (None, None),
    };
    let remote = remote.map(|remote| match remote {
        RemoteView::Listed(mut list) => {
            for row in &mut list.rows {
                row.published_at = crate::global_screens::when_text(&row.published_at);
            }
            RemoteView::Listed(list)
        }
        failed => failed,
    });
    render(&ReleasesPage {
        remote,
        chrome: state.chrome(&session.info),
        name: view.name,
        tab: "releases",
        releases: releases.map(|rows| {
            rows.into_iter()
                .map(|row| ReleaseRow {
                    created_at: crate::global_screens::when_text(&row.created_at),
                    ..row
                })
                .collect()
        }),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullForm {
    release: String,
}

/// Deploy of a release from the app's GitHub source. The tag follows the rule of installed
/// versions; `latest` passes it too.
pub async fn pull_release(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<PullForm>,
) -> Result<Response, PanelError> {
    if !valid_release(&form.release) {
        return Err(PanelError::Invalid);
    }
    let target = name.clone();
    mutate(&state, &session, name, move |ops, caller, app| {
        ops.pull_release(caller, app, &form.release)
    })
    .await?;
    Ok(back_to(format!("/apps/{target}/releases")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackForm {
    #[serde(default)]
    release: String,
}

/// Accepted release version: what the installer writes (`[A-Za-z0-9._+-]`, up to 64).
fn valid_release(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

pub async fn rollback(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<RollbackForm>,
) -> Result<Response, PanelError> {
    // An empty field goes back to the previous one.
    let release = (!form.release.is_empty()).then_some(form.release);
    if release
        .as_deref()
        .is_some_and(|version| !valid_release(version))
    {
        return Err(PanelError::Invalid);
    }
    let target = name.clone();
    mutate(&state, &session, name, move |ops, caller, app| {
        ops.rollback(caller, app, release.as_deref())
    })
    .await?;
    Ok(back_to(format!("/apps/{target}/releases")))
}

// ---- domain ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainForm {
    #[serde(default)]
    domain: String,
}

/// An empty field removes the domain.
pub async fn domain(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
    Form(form): Form<DomainForm>,
) -> Result<Response, PanelError> {
    let domain = form.domain.trim().to_lowercase();
    let domain = (!domain.is_empty()).then_some(domain);
    if domain
        .as_deref()
        .is_some_and(|value| !ops::valid_domain(value))
    {
        return Err(PanelError::Invalid);
    }
    let target = name.clone();
    mutate(&state, &session, name, move |ops, caller, app| {
        ops.set_domain(caller, app, domain.as_deref())
    })
    .await?;
    Ok(back_to(format!("/apps/{target}")))
}

// ---- live logs ----

#[derive(Template)]
#[template(path = "logs.html")]
struct LogsPage {
    chrome: Chrome,
    name: String,
    tab: &'static str,
    available: bool,
}

pub async fn logs_page(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Html<String>, PanelError> {
    let caller = session.caller()?;
    let (view, probe) = with_app(&state, caller, name, |ops, caller, app| {
        ops.poll_logs(caller, app, 0, None).map(|_| ())
    })
    .await?;
    render(&LogsPage {
        chrome: state.chrome(&session.info),
        name: view.name,
        tab: "logs",
        available: probe.is_some(),
    })
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// One line as an HTML fragment for `hx-swap="beforeend"`. The message comes from the app's
/// process: always escaped, never trusted.
fn log_fragment(row: &LogRow) -> String {
    format!(
        "<div class=\"log-line\"><time datetime=\"{at}\">{at}</time> <span>{message}</span></div>",
        at = escape_html(&row.at),
        message = escape_html(&row.message),
    )
}

/// Turns the line breaks of a message into spaces, so a multiline message becomes a single line.
/// The fragment then has no `\n` and fits in one SSE `data:` field.
fn single_line(row: LogRow) -> LogRow {
    LogRow {
        message: row.message.replace(['\r', '\n'], " "),
        ..row
    }
}

/// What feeds one live log page.
struct LogFeed {
    state: PanelState,
    /// Of the session that opened the page: the feed ends with it.
    token: String,
    caller: Caller,
    name: String,
    tx: tokio::sync::mpsc::Sender<Result<Event, Infallible>>,
}

impl LogFeed {
    async fn run(self, backlog: Vec<LogRow>) {
        let mut cursor = backlog.last().map(|row| row.at.clone());
        let mut rows = backlog;
        loop {
            for row in rows {
                cursor = Some(row.at.clone());
                if !self.send(row).await {
                    return;
                }
            }
            tokio::select! {
                () = self.tx.closed() => return,
                () = tokio::time::sleep(LOG_POLL_INTERVAL) => {}
            }
            if !self.has_session() {
                return;
            }
            let since = cursor.clone();
            let polled = with_app(
                &self.state,
                self.caller.clone(),
                self.name.clone(),
                move |ops, caller, app| {
                    ops.poll_logs(caller, app, LOG_POLL_LINES, since.as_deref())
                },
            )
            .await;
            let Ok((_, Some(polled))) = polled else {
                tracing::warn!(app = %self.name, "reading logs ended the stream");
                return;
            };
            rows = polled;
        }
    }

    /// `false` ends the feed: the session is over, or the browser left or stopped reading.
    async fn send(&self, row: LogRow) -> bool {
        if !self.has_session() {
            return false;
        }
        let event = Event::default()
            .event("log")
            .data(log_fragment(&single_line(row)));
        self.tx
            .send_timeout(Ok(event), LOG_SEND_TIMEOUT)
            .await
            .is_ok()
    }

    fn has_session(&self) -> bool {
        self.state
            .sessions
            .lookup(&self.token, std::time::Instant::now())
            .is_some()
    }
}

/// `GET /apps/{name}/logs/stream`: SSE. The backlog is read before the stream opens, so an access
/// error or "unavailable" arrives as an HTTP status. The continuation task owns the channel: it
/// ends when the browser disconnects or stops reading, when the session ends, when it goes over
/// `LOG_STREAM_MAX_AGE` or when the read fails.
pub async fn logs_stream(
    State(state): State<PanelState>,
    session: Session,
    Path(name): Path<String>,
) -> Result<Response, PanelError> {
    let caller = session.caller()?;
    // Before any read, so that a refused page that keeps retrying costs nothing.
    let slot = state
        .log_streams
        .take(&session.info.user)
        .ok_or(PanelError::Unavailable)?;
    let (_, backlog) = with_app(&state, caller.clone(), name.clone(), |ops, caller, app| {
        ops.logs(caller, app, LOG_BACKLOG_LINES, None)
    })
    .await?;
    let backlog = backlog.ok_or(PanelError::NotInstalled)?;

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(LOG_STREAM_BUFFER);
    let feed = LogFeed {
        state,
        token: session.token().to_string(),
        caller,
        name,
        tx,
    };
    tokio::spawn(async move {
        let _slot = slot;
        if tokio::time::timeout(LOG_STREAM_MAX_AGE, feed.run(backlog))
            .await
            .is_err()
        {
            tracing::debug!("a live log page reached its maximum age");
        }
    });
    Ok(Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_messages_are_escaped_before_reaching_the_page() {
        let row = LogRow {
            at: "2026-01-01T00:00:00Z".into(),
            message: "<script>alert(1)</script> & \"x\"".into(),
        };
        let html = log_fragment(&row);
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("&amp;"));
    }

    #[test]
    fn multiline_messages_become_one_line() {
        let row = single_line(LogRow {
            at: "t".into(),
            message: "a\nb\r\nc".into(),
        });
        assert_eq!(row.message, "a b  c");
    }

    #[test]
    fn env_form_rejects_bad_names_ops_and_huge_values() {
        let form = |name: &str, op: &str, value: String| EnvForm {
            name: name.into(),
            value,
            op: op.into(),
            restart: None,
        };
        assert!(parse_env_form(form("PORT", "set", "1".into())).is_ok());
        assert!(parse_env_form(form("A B", "set", String::new())).is_err());
        assert!(parse_env_form(form("PORT", "drop", String::new())).is_err());
        assert!(parse_env_form(form("PORT", "set", "x".repeat(MAX_ENV_VALUE_BYTES + 1))).is_err());
    }

    #[test]
    fn release_versions_accept_only_installer_characters() {
        assert!(valid_release("r21"));
        assert!(valid_release("1.2.3+build-4"));
        assert!(!valid_release("../x"));
        assert!(!valid_release(""));
    }
}
