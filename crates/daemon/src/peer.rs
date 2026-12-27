//! Peer route: a panel on another host operates this API through `/peer/v1/...`, with a named peer token.
//!
//! The token settles two things on the server: the name of the origin host and the role (`reader` or
//! `operator`). The user of the origin panel comes in a header and only completes the actor
//! (`peer:<host>/<user>`); it never changes the role. The access decision is still Strig's, in the `Manager`,
//! and this host's trail records who acted and from where.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use hephaestus_core::actor::{Actor, PeerRole};
use hephaestus_core::net::client_ip;

use crate::auth::{TokenKind, parse_digest, sha256_hex};
use crate::config::TokenConfig;
use crate::error::ApiError;

/// Header in which the origin panel says which of its users acted.
pub const ORIGIN_USER_HEADER: &str = "x-hephaestus-origin-user";

const DIGEST_LEN: usize = 32;
const WINDOW: Duration = Duration::from_secs(60);

struct PeerEntry {
    host: String,
    role: PeerRole,
    digest: [u8; DIGEST_LEN],
}

/// The peer tokens, hashed. Separate from the `TokenTable` of `/v1`: a peer token does not open the full API
/// and a panel or MCP token does not open the peer route.
pub struct PeerTable(Vec<PeerEntry>);

impl PeerTable {
    pub fn from_config(tokens: &[TokenConfig]) -> Self {
        Self(
            tokens
                .iter()
                .filter(|token| token.kind == TokenKind::Peer)
                .filter_map(|token| {
                    Some(PeerEntry {
                        host: token.name.clone(),
                        role: token.peer_role(),
                        digest: parse_digest(&token.sha256)?,
                    })
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The peer's actor, or `None` for an unknown token or a badly formed user.
    pub fn authenticate(&self, presented: &str, user: &str) -> Option<Actor> {
        let digest = parse_digest(&sha256_hex(presented))?;
        let mut found: Option<&PeerEntry> = None;
        for entry in &self.0 {
            let equal = entry
                .digest
                .iter()
                .zip(&digest)
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0;
            if equal && found.is_none() {
                found = Some(entry);
            }
        }
        let entry = found?;
        Actor::peer(&entry.host, user, entry.role).ok()
    }
}

/// Fixed window of one minute, summed over all authenticated peers. Protects the `Manager` from a loop of
/// requests; wrong tokens are counted separately, per IP, in `AuthFailGuard`.
pub struct RateLimiter {
    limit: u32,
    window: Mutex<(Instant, u32)>,
}

impl RateLimiter {
    pub fn new(limit: u32, now: Instant) -> Self {
        Self {
            limit,
            window: Mutex::new((now, 0)),
        }
    }

    /// `Ok` if it fits; otherwise, the time left until the window turns.
    pub fn check(&self, now: Instant) -> Result<(), Duration> {
        let mut window = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if now.duration_since(window.0) >= WINDOW {
            *window = (now, 0);
        }
        if window.1 >= self.limit {
            return Err(WINDOW.saturating_sub(now.duration_since(window.0)));
        }
        window.1 += 1;
        Ok(())
    }
}

/// Attempts without a valid token per minute and per origin IP, before answering 429.
pub const AUTH_FAIL_LIMIT: u32 = 20;
/// How many IPs the guard remembers; when full, those with an expired window leave and, if it is still full,
/// the one with the oldest window gives its place to the new one (it never grows without a limit).
const GUARD_CAPACITY: usize = 4096;

type Window = (Instant, u32);

/// Counts the 401s of the peer route per origin IP and blocks whoever goes over the limit. Without it a loop
/// of wrong tokens could try freely, since the `RateLimiter` bucket only sees who authenticated.
///
/// The slot is reserved before the token is checked and given back as soon as it is accepted: parallel
/// requests do not all pass the check before the first failure is counted, and whoever authenticates is not
/// limited by the number of requests in flight.
pub struct AuthFailGuard {
    limit: u32,
    seen: Mutex<HashMap<Option<IpAddr>, Window>>,
}

/// Slot of a request in flight. Dropped without [`Reservation::fail`], it returns to the bucket.
pub struct Reservation {
    guard: Arc<AuthFailGuard>,
    key: Option<IpAddr>,
    start: Instant,
    failed: bool,
}

impl Reservation {
    /// The credential was invalid: the slot stays spent until the window turns.
    pub fn fail(mut self) {
        self.failed = true;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.failed {
            return;
        }
        let mut map = self.guard.lock();
        if let Some(entry) = map.get_mut(&self.key).filter(|e| e.0 == self.start) {
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                map.remove(&self.key);
            }
        }
    }
}

impl AuthFailGuard {
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            seen: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Option<IpAddr>, Window>> {
        self.seen.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Reserves a slot, or `Err(wait)` if the IP has already spent those of this window.
    pub fn begin(
        self: &Arc<Self>,
        key: Option<IpAddr>,
        now: Instant,
    ) -> Result<Reservation, Duration> {
        let mut map = self.lock();
        if map.len() >= GUARD_CAPACITY && !map.contains_key(&key) {
            map.retain(|_, (start, _)| now.duration_since(*start) < WINDOW);
        }
        // Still full after the cleanup: the oldest window leaves. One bucket shared by the new IPs would also
        // block a peer with the right token.
        if map.len() >= GUARD_CAPACITY && !map.contains_key(&key) {
            let oldest = map.iter().min_by_key(|(_, e)| e.0).map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                map.remove(&oldest);
            }
        }
        let entry = map.entry(key).or_insert((now, 0));
        if now.duration_since(entry.0) >= WINDOW {
            *entry = (now, 0);
        }
        if entry.1 >= self.limit {
            return Err(WINDOW.saturating_sub(now.duration_since(entry.0)));
        }
        entry.1 += 1;
        Ok(Reservation {
            guard: Arc::clone(self),
            key,
            start: entry.0,
            failed: false,
        })
    }
}

/// Origin IP of the request, by the rule of [`client_ip`].
pub(crate) fn request_ip(request: &Request) -> Option<IpAddr> {
    let socket = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let forwarded = request
        .headers()
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok());
    client_ip(socket, forwarded)
}

/// The request's slot, handed by [`auth_fail_guard`] to whatever runs after the authentication.
#[derive(Clone)]
struct PendingAuth(Arc<Mutex<Option<Reservation>>>);

impl PendingAuth {
    fn take(&self) -> Option<Reservation> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

/// Sits outside the authentication: blocks the IP that used up its failed attempts (429 + `Retry-After`) and
/// counts each 401 that the route returns.
pub async fn auth_fail_guard(
    State(guard): State<Arc<AuthFailGuard>>,
    mut request: Request,
    next: Next,
) -> Response {
    let pending = match guard.begin(request_ip(&request), Instant::now()) {
        Ok(reservation) => PendingAuth(Arc::new(Mutex::new(Some(reservation)))),
        Err(wait) => return too_many(wait),
    };
    request.extensions_mut().insert(pending.clone());
    let response = next.run(request).await;
    if response.status() == StatusCode::UNAUTHORIZED
        && let Some(reservation) = pending.take()
    {
        reservation.fail();
    }
    response
}

pub(crate) fn too_many(wait: Duration) -> Response {
    let mut response = ApiError::new(
        ErrorCode::RateLimited,
        tr(
            "too many requests; try again",
            "pedidos demais; tente de novo",
        ),
    )
    .into_response();
    let seconds = wait.as_secs().max(1).to_string();
    if let Ok(value) = HeaderValue::from_str(&seconds) {
        response.headers_mut().insert(RETRY_AFTER, value);
    }
    response
}

pub async fn rate_limit(
    State(limiter): State<Arc<RateLimiter>>,
    mut request: Request,
    next: Next,
) -> Response {
    // Only runs after the authentication: the token was valid, so the guard's slot is returned now.
    if let Some(pending) = request.extensions_mut().remove::<PendingAuth>() {
        drop(pending.take());
    }
    match limiter.check(Instant::now()) {
        Ok(()) => next.run(request).await,
        Err(wait) => too_many(wait),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer_token(
        name: &str,
        secret: &str,
        role: Option<crate::config::PeerRoleConfig>,
    ) -> TokenConfig {
        TokenConfig {
            name: name.to_string(),
            kind: TokenKind::Peer,
            sha256: sha256_hex(secret),
            role,
        }
    }

    #[test]
    fn token_gives_host_and_user_and_defaults_to_reader() {
        let table = PeerTable::from_config(&[peer_token("vps-b", "s1", None)]);
        let actor = table.authenticate("s1", "alice").unwrap();
        assert_eq!(actor.to_string(), "peer:vps-b/alice");
        assert!(matches!(
            actor,
            Actor::Peer {
                role: PeerRole::Reader,
                ..
            }
        ));
    }

    #[test]
    fn operator_role_comes_from_the_token_only() {
        let table = PeerTable::from_config(&[peer_token(
            "vps-b",
            "s1",
            Some(crate::config::PeerRoleConfig::Operator),
        )]);
        let actor = table.authenticate("s1", "x").unwrap();
        assert!(matches!(
            actor,
            Actor::Peer {
                role: PeerRole::Operator,
                ..
            }
        ));
    }

    #[test]
    fn unknown_token_and_bad_user_are_refused() {
        let table = PeerTable::from_config(&[peer_token("vps-b", "s1", None)]);
        assert!(table.authenticate("outro", "alice").is_none());
        assert!(table.authenticate("s1", "").is_none());
        assert!(table.authenticate("s1", "a/b").is_none());
        assert!(
            PeerTable::from_config(&[])
                .authenticate("s1", "u")
                .is_none()
        );
    }

    #[test]
    fn panel_and_mcp_tokens_are_not_peer_tokens() {
        let mut token = peer_token("painel", "s1", None);
        token.kind = TokenKind::Panel;
        assert!(PeerTable::from_config(&[token]).is_empty());
    }

    fn ip(text: &str) -> Option<IpAddr> {
        Some(text.parse().unwrap())
    }

    #[test]
    fn guard_blocks_one_ip_after_the_limit_and_reopens() {
        let start = Instant::now();
        let guard = Arc::new(AuthFailGuard::new(3));
        let (a, b) = (ip("203.0.113.9"), ip("203.0.113.10"));
        for _ in 0..3 {
            guard.begin(a, start).unwrap().fail();
        }
        assert!(guard.begin(a, start + Duration::from_secs(5)).is_err());
        assert!(guard.begin(b, start).is_ok());
        assert!(guard.begin(a, start + WINDOW).is_ok());
    }

    #[test]
    fn requests_in_flight_count_against_the_limit_until_they_succeed() {
        let now = Instant::now();
        let guard = Arc::new(AuthFailGuard::new(3));
        let a = ip("203.0.113.9");
        let burst: Vec<_> = (0..3).map(|_| guard.begin(a, now).unwrap()).collect();
        assert!(guard.begin(a, now).is_err());
        drop(burst);
        for _ in 0..50 {
            assert!(guard.begin(a, now).is_ok(), "sucesso não gasta vaga");
        }
    }

    #[test]
    fn a_full_map_limits_each_new_ip_on_its_own() {
        let now = Instant::now();
        let guard = Arc::new(AuthFailGuard::new(3));
        for n in 0..u32::try_from(GUARD_CAPACITY).unwrap() {
            let key = Some(IpAddr::from(std::net::Ipv4Addr::from(n)));
            guard.begin(key, now).unwrap().fail();
        }
        let fresh = ip("203.0.113.9");
        for _ in 0..3 {
            guard.begin(fresh, now).unwrap().fail();
        }
        assert!(guard.begin(fresh, now).is_err());
        assert!(guard.begin(ip("203.0.113.10"), now).is_ok());
        assert!(guard.lock().len() <= GUARD_CAPACITY);
    }

    #[test]
    fn limiter_blocks_past_the_limit_and_reopens_with_the_window() {
        let start = Instant::now();
        let limiter = RateLimiter::new(2, start);
        assert!(limiter.check(start).is_ok());
        assert!(limiter.check(start).is_ok());
        let wait = limiter.check(start + Duration::from_secs(10)).unwrap_err();
        assert_eq!(wait, Duration::from_secs(50));
        assert!(limiter.check(start + WINDOW).is_ok());
    }
}
