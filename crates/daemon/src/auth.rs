//! Quem está chamando. No socket unix, o uid vem de `SO_PEERCRED` (o kernel, não o cliente); no HTTP,
//! de um token Bearer comparado por SHA-256 em tempo constante. Sem identidade, a requisição não
//! chega ao `Manager`.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use hephaestus_core::actor::Actor;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::config::TokenConfig;
use crate::error::ApiError;

const DIGEST_LEN: usize = 32;
const BEARER_PREFIX: &str = "Bearer ";
const PASSWD_READ_CAP: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    Panel,
    Mcp,
    /// Painel de outro host: só vale na rota de par, nunca em `/v1`.
    Peer,
}

/// Uid do processo do outro lado do socket unix; `None` se o kernel não informou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerUid(pub Option<u32>);

/// O ator que a autenticação resolveu, a caminho dos handlers.
#[derive(Debug, Clone)]
pub struct Authenticated(pub Actor);

/// SHA-256 em hexadecimal minúsculo: o formato do token no arquivo de configuração.
pub fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Lê 64 caracteres hexadecimais minúsculos.
pub fn parse_digest(hex: &str) -> Option<[u8; DIGEST_LEN]> {
    if hex.len() != DIGEST_LEN * 2
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut out = [0u8; DIGEST_LEN];
    for (slot, pair) in out.iter_mut().zip(hex.as_bytes().chunks(2)) {
        let text = std::str::from_utf8(pair).ok()?;
        *slot = u8::from_str_radix(text, 16).ok()?;
    }
    Some(out)
}

/// Comparação sem saída antecipada: o tempo não depende de onde os bytes divergem.
fn constant_time_eq(a: &[u8; DIGEST_LEN], b: &[u8; DIGEST_LEN]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

struct TokenEntry {
    actor: Actor,
    digest: [u8; DIGEST_LEN],
}

pub struct TokenTable(Vec<TokenEntry>);

impl TokenTable {
    /// Os tokens já passaram pela validação da configuração; um inválido aqui é erro de programação
    /// e fica de fora (a tabela fecha em vez de abrir).
    pub fn from_config(tokens: &[TokenConfig]) -> Self {
        let entries = tokens
            .iter()
            .filter_map(|token| {
                let actor = match token.kind {
                    TokenKind::Panel => Actor::panel(&token.name),
                    TokenKind::Mcp => Actor::mcp(&token.name),
                    // Token de par não abre `/v1`: ele só existe na `PeerTable`.
                    TokenKind::Peer => return None,
                }
                .ok()?;
                Some(TokenEntry {
                    actor,
                    digest: parse_digest(&token.sha256)?,
                })
            })
            .collect();
        Self(entries)
    }

    pub fn authenticate(&self, presented: &str) -> Option<Actor> {
        let digest: [u8; DIGEST_LEN] = Sha256::digest(presented.as_bytes()).into();
        let mut found = None;
        for entry in &self.0 {
            if constant_time_eq(&entry.digest, &digest) && found.is_none() {
                found = Some(entry.actor.clone());
            }
        }
        found
    }
}

/// Usuário do SO por uid, lido de um texto no formato do `/etc/passwd`.
pub fn username_for_uid(passwd: &str, uid: u32) -> Option<&str> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _password = fields.next()?;
        let line_uid: u32 = fields.next()?.parse().ok()?;
        (line_uid == uid).then_some(name)
    })
}

pub struct UnixAuth {
    pub allowed_uids: Vec<u32>,
    pub passwd_file: PathBuf,
}

impl UnixAuth {
    fn actor_for(&self, peer: PeerUid) -> Option<Actor> {
        let uid = peer.0?;
        if !self.allowed_uids.contains(&uid) {
            return None;
        }
        let passwd = read_passwd(&self.passwd_file)?;
        Actor::cli(username_for_uid(&passwd, uid)?).ok()
    }
}

fn read_passwd(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(PASSWD_READ_CAP)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

#[derive(Clone)]
pub enum Authenticator {
    Unix(Arc<UnixAuth>),
    Http(Arc<TokenTable>),
    /// Rota de par: o token resolve o host de origem e o papel; o usuário vem no cabeçalho.
    Peer(Arc<crate::peer::PeerTable>),
}

/// Resolve o ator ou responde 401. Corre antes de qualquer rota autenticada.
pub async fn authenticate(
    State(authenticator): State<Authenticator>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let actor = match &authenticator {
        Authenticator::Unix(auth) => {
            let peer = request
                .extensions()
                .get::<ConnectInfo<PeerUid>>()
                .map_or(PeerUid(None), |info| info.0);
            auth.actor_for(peer)
        }
        Authenticator::Http(tokens) => request
            .headers()
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix(BEARER_PREFIX))
            .and_then(|token| tokens.authenticate(token)),
        Authenticator::Peer(peers) => {
            let token = request
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix(BEARER_PREFIX));
            let user = request
                .headers()
                .get(crate::peer::ORIGIN_USER_HEADER)
                .and_then(|value| value.to_str().ok());
            token
                .zip(user)
                .and_then(|(token, user)| peers.authenticate(token, user))
        }
    };
    let actor = actor.ok_or_else(ApiError::unauthorized)?;
    request.extensions_mut().insert(Authenticated(actor));
    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(name: &str, kind: TokenKind, secret: &str) -> TokenConfig {
        TokenConfig {
            name: name.to_string(),
            kind,
            sha256: sha256_hex(secret),
            role: None,
        }
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn digest_round_trips_and_rejects_bad_input() {
        let hex = sha256_hex("x");
        assert!(parse_digest(&hex).is_some());
        assert!(parse_digest(&hex.to_uppercase()).is_none());
        assert!(parse_digest(&hex[1..]).is_none());
        assert!(parse_digest(&format!("{hex}0")).is_none());
        assert!(parse_digest(&"g".repeat(64)).is_none());
    }

    #[test]
    fn token_table_resolves_the_right_actor() {
        let table = TokenTable::from_config(&[
            token("painel", TokenKind::Panel, "s1"),
            token("ci", TokenKind::Mcp, "s2"),
        ]);
        assert_eq!(
            table.authenticate("s1"),
            Some(Actor::Panel("painel".into()))
        );
        assert_eq!(table.authenticate("s2"), Some(Actor::Mcp("ci".into())));
        assert_eq!(table.authenticate("s3"), None);
        assert_eq!(table.authenticate(""), None);
    }

    #[test]
    fn empty_table_authenticates_nobody() {
        assert_eq!(TokenTable::from_config(&[]).authenticate("qualquer"), None);
    }

    #[test]
    fn passwd_lookup_by_uid() {
        let passwd =
            "root:x:0:0:root:/root:/bin/bash\nalice:x:1000:1000::/home/alice:/bin/sh\nmalformed\n";
        assert_eq!(username_for_uid(passwd, 0), Some("root"));
        assert_eq!(username_for_uid(passwd, 1000), Some("alice"));
        assert_eq!(username_for_uid(passwd, 4242), None);
    }

    #[test]
    fn unix_auth_refuses_unlisted_and_unknown_peers() {
        let dir = std::env::temp_dir().join(format!("hph-passwd-{}", std::process::id()));
        std::fs::write(
            &dir,
            "root:x:0:0::/root:/bin/sh\nalice:x:1000:1000::/h:/bin/sh\n",
        )
        .unwrap();
        let auth = UnixAuth {
            allowed_uids: vec![0],
            passwd_file: dir.clone(),
        };
        assert_eq!(
            auth.actor_for(PeerUid(Some(0))),
            Some(Actor::Cli("root".into()))
        );
        assert_eq!(auth.actor_for(PeerUid(Some(1000))), None);
        assert_eq!(auth.actor_for(PeerUid(None)), None);
        std::fs::remove_file(dir).ok();
    }
}
