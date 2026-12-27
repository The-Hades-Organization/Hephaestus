//! A seção `[[peers]]`: nome, URL base, arquivo do token, timeout e, opcionalmente, o certificado
//! esperado do par.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use crate::error::PeerError;
use hephaestus_api::tr;

const MAX_NAME: usize = 64;
const TIMEOUT_RANGE: std::ops::RangeInclusive<u64> = 1..=60;
const DEFAULT_TIMEOUT_SECS: u64 = 5;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerConfig {
    /// Nome curto do par (aparece no seletor de host e na CLI). Letras, números, `.`, `_` e `-`.
    pub name: String,
    /// URL base HTTPS do par, sem caminho (`https://vps-b.example.com`). `http` só em loopback.
    pub url: String,
    /// Arquivo com o token do par (modo 0600, dono do processo ou root).
    pub token_file: PathBuf,
    /// Prazo de cada chamada, em segundos (1 a 60). Não há valor implícito além deste padrão.
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    /// Certificado PEM (do par ou da CA dele) que a conexão aceita. Com ele o cliente confia só
    /// nesse certificado, não nas autoridades públicas: é o pin.
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
}

const fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

impl PeerConfig {
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs)
    }

    /// O nome serve de ator na trilha do par (`peer:<origem>/...` usa o nome deste host, não este).
    pub fn validate(&self) -> Result<(), PeerError> {
        let bad = |why: &str| Err(PeerError::Config(format!("{}: {why}", self.name)));
        if self.name.is_empty()
            || self.name.len() > MAX_NAME
            || !self
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(PeerError::Config(tr!(
                "invalid name: {:?}",
                "nome inválido: {:?}",
                self.name
            )));
        }
        if !TIMEOUT_RANGE.contains(&self.timeout_secs) {
            return bad(tr(
                "timeout_secs must be between 1 and 60",
                "timeout_secs deve ficar entre 1 e 60",
            ));
        }
        validate_url(&self.url).or_else(|why| bad(&why))
    }
}

/// `https://host[:porta]` sem usuário, caminho, query ou fragmento; `http` só para loopback.
fn validate_url(url: &str) -> Result<(), String> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| {
        tr(
            "url must start with https://",
            "url precisa começar com https://",
        )
        .to_string()
    })?;
    if rest.is_empty()
        || rest.contains(['@', '?', '#', '\\'])
        || rest.trim_end_matches('/').contains('/')
    {
        return Err(tr(
            "url must be only scheme, host and port",
            "url deve ser só esquema, host e porta",
        )
        .to_string());
    }
    let host = rest.trim_end_matches('/');
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    match scheme {
        "https" => Ok(()),
        "http" if matches!(name, "127.0.0.1" | "localhost" | "[::1]") => Ok(()),
        "http" => Err(tr(
            "http is only accepted on loopback; use https",
            "http só é aceito em loopback; use https",
        )
        .to_string()),
        _ => Err(tr(
            "url must start with https://",
            "url precisa começar com https://",
        )
        .to_string()),
    }
}

/// A lista de pares, já validada: nomes únicos.
#[derive(Debug, Clone, Default)]
pub struct Peers(Vec<PeerConfig>);

impl Peers {
    pub fn new(list: Vec<PeerConfig>) -> Result<Self, PeerError> {
        let mut seen = HashSet::new();
        for peer in &list {
            peer.validate()?;
            if !seen.insert(peer.name.clone()) {
                return Err(PeerError::Config(tr!(
                    "repeated peer: {}",
                    "par repetido: {}",
                    peer.name
                )));
            }
        }
        Ok(Self(list))
    }

    pub fn get(&self, name: &str) -> Option<&PeerConfig> {
        self.0.iter().find(|peer| peer.name == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &PeerConfig> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(name: &str, url: &str) -> PeerConfig {
        PeerConfig {
            name: name.into(),
            url: url.into(),
            token_file: "/etc/hephaestus/peers/x.token".into(),
            timeout_secs: 5,
            ca_file: None,
        }
    }

    #[test]
    fn accepts_https_and_loopback_http() {
        for url in [
            "https://b.exemplo.dev",
            "https://b.exemplo.dev:8443/",
            "http://127.0.0.1:9000",
        ] {
            assert!(Peers::new(vec![peer("b", url)]).is_ok(), "{url}");
        }
    }

    #[test]
    fn rejects_unsafe_urls() {
        for url in [
            "http://b.exemplo.dev",
            "ftp://b",
            "b.exemplo.dev",
            "https://user@b.exemplo.dev",
            "https://b.exemplo.dev/v1",
            "https://b.exemplo.dev?x=1",
            "https://",
        ] {
            assert!(Peers::new(vec![peer("b", url)]).is_err(), "{url}");
        }
    }

    #[test]
    fn rejects_bad_names_timeouts_and_duplicates() {
        assert!(Peers::new(vec![peer("a b", "https://x")]).is_err());
        assert!(Peers::new(vec![peer("", "https://x")]).is_err());
        let mut slow = peer("b", "https://x");
        slow.timeout_secs = 0;
        assert!(Peers::new(vec![slow.clone()]).is_err());
        slow.timeout_secs = 61;
        assert!(Peers::new(vec![slow]).is_err());
        assert!(Peers::new(vec![peer("b", "https://x"), peer("b", "https://y")]).is_err());
    }
}
