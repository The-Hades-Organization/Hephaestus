//! Sessões do painel em memória e o limite de tentativas de login.
//!
//! O token do cookie nunca fica guardado: a chave do mapa é o SHA-256 dele. Sessões se perdem no
//! reinício do daemon (decisão documentada). Todo método recebe o `Instant` atual, o que deixa o
//! tempo sob controle dos testes.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const TOKEN_BYTES: usize = 32;
type Key = [u8; 32];

/// O que o painel sabe de uma sessão válida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub user: String,
    pub csrf: String,
    /// Par selecionado na barra; `None` é o host local.
    pub host: Option<String>,
}

struct Entry {
    info: SessionInfo,
    expires: Instant,
}

/// Token do cookie e token CSRF recém-criados.
#[derive(Debug, Clone)]
pub struct NewSession {
    pub token: String,
    pub csrf: String,
}

pub struct SessionStore {
    entries: Mutex<HashMap<Key, Entry>>,
    ttl: Duration,
    max_sessions: usize,
}

impl SessionStore {
    pub fn new(ttl: Duration, max_sessions: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
            max_sessions: max_sessions.max(1),
        }
    }

    pub const fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Cria uma sessão. Com o teto cheio, descarta as expiradas e, se ainda não couber, a mais
    /// antiga: quem entra agora não fica de fora por causa de sessões esquecidas.
    pub fn create(&self, user: &str, now: Instant) -> Option<NewSession> {
        let token = random_hex()?;
        let csrf = random_hex()?;
        let mut entries = self.lock();
        entries.retain(|_, entry| entry.expires > now);
        if entries.len() >= self.max_sessions {
            let oldest = entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires)
                .map(|(key, _)| *key);
            if let Some(key) = oldest {
                entries.remove(&key);
            }
        }
        entries.insert(
            digest(&token),
            Entry {
                info: SessionInfo {
                    user: user.to_string(),
                    csrf: csrf.clone(),
                    host: None,
                },
                expires: now + self.ttl,
            },
        );
        Some(NewSession { token, csrf })
    }

    /// A sessão do token, se ainda vale. Expirada some na consulta.
    pub fn lookup(&self, token: &str, now: Instant) -> Option<SessionInfo> {
        let key = digest(token);
        let mut entries = self.lock();
        match entries.get(&key) {
            Some(entry) if entry.expires > now => Some(entry.info.clone()),
            Some(_) => {
                entries.remove(&key);
                None
            }
            None => None,
        }
    }

    /// Troca o host da sessão; `false` se a sessão não existe mais.
    pub fn set_host(&self, token: &str, host: Option<String>, now: Instant) -> bool {
        match self.lock().get_mut(&digest(token)) {
            Some(entry) if entry.expires > now => {
                entry.info.host = host;
                true
            }
            _ => false,
        }
    }

    pub fn remove(&self, token: &str) -> Option<SessionInfo> {
        self.lock().remove(&digest(token)).map(|entry| entry.info)
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Compara o token CSRF enviado com o da sessão em tempo constante.
pub fn csrf_matches(expected: &str, given: &str) -> bool {
    expected.as_bytes().ct_eq(given.as_bytes()).into()
}

fn digest(token: &str) -> Key {
    Sha256::digest(token.as_bytes()).into()
}

fn random_hex() -> Option<String> {
    use std::fmt::Write;
    let mut bytes = [0_u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).ok()?;
    let mut out = String::with_capacity(TOKEN_BYTES * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").ok()?;
    }
    Some(out)
}

/// Janela deslizante de falhas de login: `max_failures` por `window`, por chave (o usuário
/// digitado, em minúsculas, e o endereço quando houver). Passou do teto, bloqueia até a falha mais
/// antiga sair da janela.
pub struct LoginThrottle {
    failures: Mutex<HashMap<String, VecDeque<Instant>>>,
    max_failures: usize,
    window: Duration,
    max_keys: usize,
}

impl LoginThrottle {
    pub fn new(max_failures: usize, window: Duration) -> Self {
        Self {
            failures: Mutex::new(HashMap::new()),
            max_failures: max_failures.max(1),
            window,
            max_keys: 4096,
        }
    }

    /// `Some(espera)` se a chave está bloqueada agora.
    pub fn blocked(&self, key: &str, now: Instant) -> Option<Duration> {
        let mut map = self.lock();
        let queue = map.get_mut(key)?;
        prune(queue, now, self.window);
        if queue.len() < self.max_failures {
            if queue.is_empty() {
                map.remove(key);
            }
            return None;
        }
        let oldest = *queue.front()?;
        Some((oldest + self.window).saturating_duration_since(now))
    }

    pub fn record_failure(&self, key: &str, now: Instant) {
        let mut map = self.lock();
        if map.len() >= self.max_keys && !map.contains_key(key) {
            let window = self.window;
            map.retain(|_, queue| {
                prune(queue, now, window);
                !queue.is_empty()
            });
            if map.len() >= self.max_keys {
                return;
            }
        }
        map.entry(key.to_string()).or_default().push_back(now);
    }

    pub fn record_success(&self, key: &str) {
        self.lock().remove(key);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, VecDeque<Instant>>> {
        self.failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn prune(queue: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while queue
        .front()
        .is_some_and(|at| now.saturating_duration_since(*at) >= window)
    {
        queue.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TTL: Duration = Duration::from_secs(60);

    #[test]
    fn session_round_trip_and_expiry() {
        let store = SessionStore::new(TTL, 8);
        let t0 = Instant::now();
        let created = store.create("ana", t0).unwrap();
        let info = store
            .lookup(&created.token, t0 + Duration::from_secs(59))
            .unwrap();
        assert_eq!(info.user, "ana");
        assert_eq!(info.csrf, created.csrf);
        assert!(store.lookup(&created.token, t0 + TTL).is_none());
        assert!(store.is_empty(), "sessão expirada some na consulta");
    }

    #[test]
    fn unknown_token_and_logout() {
        let store = SessionStore::new(TTL, 8);
        let t0 = Instant::now();
        assert!(store.lookup("nada", t0).is_none());
        let created = store.create("ana", t0).unwrap();
        assert_eq!(store.remove(&created.token).unwrap().user, "ana");
        assert!(store.lookup(&created.token, t0).is_none());
    }

    #[test]
    fn tokens_are_unique_and_long() {
        let store = SessionStore::new(TTL, 8);
        let t0 = Instant::now();
        let a = store.create("ana", t0).unwrap();
        let b = store.create("ana", t0).unwrap();
        assert_ne!(a.token, b.token);
        assert_ne!(a.csrf, b.csrf);
        assert_eq!(a.token.len(), 64);
    }

    #[test]
    fn cap_evicts_oldest_instead_of_refusing() {
        let store = SessionStore::new(TTL, 2);
        let t0 = Instant::now();
        let first = store.create("a", t0).unwrap();
        let second = store.create("b", t0 + Duration::from_secs(1)).unwrap();
        let third = store.create("c", t0 + Duration::from_secs(2)).unwrap();
        assert_eq!(store.len(), 2);
        assert!(
            store
                .lookup(&first.token, t0 + Duration::from_secs(3))
                .is_none()
        );
        assert!(
            store
                .lookup(&second.token, t0 + Duration::from_secs(3))
                .is_some()
        );
        assert!(
            store
                .lookup(&third.token, t0 + Duration::from_secs(3))
                .is_some()
        );
    }

    #[test]
    fn csrf_compare() {
        assert!(csrf_matches("abc", "abc"));
        assert!(!csrf_matches("abc", "abd"));
        assert!(!csrf_matches("abc", "abcd"));
        assert!(!csrf_matches("abc", ""));
    }

    #[test]
    fn throttle_blocks_after_limit_and_releases() {
        let throttle = LoginThrottle::new(3, Duration::from_secs(60));
        let t0 = Instant::now();
        for i in 0..3 {
            assert!(
                throttle
                    .blocked("ana", t0 + Duration::from_secs(i))
                    .is_none()
            );
            throttle.record_failure("ana", t0 + Duration::from_secs(i));
        }
        let wait = throttle
            .blocked("ana", t0 + Duration::from_secs(10))
            .unwrap();
        assert_eq!(wait, Duration::from_secs(50));
        assert!(
            throttle
                .blocked("bia", t0 + Duration::from_secs(10))
                .is_none()
        );
        assert!(
            throttle
                .blocked("ana", t0 + Duration::from_secs(61))
                .is_none()
        );
    }

    #[test]
    fn throttle_resets_on_success() {
        let throttle = LoginThrottle::new(2, Duration::from_secs(60));
        let t0 = Instant::now();
        throttle.record_failure("ana", t0);
        throttle.record_failure("ana", t0);
        assert!(throttle.blocked("ana", t0).is_some());
        throttle.record_success("ana");
        assert!(throttle.blocked("ana", t0).is_none());
    }
}
