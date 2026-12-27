//! Panel sessions in memory and the limit on login attempts.
//!
//! The cookie token is never stored: the map key is its SHA-256. Sessions are lost when the daemon
//! restarts (a documented decision). Every method takes the current `Instant`, which leaves time
//! under the control of the tests.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const TOKEN_BYTES: usize = 32;
type Key = [u8; 32];

/// What the panel knows about a valid session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub user: String,
    pub csrf: String,
    /// Peer selected in the bar; `None` is the local host.
    pub host: Option<String>,
}

struct Entry {
    info: SessionInfo,
    expires: Instant,
}

/// Cookie token and CSRF token just created.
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

    /// Creates a session. When the cap is reached, it discards the expired ones and, if there is
    /// still no room, the oldest: whoever logs in now is not kept out by forgotten sessions.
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

    /// The token's session, if still valid. An expired one goes away on lookup.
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

    /// Changes the session's host; `false` if the session no longer exists.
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

/// Compares the submitted CSRF token with the session's in constant time.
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

/// What is counted on each login attempt.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ThrottleKey {
    /// Typed user and source address (`None` when the source is the host itself).
    Pair(String, Option<IpAddr>),
    User(String),
    Address(IpAddr),
}

/// Limits per window.
#[derive(Debug, Clone, Copy)]
pub struct ThrottleLimits {
    /// From the same address against the same user.
    pub pair: usize,
    /// Against the same user, from any address. Larger than `pair`, so that a single address does
    /// not lock the account for everyone else.
    pub user: usize,
    /// From the same address, against any user.
    pub address: usize,
    pub window: Duration,
}

/// Sliding window of login attempts. The attempt is counted before the password is checked and only
/// a success gives it back: a parallel burst does not all get past the check before the first
/// failure. Once over a limit, it blocks until that limit's oldest attempt leaves the window.
pub struct LoginThrottle {
    attempts: Mutex<HashMap<ThrottleKey, VecDeque<Instant>>>,
    limits: ThrottleLimits,
    /// Configured users: their count is never discarded to make room for another.
    known: HashSet<String>,
    max_keys: usize,
}

/// Attempt already counted, waiting for the result.
#[must_use]
pub struct LoginAttempt {
    user: String,
    address: Option<IpAddr>,
    at: Instant,
}

impl LoginAttempt {
    fn keys(&self) -> Vec<ThrottleKey> {
        let mut keys = vec![
            ThrottleKey::Pair(self.user.clone(), self.address),
            ThrottleKey::User(self.user.clone()),
        ];
        keys.extend(self.address.map(ThrottleKey::Address));
        keys
    }
}

impl LoginThrottle {
    pub fn new(limits: ThrottleLimits, known: HashSet<String>) -> Self {
        Self {
            attempts: Mutex::new(HashMap::new()),
            limits,
            known,
            max_keys: 4096,
        }
    }

    fn limit_of(&self, key: &ThrottleKey) -> usize {
        match key {
            ThrottleKey::Pair(..) => self.limits.pair,
            ThrottleKey::User(_) => self.limits.user,
            ThrottleKey::Address(_) => self.limits.address,
        }
        .max(1)
    }

    /// Counts the attempt, or returns `Err(wait)` if some limit was already reached (and then
    /// counts nothing). Loopback does not identify who asked, so it does not count as an address.
    pub fn begin(
        &self,
        user: &str,
        address: Option<IpAddr>,
        now: Instant,
    ) -> Result<LoginAttempt, Duration> {
        let attempt = LoginAttempt {
            user: user.to_string(),
            address: address.filter(|ip| !ip.is_loopback()),
            at: now,
        };
        let keys = attempt.keys();
        let mut map = self.lock();
        let mut wait: Option<Duration> = None;
        for key in &keys {
            let Some(queue) = map.get_mut(key) else {
                continue;
            };
            prune(queue, now, self.limits.window);
            if queue.len() >= self.limit_of(key)
                && let Some(oldest) = queue.front()
            {
                let left = (*oldest + self.limits.window).saturating_duration_since(now);
                wait = wait.max(Some(left));
            }
        }
        if let Some(wait) = wait {
            return Err(wait);
        }
        for key in keys {
            if !map.contains_key(&key) {
                self.make_room(&mut map, now);
            }
            map.entry(key).or_default().push_back(now);
        }
        Ok(attempt)
    }

    /// Login accepted: forgets this user's failures at this address and gives the attempt back to
    /// the other limits.
    pub fn succeed(&self, attempt: &LoginAttempt) {
        let mut map = self.lock();
        for key in attempt.keys() {
            if matches!(key, ThrottleKey::Pair(..)) {
                map.remove(&key);
                continue;
            }
            let Some(queue) = map.get_mut(&key) else {
                continue;
            };
            if let Some(index) = queue.iter().position(|at| *at == attempt.at) {
                queue.remove(index);
            }
            if queue.is_empty() {
                map.remove(&key);
            }
        }
    }

    /// With the map full, drops what has expired and, if that is not enough, the key idle for the
    /// longest time that does not belong to a configured user.
    fn make_room(&self, map: &mut HashMap<ThrottleKey, VecDeque<Instant>>, now: Instant) {
        if map.len() < self.max_keys {
            return;
        }
        map.retain(|_, queue| {
            prune(queue, now, self.limits.window);
            !queue.is_empty()
        });
        if map.len() < self.max_keys {
            return;
        }
        let idle = map
            .iter()
            .filter(|(key, _)| !matches!(key, ThrottleKey::User(user) if self.known.contains(user)))
            .min_by_key(|(_, queue)| queue.back().copied())
            .map(|(key, _)| key.clone());
        if let Some(key) = idle {
            map.remove(&key);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ThrottleKey, VecDeque<Instant>>> {
        self.attempts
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

    fn throttle() -> LoginThrottle {
        let limits = ThrottleLimits {
            pair: 3,
            user: 6,
            address: 5,
            window: Duration::from_secs(60),
        };
        LoginThrottle::new(limits, HashSet::from(["ana".to_string()]))
    }

    fn from(n: u32) -> Option<IpAddr> {
        Some(IpAddr::from(std::net::Ipv4Addr::from(0xCB00_7100 + n)))
    }

    #[test]
    fn throttle_blocks_after_limit_and_releases() {
        let throttle = throttle();
        let t0 = Instant::now();
        for i in 0..3 {
            let at = t0 + Duration::from_secs(i);
            assert!(throttle.begin("ana", None, at).is_ok());
        }
        let at = t0 + Duration::from_secs(10);
        let wait = throttle.begin("ana", None, at).err().unwrap();
        assert_eq!(wait, Duration::from_secs(50));
        assert!(throttle.begin("bia", None, at).is_ok());
        let later = t0 + Duration::from_secs(61);
        assert!(throttle.begin("ana", None, later).is_ok());
    }

    #[test]
    fn attempts_in_flight_count_before_any_of_them_fails() {
        let throttle = throttle();
        let now = Instant::now();
        let accepted = (0..50)
            .filter(|_| throttle.begin("ana", from(1), now).is_ok())
            .count();
        assert_eq!(accepted, 3);
    }

    #[test]
    fn throttle_resets_on_success() {
        let throttle = throttle();
        let now = Instant::now();
        for _ in 0..20 {
            let first = throttle.begin("ana", from(1), now);
            assert!(first.is_ok());
            let second = throttle.begin("ana", from(1), now).unwrap();
            throttle.succeed(&second);
            throttle.succeed(&first.unwrap());
        }
    }

    #[test]
    fn one_address_cannot_lock_a_user_out_everywhere_but_many_are_still_capped() {
        let throttle = throttle();
        let now = Instant::now();
        while throttle.begin("ana", from(1), now).is_ok() {}
        assert!(throttle.begin("ana", from(2), now).is_ok());
        let accepted = (3..100)
            .filter(|n| throttle.begin("ana", from(*n), now).is_ok())
            .count();
        assert_eq!(
            accepted, 2,
            "3 do primeiro endereço, 1 do segundo, teto de 6"
        );
    }

    #[test]
    fn one_address_is_capped_across_users_and_loopback_is_not_an_address() {
        let throttle = throttle();
        let now = Instant::now();
        let tries = |address| {
            (0..30)
                .filter(|n| throttle.begin(&format!("u{n}"), address, now).is_ok())
                .count()
        };
        assert_eq!(tries(from(1)), 5);
        assert_eq!(tries(Some(IpAddr::from([127, 0, 0, 1]))), 30);
    }

    #[test]
    fn a_flood_of_names_does_not_erase_the_count_of_a_configured_user() {
        let mut throttle = throttle();
        throttle.max_keys = 8;
        let now = Instant::now();
        for n in 1..=6 {
            assert!(throttle.begin("ana", from(n), now).is_ok());
        }
        for n in 0..200 {
            assert!(throttle.begin(&format!("x{n}"), None, now).is_ok());
        }
        assert!(throttle.begin("ana", from(99), now).is_err());
        assert!(throttle.lock().len() <= 8);
    }
}
