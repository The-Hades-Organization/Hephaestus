//! Rota de par: um painel de outro host opera esta API por `/peer/v1/...`, com token nomeado de par.
//!
//! O token resolve duas coisas no servidor: o nome do host de origem e o papel (`leitor` ou
//! `operador`). O usuário do painel de origem vem num cabeçalho e só complementa o ator
//! (`peer:<host>/<usuário>`); ele nunca altera o papel. A decisão de acesso continua sendo do Themis,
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

/// Conta os 401 da rota de par por IP de origem e barra quem passa do limite. Sem isso um laço de
/// tokens errados tentaria adivinhar token sem freio, já que o balde de `RateLimiter` só vê quem
/// autenticou.
pub struct AuthFailGuard {
    limit: u32,
    seen: Mutex<HashMap<Option<IpAddr>, (Instant, u32)>>,
}

impl AuthFailGuard {
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            seen: Mutex::new(HashMap::new()),
        }
    }

    fn slot(map: &mut HashMap<Option<IpAddr>, (Instant, u32)>, key: Option<IpAddr>, now: Instant) {
        if map.len() >= GUARD_CAPACITY && !map.contains_key(&key) {
            map.retain(|_, (start, _)| now.duration_since(*start) < WINDOW);
        }
    }

    /// `Err(espera)` se o IP já esgotou as tentativas falhas desta janela.
    pub fn check(&self, key: Option<IpAddr>, now: Instant) -> Result<(), Duration> {
        let map = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        match map.get(&key) {
            Some((start, count)) if now.duration_since(*start) < WINDOW && *count >= self.limit => {
                Err(WINDOW.saturating_sub(now.duration_since(*start)))
            }
            _ => Ok(()),
        }
    }

    pub fn record_failure(&self, key: Option<IpAddr>, now: Instant) {
        let mut map = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        Self::slot(&mut map, key, now);
        // Ainda cheio depois de limpar: soma no balde de transbordo (`None`).
        let key = if map.len() >= GUARD_CAPACITY && !map.contains_key(&key) {
            None
        } else {
            key
        };
        let entry = map.entry(key).or_insert((now, 0));
        if now.duration_since(entry.0) >= WINDOW {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(1);
    }
}

/// IP do cliente: o do socket; se o socket é loopback (o Caddy), o último valor de
/// `X-Forwarded-For`, que é o que o Caddy acrescenta. De fora do loopback o cabeçalho é ignorado.
pub fn client_key(socket: Option<SocketAddr>, forwarded: Option<&str>) -> Option<IpAddr> {
    let ip = socket?.ip();
    let forwarded = forwarded
        .filter(|_| ip.is_loopback())
        .and_then(|value| value.rsplit(',').next())
        .and_then(|last| last.trim().parse::<IpAddr>().ok());
    Some(forwarded.unwrap_or(ip))
}

/// Fica fora da autenticação: barra o IP que esgotou as tentativas falhas (429 + `Retry-After`) e
/// conta cada 401 que a rota devolve.
pub async fn auth_fail_guard(
    State(guard): State<Arc<AuthFailGuard>>,
    request: Request,
    next: Next,
) -> Response {
    let socket = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let forwarded = request
        .headers()
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok());
    let key = client_key(socket, forwarded);
    if let Err(wait) = guard.check(key, Instant::now()) {
        return too_many(wait);
    }
    let response = next.run(request).await;
    if response.status() == StatusCode::UNAUTHORIZED {
        guard.record_failure(key, Instant::now());
    }
    response
}

fn too_many(wait: Duration) -> Response {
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

    #[test]
    fn guard_blocks_one_ip_after_the_limit_and_reopens() {
        let start = Instant::now();
        let guard = AuthFailGuard::new(3);
        let a = Some("203.0.113.9".parse().unwrap());
        let b = Some("203.0.113.10".parse().unwrap());
        for _ in 0..3 {
            assert!(guard.check(a, start).is_ok());
            guard.record_failure(a, start);
        }
        assert!(guard.check(a, start + Duration::from_secs(5)).is_err());
        assert!(guard.check(b, start).is_ok());
        assert!(guard.check(a, start + WINDOW).is_ok());
    }

    #[test]
    fn client_key_trusts_forwarded_for_only_from_loopback() {
        let loopback: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let outside: SocketAddr = "198.51.100.7:5000".parse().unwrap();
        let expect = |ip: &str| Some(ip.parse::<IpAddr>().unwrap());
        assert_eq!(
            client_key(Some(loopback), Some("9.9.9.9, 203.0.113.9")),
            expect("203.0.113.9")
        );
        assert_eq!(
            client_key(Some(outside), Some("203.0.113.9")),
            expect("198.51.100.7")
        );
        assert_eq!(
            client_key(Some(loopback), Some("lixo")),
            expect("127.0.0.1")
        );
        assert_eq!(client_key(None, Some("203.0.113.9")), None);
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
