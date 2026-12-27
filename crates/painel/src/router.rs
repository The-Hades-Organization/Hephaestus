//! The panel router. It has no `fallback` of its own: the daemon's already exists and two fallbacks
//! in the merge panic. Routes without a session: login and assets; the rest requires `Session`.

use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};

use crate::auth::{cookie_token, csrf_guard, login, login_form, logout, select_host};
use crate::declarative_screens;
use crate::domain_screens;
use crate::env_history_screens;
use crate::error::{ActiveTab, ErrorKind, ErrorText, PanelError};
use crate::hosts_screens;
use crate::state::PanelState;
use crate::{
    app_screens, availability_screens, event_screens, global_screens, ops_screens, screens,
};

const MAX_BODY_BYTES: usize = 16 * 1024;
/// A pasted `hephaestus.toml`, already form-encoded (up to 3 bytes per character).
const MAX_CONFIG_FORM_BYTES: usize = 3 * 64 * 1024 + 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

pub fn router(state: PanelState) -> Router {
    let authenticated = Router::new()
        .route("/", get(screens::fleet))
        .route(
            "/new-app",
            get(app_screens::new_app_form).post(app_screens::new_app),
        )
        .route("/apps/{name}", get(screens::app))
        .route("/apps/{name}/database", get(app_screens::database))
        .route(
            "/apps/{name}/database/provision",
            post(app_screens::provision),
        )
        .route("/apps/{name}/database/backup", post(app_screens::backup))
        .route("/apps/{name}/database/restore", post(app_screens::restore))
        .route("/apps/{name}/aliases", post(app_screens::alias_add))
        .route(
            "/apps/{name}/aliases/remove",
            post(app_screens::alias_remove),
        )
        .route(
            "/apps/{name}/deploy-strategy",
            post(app_screens::strategy_set),
        )
        .route(
            "/apps/{name}/deploy-options",
            post(app_screens::options_set),
        )
        .route("/apps/{name}/limits", post(app_screens::limits_set))
        .route("/apps/{name}/headers", post(app_screens::header_set))
        .route(
            "/apps/{name}/headers/remove",
            post(app_screens::header_remove),
        )
        .route("/apps/{name}/remove", post(app_screens::remove_app))
        .route("/apps/{name}/config", get(declarative_screens::export))
        .route(
            "/apps/{name}/config/hephaestus.toml",
            get(declarative_screens::export_download),
        )
        .route("/declarative", get(declarative_screens::page))
        .route(
            "/declarative/plan",
            post(declarative_screens::plan).layer(DefaultBodyLimit::max(MAX_CONFIG_FORM_BYTES)),
        )
        .route(
            "/declarative/apply",
            post(declarative_screens::apply).layer(DefaultBodyLimit::max(MAX_CONFIG_FORM_BYTES)),
        )
        .route("/apps/{name}/metrics", get(screens::metrics))
        .route(
            "/apps/{name}/health",
            get(availability_screens::availability),
        )
        .route("/apps/{name}/events", get(event_screens::events))
        .route("/apps/{name}/logs", get(ops_screens::logs_page))
        .route("/apps/{name}/logs/stream", get(ops_screens::logs_stream))
        .route("/apps/{name}/releases", get(ops_screens::releases))
        .route(
            "/apps/{name}/releases/pull",
            post(ops_screens::pull_release),
        )
        .route("/apps/{name}/rollback", post(ops_screens::rollback))
        .route("/apps/{name}/domain", post(ops_screens::domain))
        .route("/apps/{name}/domains", get(domain_screens::app_domains))
        .route(
            "/apps/{name}/env",
            get(ops_screens::env).post(ops_screens::env_edit),
        )
        .route(
            "/apps/{name}/env/versions/{version}",
            get(env_history_screens::version),
        )
        .route(
            "/apps/{name}/env/rollback",
            post(env_history_screens::rollback),
        )
        .route("/apps/{name}/scale", post(app_screens::scale))
        .route("/apps/{name}/{action}", post(screens::control))
        .route("/domains", get(domain_screens::domains))
        .route("/databases", get(global_screens::banks))
        .route("/access", get(global_screens::access))
        .route("/system", get(global_screens::system))
        .route("/audit", get(screens::audit))
        .route("/audit/export", get(screens::audit_export))
        .route("/audit/{id}", get(screens::audit_entry))
        .route("/host", post(select_host))
        .route("/hosts", get(hosts_screens::hosts))
        .route("/logout", post(logout))
        .layer(middleware::from_fn_with_state(state.clone(), peer_scope))
        .layer(middleware::from_fn_with_state(state.clone(), csrf_guard));
    Router::new()
        .route("/login", get(login_form).post(login))
        .route("/assets/htmx.min.js", get(htmx))
        .route("/assets/htmx-ext-sse.js", get(htmx_sse))
        .route("/assets/painel.css", get(css))
        .route("/assets/favicon.svg", get(favicon))
        .route("/assets/fonts/{file}", get(font))
        .merge(authenticated)
        .merge(former_addresses())
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(timeout))
        .layer(middleware::from_fn(htmx_errors))
        .layer(middleware::from_fn_with_state(state.clone(), logged_errors))
        .with_state(state)
}

/// Pages that had a Portuguese address up to 0.2: a bookmark still opens, now at the current one.
/// Only pages: a form of the older version belongs to a session that ended with the old daemon.
fn former_addresses() -> Router<PanelState> {
    [
        "/apps/nova",
        "/apps/{name}/banco",
        "/apps/{name}/metricas",
        "/apps/{name}/saude",
        "/apps/{name}/eventos",
        "/apps/{name}/env/versoes/{version}",
        "/declarativo",
        "/bancos",
        "/acessos",
        "/sistema",
        "/auditoria",
        "/auditoria/exportar",
        "/auditoria/{id}",
    ]
    .into_iter()
    .fold(Router::new(), |router, path| router.route(path, get(moved)))
}

async fn moved(uri: Uri) -> Response {
    let Some(mut address) = current_address(uri.path()) else {
        return PanelError::NotFound.into_response();
    };
    if let Some(query) = uri.query() {
        address.push('?');
        address.push_str(query);
    }
    // Not stored by the browser: after going back to 0.2 the former address is the one that exists.
    ([(CACHE_CONTROL, "no-store")], Redirect::permanent(&address)).into_response()
}

/// Every segment comes from the request path as it was sent, still percent-encoded, and the result
/// starts with a fixed segment, so it cannot lead to another host.
fn current_address(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    Some(match parts.as_slice() {
        ["apps", "nova"] => "/new-app".to_string(),
        ["apps", name, "banco"] => format!("/apps/{name}/database"),
        ["apps", name, "metricas"] => format!("/apps/{name}/metrics"),
        ["apps", name, "saude"] => format!("/apps/{name}/health"),
        ["apps", name, "eventos"] => format!("/apps/{name}/events"),
        ["apps", name, "env", "versoes", version] => format!("/apps/{name}/env/versions/{version}"),
        ["declarativo"] => "/declarative".to_string(),
        ["bancos"] => "/databases".to_string(),
        ["acessos"] => "/access".to_string(),
        ["sistema"] => "/system".to_string(),
        ["auditoria"] => "/audit".to_string(),
        ["auditoria", "exportar"] => "/audit/export".to_string(),
        ["auditoria", id] => format!("/audit/{id}"),
        _ => return None,
    })
}

/// With a peer selected only the screens that the peer serves (`/peer/v1`) open; the rest would
/// touch the local host while thinking it is the peer. Closed list: a new route starts out refused
/// for peers.
async fn peer_scope(
    axum::extract::State(state): axum::extract::State<PanelState>,
    request: Request,
    next: Next,
) -> Response {
    let on_peer = cookie_token(request.headers())
        .and_then(|token| state.sessions.lookup(&token, std::time::Instant::now()))
        .is_some_and(|info| info.host.is_some());
    if on_peer && !peer_serves(request.method(), request.uri().path()) {
        return PanelError::LocalOnly.into_response();
    }
    next.run(request).await
}

fn peer_serves(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    match (method, parts.as_slice()) {
        (&Method::POST, ["host"] | ["logout"]) => true,
        (&Method::POST, ["apps", _, "start" | "stop" | "restart"]) => true,
        (&Method::GET, [""] | ["system" | "audit" | "hosts" | "databases" | "domains"]) => true,
        (&Method::GET, ["audit", "export"]) => true,
        (&Method::GET, ["audit", id]) => id.chars().all(|c| c.is_ascii_digit()),
        (&Method::GET, ["apps", _]) => true,
        (
            &Method::GET,
            [
                "apps",
                _,
                "metrics" | "health" | "events" | "database" | "domains",
            ],
        ) => true,
        _ => false,
    }
}

/// Full-page error with a logged-in user: rebuilds the page with the logged-in layout (active tab
/// and Sign out). htmx requests are left out (they get only the text, in `htmx_errors`).
async fn logged_errors(
    axum::extract::State(state): axum::extract::State<PanelState>,
    request: Request,
    next: Next,
) -> Response {
    let htmx = request.headers().contains_key("hx-request");
    let info = cookie_token(request.headers())
        .and_then(|token| state.sessions.lookup(&token, std::time::Instant::now()));
    let path = request.uri().path();
    let tab = [
        ("/domains", ActiveTab::Domains),
        ("/databases", ActiveTab::Banks),
        ("/audit", ActiveTab::Audit),
        ("/access", ActiveTab::Access),
        ("/system", ActiveTab::System),
    ]
    .into_iter()
    .find_map(|(prefix, tab)| path.starts_with(prefix).then_some(tab))
    .unwrap_or(ActiveTab::Fleet);
    let response = next.run(request).await;
    match (response.extensions().get::<ErrorKind>().copied(), info) {
        (Some(ErrorKind(error)), Some(info)) if !htmx => error.page(state.chrome(&info), tab),
        _ => response,
    }
}

/// An htmx request gets only the text of the message: htmx puts it in the `#msg` region, where a
/// whole page is of no use.
async fn htmx_errors(request: Request, next: Next) -> Response {
    let htmx = request.headers().contains_key("hx-request");
    let response = next.run(request).await;
    match response.extensions().get::<ErrorText>().copied() {
        Some(ErrorText(text)) if htmx => (response.status(), text).into_response(),
        _ => response,
    }
}

async fn timeout(request: Request, next: Next) -> Response {
    // The timeout covers until the response exists; the body of the logs SSE runs after it and has
    // its own maximum duration.
    match tokio::time::timeout(REQUEST_TIMEOUT, next.run(request)).await {
        Ok(response) => response,
        Err(_) => PanelError::Unavailable.into_response(),
    }
}

fn asset(content_type: &'static str, body: &'static [u8]) -> Response {
    (
        [
            (CONTENT_TYPE, content_type),
            (CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

async fn htmx() -> Response {
    asset(
        "text/javascript; charset=utf-8",
        include_bytes!("../assets/htmx.min.js"),
    )
}

async fn htmx_sse() -> Response {
    asset(
        "text/javascript; charset=utf-8",
        include_bytes!("../assets/htmx-ext-sse.js"),
    )
}

async fn css() -> Response {
    asset(
        "text/css; charset=utf-8",
        include_bytes!("../assets/painel.css"),
    )
}

async fn favicon() -> Response {
    asset("image/svg+xml", include_bytes!("../assets/favicon.svg"))
}

/// Only the three embedded fonts; any other name is 404 (no path coming from the client).
async fn font(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    let body: &'static [u8] = match file.as_str() {
        "Marcellus-400.woff2" => include_bytes!("../assets/fonts/Marcellus-400.woff2"),
        "Figtree-Variable.woff2" => include_bytes!("../assets/fonts/Figtree-Variable.woff2"),
        "GeistMono-Variable.woff2" => include_bytes!("../assets/fonts/GeistMono-Variable.woff2"),
        _ => return (StatusCode::NOT_FOUND, PanelError::NotFound.message()).into_response(),
    };
    asset("font/woff2", body)
}

#[cfg(test)]
mod tests {
    use axum::http::Method;

    use super::{current_address, peer_serves};

    #[test]
    fn former_addresses_lead_to_the_current_ones() {
        for (former, current) in [
            ("/apps/nova", "/new-app"),
            ("/apps/web/saude", "/apps/web/health"),
            ("/apps/web/env/versoes/3", "/apps/web/env/versions/3"),
            ("/auditoria/exportar", "/audit/export"),
            ("/auditoria/12", "/audit/12"),
            ("/auditoria/%2F%2Fexample.com", "/audit/%2F%2Fexample.com"),
        ] {
            assert_eq!(current_address(former).as_deref(), Some(current));
        }
        assert_eq!(current_address("/apps/web"), None);
    }

    #[test]
    fn a_peer_serves_reads_and_app_control_and_nothing_that_needs_local_files() {
        for (method, path) in [
            (Method::GET, "/"),
            (Method::GET, "/hosts"),
            (Method::GET, "/databases"),
            (Method::GET, "/apps/web"),
            (Method::GET, "/apps/web/health"),
            (Method::POST, "/apps/web/restart"),
            (Method::POST, "/host"),
        ] {
            assert!(peer_serves(&method, path), "{method} {path}");
        }
        for (method, path) in [
            (Method::GET, "/new-app"),
            (Method::GET, "/apps/web/logs"),
            (Method::POST, "/apps/web/remove"),
            (Method::POST, "/apps/web/scale"),
            (Method::POST, "/apps/web/env"),
            (Method::GET, "/audit/abc"),
        ] {
            assert!(!peer_serves(&method, path), "{method} {path}");
        }
    }
}
