//! Rota de par: um painel de outro host opera esta API por `/peer/v1/...`, com token nomeado de par.
//!
//! O token resolve duas coisas no servidor: o nome do host de origem e o papel (`leitor` ou
//! `operador`). O usuário do painel de origem vem num cabeçalho e só complementa o ator
//! (`peer:<host>/<usuário>`); ele nunca altera o papel. A decisão de acesso continua sendo do Strig,
//! no `Manager`, e a trilha deste host registra quem agiu e de onde.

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
use hephaestus_core::actor::{Actor, PeerRole};
use hephaestus_core::net::client_ip;

use crate::auth::{TokenKind, parse_digest, sha256_hex};
use crate::config::TokenConfig;
use crate::error::ApiError;

/// Cabeçalho em que o painel de origem diz qual usuário dele agiu.
pub const ORIGIN_USER_HEADER: &str = "x-hephaestus-origin-user";

const DIGEST_LEN: usize = 32;
const WINDOW: Duration = Duration::from_secs(60);

struct PeerEntry {
    host: String,
    role: PeerRole,
    digest: [u8; DIGEST_LEN],
}

/// Os tokens de par, em hash. Separada da `TokenTable` de `/v1`: um token de par não abre a API
/// completa e um token de painel ou MCP não abre a rota de par.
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

    /// O ator do par, ou `None` com token desconhecido ou usuário fora do formato.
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

/// Janela fixa de um minuto, somando todos os pares que autenticaram. Protege o `Manager` de um laço
/// de pedidos; quem erra token é contado à parte, por IP, em `AuthFailGuard`.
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

    /// `Ok` se cabe; senão, quanto falta para a janela virar.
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

/// Tentativas sem token válido por minuto e por IP de origem, antes de responder 429.
pub const AUTH_FAIL_LIMIT: u32 = 20;
/// Quantos IPs o guarda lembra; cheio, os de janela vencida saem e, se ainda cheio, o IP novo
/// divide um balde de transbordo (nunca cresce sem teto).
const GUARD_CAPACITY: usize = 4096;

type Window = (Instant, u32);

/// Conta, por IP de origem, os 401 de uma rota sem outra autenticação antes dela (a de par e a do
/// webhook) e barra quem passa do limite. Sem isso um laço de credenciais erradas tentaria sem
/// freio, já que o balde de `RateLimiter` só vê quem autenticou.
///
/// A vaga é reservada antes de atender e devolvida se a resposta não for 401: pedidos em paralelo
/// não passam todos pela checagem antes de a primeira falha ser contada.
pub struct AuthFailGuard {
    limit: u32,
    seen: Mutex<HashMap<Option<IpAddr>, Window>>,
}

/// Vaga de um pedido em andamento. Largada sem [`Reservation::fail`], volta para o balde.
pub struct Reservation {
    guard: Arc<AuthFailGuard>,
    key: Option<IpAddr>,
    start: Instant,
    failed: bool,
}

impl Reservation {
    /// A credencial era inválida: a vaga fica gasta até a janela virar.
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

    /// Reserva uma vaga, ou `Err(espera)` se o IP já gastou as desta janela.
    pub fn begin(
        self: &Arc<Self>,
        key: Option<IpAddr>,
        now: Instant,
    ) -> Result<Reservation, Duration> {
        let mut map = self.lock();
        if map.len() >= GUARD_CAPACITY && !map.contains_key(&key) {
            map.retain(|_, (start, _)| now.duration_since(*start) < WINDOW);
        }
        // Ainda cheio depois de limpar: o IP novo divide o balde de transbordo (`None`), tanto para
        // conferir quanto para contar.
        let key = if map.len() >= GUARD_CAPACITY && !map.contains_key(&key) {
            None
        } else {
            key
        };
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

/// IP de origem do pedido, pela regra de [`client_ip`].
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

/// Fica fora da autenticação: barra o IP que esgotou as tentativas falhas (429 + `Retry-After`) e
/// conta cada 401 que a rota devolve.
pub async fn auth_fail_guard(
    State(guard): State<Arc<AuthFailGuard>>,
    request: Request,
    next: Next,
) -> Response {
    let reservation = match guard.begin(request_ip(&request), Instant::now()) {
        Ok(reservation) => reservation,
        Err(wait) => return too_many(wait),
    };
    let response = next.run(request).await;
    if response.status() == StatusCode::UNAUTHORIZED {
        reservation.fail();
    }
    response
}

pub(crate) fn too_many(wait: Duration) -> Response {
    let mut response =
        ApiError::new(ErrorCode::RateLimited, "pedidos demais; tente de novo").into_response();
    let seconds = wait.as_secs().max(1).to_string();
    if let Ok(value) = HeaderValue::from_str(&seconds) {
        response.headers_mut().insert(RETRY_AFTER, value);
    }
    response
}

pub async fn rate_limit(
    State(limiter): State<Arc<RateLimiter>>,
    request: Request,
    next: Next,
) -> Response {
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
            Some(crate::config::PeerRoleConfig::Operador),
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
    fn a_full_map_still_limits_new_ips_through_the_shared_bucket() {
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
        assert!(guard.begin(fresh, now + WINDOW).is_ok());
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
