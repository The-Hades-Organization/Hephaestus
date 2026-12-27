//! Login, logout, the session extractor and the CSRF check.
//!
//! The `hph_session` cookie is HttpOnly and SameSite=Strict (Secure by configuration). Every
//! request that changes state (POST, PUT, PATCH, DELETE) requires the `x-csrf-token` header equal
//! to the session's.

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use askama::Template;
use axum::Extension;
use axum::extract::{ConnectInfo, Form, FromRequestParts, Request, State};
use axum::http::header::{COOKIE, RETRY_AFTER, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use hephaestus_api::tr;
use hephaestus_core::actor::Caller;
use hephaestus_core::net::client_ip;
use hephaestus_core::panel::SessionEvent;
use serde::Deserialize;

use crate::error::PanelError;
use crate::session::{SessionInfo, csrf_matches};
use crate::state::{PanelState, new_request_id};

pub const COOKIE_NAME: &str = "hph_session";
pub const CSRF_HEADER: &str = "x-csrf-token";
/// Host that the page was showing when the request was sent. Without the header the local host
/// applies.
pub const HOST_HEADER: &str = "x-host";
const FAILURE_DELAY: Duration = Duration::from_secs(1);
/// Cap of what the login form accepts: names and passwords that are too long never reach argon2.
const MAX_FIELD_LEN: usize = 256;

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage<'a> {
    error: Option<&'a str>,
}

pub async fn login_form() -> Result<Html<String>, PanelError> {
    render_login(None)
}

fn render_login(error: Option<&str>) -> Result<Html<String>, PanelError> {
    LoginPage { error }
        .render()
        .map(Html)
        .map_err(|_| PanelError::Internal)
}

#[derive(Deserialize)]
pub struct LoginForm {
    user: String,
    password: String,
}

pub async fn login(
    State(state): State<PanelState>,
    socket: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok());
    let address = client_ip(socket.map(|Extension(info)| info.0), forwarded);
    match try_login(&state, form, address).await {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn try_login(
    state: &PanelState,
    form: LoginForm,
    address: Option<IpAddr>,
) -> Result<Response, Response> {
    let request_id = new_request_id();
    if form.user.len() > MAX_FIELD_LEN || form.password.len() > MAX_FIELD_LEN {
        return Err(failed_page(
            StatusCode::BAD_REQUEST,
            tr("Wrong user or password.", "Usuário ou senha inválidos."),
        ));
    }
    let attempt = match state.throttle.begin(&form.user, address, Instant::now()) {
        Ok(attempt) => attempt,
        Err(wait) => {
            let mut response = failed_page(
                StatusCode::TOO_MANY_REQUESTS,
                tr(
                    "Too many attempts. Wait a little and try again.",
                    "Muitas tentativas. Espere um pouco e tente de novo.",
                ),
            );
            let secs = wait.as_secs().max(1).to_string();
            if let Ok(value) = HeaderValue::from_str(&secs) {
                response.headers_mut().insert(RETRY_AFTER, value);
            }
            return Err(response);
        }
    };
    let user = form.user.clone();
    if !state.verify_password(&form.user, form.password).await {
        record(state, &user, SessionEvent::LoginFailed, &request_id).await;
        tokio::time::sleep(FAILURE_DELAY).await;
        return Err(failed_page(
            StatusCode::UNAUTHORIZED,
            tr("Wrong user or password.", "Usuário ou senha inválidos."),
        ));
    }
    state.throttle.succeed(&attempt);
    // Without a record in the trail the login is not valid.
    if let Err(error) = record_event(state, &user, SessionEvent::Login, &request_id).await {
        return Err(error.into_response());
    }
    let Some(session) = state.sessions.create(&user, Instant::now()) else {
        return Err(PanelError::Internal.into_response());
    };
    let mut response = Redirect::to("/").into_response();
    if let Ok(value) = HeaderValue::from_str(&session_cookie(
        &session.token,
        state.sessions.ttl(),
        state.secure_cookie,
    )) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    Ok(response)
}

fn failed_page(status: StatusCode, message: &str) -> Response {
    match render_login(Some(message)) {
        Ok(html) => (status, html).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn record_event(
    state: &PanelState,
    user: &str,
    event: SessionEvent,
    request_id: &str,
) -> Result<(), PanelError> {
    let (user, request_id) = (user.to_string(), request_id.to_string());
    state
        .blocking(move |manager| manager.record_session_event(&user, event, &request_id))
        .await
}

/// A failure to record a failed login only goes to the log: the answer to the client does not
/// change.
async fn record(state: &PanelState, user: &str, event: SessionEvent, request_id: &str) {
    if let Err(error) = record_event(state, user, event, request_id).await {
        tracing::error!(?error, "could not write the session event");
    }
}

pub fn session_cookie(token: &str, ttl: Duration, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{secure}",
        ttl.as_secs()
    )
}

fn clear_cookie(secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{secure}")
}

pub async fn logout(State(state): State<PanelState>, session: Session) -> Response {
    state.sessions.remove(&session.token);
    record(
        &state,
        &session.info.user,
        SessionEvent::Logout,
        &new_request_id(),
    )
    .await;
    let mut response = ([("hx-redirect", "/login")], Redirect::to("/login")).into_response();
    if let Ok(value) = HeaderValue::from_str(&clear_cookie(state.secure_cookie)) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    response
}

/// Valid session of the request. Without it, whoever asks for a page goes to the login; the
/// extractor never lets the route go on without identity (fails closed).
pub struct Session {
    pub info: SessionInfo,
    token: String,
}

impl Session {
    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    pub fn caller(&self) -> Result<Caller, PanelError> {
        PanelState::caller(&self.info.user, new_request_id()).map_err(PanelError::from)
    }
}

pub struct NeedsLogin;

impl IntoResponse for NeedsLogin {
    fn into_response(self) -> Response {
        Redirect::to("/login").into_response()
    }
}

pub(crate) fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value.to_string())
}

impl FromRequestParts<PanelState> for Session {
    type Rejection = NeedsLogin;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &PanelState,
    ) -> Result<Self, Self::Rejection> {
        let token = cookie_token(&parts.headers).ok_or(NeedsLogin)?;
        let info = state
            .sessions
            .lookup(&token, Instant::now())
            .ok_or(NeedsLogin)?;
        Ok(Self { info, token })
    }
}

fn changes_state(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Layer of the authenticated routes: a method that changes state without a session or without the
/// right CSRF token gets 403.
pub async fn csrf_guard(State(state): State<PanelState>, request: Request, next: Next) -> Response {
    if changes_state(request.method()) {
        let valid = cookie_token(request.headers())
            .and_then(|token| state.sessions.lookup(&token, Instant::now()))
            .is_some_and(|info| {
                request
                    .headers()
                    .get(CSRF_HEADER)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|given| csrf_matches(&info.csrf, given))
            });
        if !valid {
            return PanelError::Forbidden.into_response();
        }
        if !host_matches(&state, &request) {
            return PanelError::Forbidden.into_response();
        }
    }
    next.run(request).await
}

/// Was the page that sent the request showing the same host that the session has now? Switching
/// host in another tab must not make a button of the old page act on the new host. The switch
/// itself and the logout do not depend on the host.
fn host_matches(state: &PanelState, request: &Request) -> bool {
    let path = request.uri().path();
    if path == "/host" || path == "/logout" {
        return true;
    }
    let Some(info) = cookie_token(request.headers())
        .and_then(|token| state.sessions.lookup(&token, Instant::now()))
    else {
        return false;
    };
    let shown = request
        .headers()
        .get(HOST_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    shown == info.host.as_deref().unwrap_or_default()
}

#[derive(Deserialize)]
pub struct HostForm {
    host: String,
}

/// Selects the session's host: empty is the local one; anything else must be a peer from the
/// config.
pub async fn select_host(
    State(state): State<PanelState>,
    session: Session,
    Form(form): Form<HostForm>,
) -> Result<Response, PanelError> {
    let host = match form.host.as_str() {
        "" => None,
        name if state.peer(name).is_some() => Some(name.to_string()),
        _ => return Err(PanelError::Invalid),
    };
    if !state
        .sessions
        .set_host(session.token(), host, Instant::now())
    {
        return Err(PanelError::Forbidden);
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert("hx-redirect", HeaderValue::from_static("/"));
    Ok(response)
}
