//! Shared state of the panel: the `Manager`, the users, the sessions and the login limit.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hephaestus_api::VerifyReport;
use hephaestus_api::tr;

use argon2::Argon2;
use argon2::password_hash::{PasswordVerifier, phc::PasswordHash};
use hephaestus_core::CoreError;
use hephaestus_core::actor::{Actor, Caller};
use hephaestus_core::manager::Manager;
use hephaestus_peer::PeerConfig;
use tokio::sync::Semaphore;

use crate::auth::Session;
use crate::backend::{Backend, PeerBackend};
use crate::error::PanelError;
use crate::host::HostInfo;
use crate::ops::{AppOps, Unavailable};
use crate::session::{LoginThrottle, SessionInfo, SessionStore, ThrottleLimits};

/// A panel user: the name becomes the actor `panel:<name>`; the password is kept as an argon2 PHC hash.
#[derive(Debug, Clone)]
pub struct PanelUser {
    pub name: String,
    pub password_hash: String,
}

/// Data common to the header of every page.
#[derive(Debug, Clone, Default)]
pub struct Chrome {
    pub csrf: String,
    pub host_line: String,
    pub host_name: String,
    pub host_ram: String,
    pub demo: bool,
    /// Names of the configured peers (the selector only appears if there is one).
    pub peers: Vec<String>,
    /// Selected peer; empty is the local host.
    pub selected: String,
}

impl Chrome {
    /// Header of pages without a session (errors): no token, so no sign-out button.
    pub fn anonymous() -> Self {
        let host = HostInfo::read();
        Self {
            csrf: String::new(),
            host_line: host.line(),
            host_name: host.name.clone(),
            host_ram: host.ram_text(),
            demo: false,
            peers: Vec::new(),
            selected: String::new(),
        }
    }
}

/// Panel configuration, already read and typed by the daemon.
#[derive(Debug, Clone)]
pub struct PanelConfig {
    pub users: Vec<PanelUser>,
    pub secure_cookie: bool,
    pub session_ttl: Duration,
    pub max_sessions: usize,
    /// Serves the demo's sample apps, audit trail and metrics, read-only (`panel_demo`).
    pub demo: bool,
    /// Peers that the panel shows and operates; already validated by the daemon.
    pub peers: Vec<PeerConfig>,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            users: Vec::new(),
            secure_cookie: true,
            session_ttl: Duration::from_secs(8 * 3_600),
            max_sessions: 64,
            demo: false,
            peers: Vec::new(),
        }
    }
}

const LOGIN_LIMITS: ThrottleLimits = ThrottleLimits {
    pair: 5,
    user: 20,
    address: 20,
    window: Duration::from_secs(60),
};
/// Above this (20 MiB) one login uses more than a third of the daemon's `MemoryMax` of 64 MiB.
const HEAVY_HASH_KIB: u32 = 20 * 1024;
/// Password verifications at the same time. argon2 allocates the whole memory of the hash (from 4 MiB to more
/// than 64 MiB, depending on the configured hash) and the daemon runs under `MemoryMax=64M`: two at the same
/// time can already go over the limit, and the login route takes attempts from anyone.
const MAX_CONCURRENT_VERIFICATIONS: usize = 1;
/// Live log pages open at the same time, of which one user has at most
/// [`MAX_LOG_STREAMS_PER_USER`]. Each one reads the journal every 2 s on the few blocking
/// threads that the daemon shares with the API.
pub const MAX_LOG_STREAMS: usize = 4;
pub const MAX_LOG_STREAMS_PER_USER: usize = 3;

/// Open live log pages by user.
#[derive(Default)]
pub struct LogSlots(Mutex<HashMap<String, usize>>);

/// The place of one live log page; dropping it frees the place.
pub(crate) struct LogSlot {
    slots: Arc<LogSlots>,
    user: String,
}

impl LogSlots {
    pub(crate) fn take(self: &Arc<Self>, user: &str) -> Option<LogSlot> {
        let mut open = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let mine = open.get(user).copied().unwrap_or(0);
        if mine >= MAX_LOG_STREAMS_PER_USER || open.values().sum::<usize>() >= MAX_LOG_STREAMS {
            return None;
        }
        open.insert(user.to_string(), mine + 1);
        Some(LogSlot {
            slots: Arc::clone(self),
            user: user.to_string(),
        })
    }
}

impl Drop for LogSlot {
    fn drop(&mut self) {
        let mut open = self.slots.0.lock().unwrap_or_else(|p| p.into_inner());
        match open.get_mut(&self.user) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                open.remove(&self.user);
            }
        }
    }
}

pub struct Inner {
    pub manager: Arc<Manager>,
    pub ops: Arc<dyn AppOps>,
    pub users: HashMap<String, String>,
    pub sessions: SessionStore,
    pub throttle: LoginThrottle,
    pub secure_cookie: bool,
    pub demo: bool,
    /// Peers in config order; the name identifies the peer in the session.
    pub peers: Vec<(String, Arc<PeerBackend>)>,
    /// Chain verification per user (the permission is per user): valid for 10 minutes.
    chain_cache: Mutex<HashMap<String, (Instant, VerifyReport)>>,
    /// Hash of a real user, used to spend the same work when the user does not exist. `None` only when no
    /// user is configured, and then there is no user whose existence could leak.
    decoy_hash: Option<String>,
    verifications: Semaphore,
    pub(crate) log_streams: Arc<LogSlots>,
}

#[derive(Clone)]
pub struct PanelState {
    inner: Arc<Inner>,
}

impl std::ops::Deref for PanelState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.inner
    }
}

pub const CHAIN_CACHE_TTL: Duration = Duration::from_secs(600);

impl PanelState {
    pub fn cached_chain(&self, user: &str) -> Option<VerifyReport> {
        let cache = self.chain_cache.lock().ok()?;
        let (at, report) = cache.get(user)?;
        (at.elapsed() < CHAIN_CACHE_TTL).then(|| report.clone())
    }

    pub fn store_chain(&self, user: &str, report: VerifyReport) {
        if let Ok(mut cache) = self.chain_cache.lock() {
            cache.insert(user.to_string(), (Instant::now(), report));
        }
    }

    pub fn new(manager: Arc<Manager>, config: PanelConfig) -> Result<Self, CoreError> {
        Self::with_ops(manager, Arc::new(Unavailable), config)
    }

    /// Connects the operations of the other modules (env, logs, releases, domain).
    pub fn with_ops(
        manager: Arc<Manager>,
        ops: Arc<dyn AppOps>,
        config: PanelConfig,
    ) -> Result<Self, CoreError> {
        let mut users = HashMap::new();
        for user in config.users {
            // A name that is invalid as an actor stops the startup: better than a user who can never log in.
            Actor::panel(&user.name)?;
            let parsed = PasswordHash::new(&user.password_hash).map_err(|_| {
                CoreError::invalid(tr!(
                    "invalid password hash for {}",
                    "hash de senha inválido para {}",
                    user.name
                ))
            })?;
            warn_if_hash_is_heavy(&user.name, &parsed);
            users.insert(user.name, user.password_hash);
        }
        let decoy_hash = users
            .iter()
            .min_by_key(|(name, _)| name.as_str())
            .map(|(_, hash)| hash.clone());
        Ok(Self {
            inner: Arc::new(Inner {
                manager,
                ops,
                throttle: LoginThrottle::new(LOGIN_LIMITS, users.keys().cloned().collect()),
                users,
                sessions: SessionStore::new(config.session_ttl, config.max_sessions),
                secure_cookie: config.secure_cookie,
                demo: config.demo,
                peers: config
                    .peers
                    .into_iter()
                    .map(|peer| (peer.name.clone(), Arc::new(PeerBackend::new(peer))))
                    .collect(),
                chain_cache: Mutex::new(HashMap::new()),
                decoy_hash,
                verifications: Semaphore::new(MAX_CONCURRENT_VERIFICATIONS),
                log_streams: Arc::default(),
            }),
        })
    }

    /// The `Manager` is synchronous (SQLite, systemd): it runs outside the event loop.
    pub async fn blocking<T, F>(&self, work: F) -> Result<T, PanelError>
    where
        T: Send + 'static,
        F: FnOnce(&Manager) -> Result<T, CoreError> + Send + 'static,
    {
        let manager = Arc::clone(&self.inner.manager);
        let span = tracing::Span::current();
        match tokio::task::spawn_blocking(move || span.in_scope(|| work(&manager))).await {
            Ok(result) => result.map_err(PanelError::from),
            Err(error) => {
                tracing::error!(error = %error, "panel task ended without a result");
                Err(PanelError::Internal)
            }
        }
    }

    /// Peer by name (`None` is the local host); a name that is not in the config does not exist.
    pub fn peer(&self, name: &str) -> Option<Arc<PeerBackend>> {
        self.inner
            .peers
            .iter()
            .find(|(peer, _)| peer == name)
            .map(|(_, backend)| Arc::clone(backend))
    }

    /// Read on the host selected in the session: the local `Manager` or the peer's daemon. A session host
    /// that left the config fails closed as "unavailable".
    pub async fn read<T, F>(&self, session: &Session, work: F) -> Result<T, PanelError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Backend) -> Result<T, CoreError> + Send + 'static,
    {
        let on_peer = session.info.host.is_some();
        let backend: Arc<dyn Backend> = match session.info.host.as_deref() {
            None => Arc::clone(&self.inner.manager) as Arc<dyn Backend>,
            Some(name) => self.peer(name).ok_or(PanelError::PeerUnavailable)? as Arc<dyn Backend>,
        };
        let span = tracing::Span::current();
        match tokio::task::spawn_blocking(move || span.in_scope(|| work(backend.as_ref()))).await {
            Ok(result) => result.map_err(|error| match PanelError::from(error) {
                PanelError::Unavailable if on_peer => PanelError::PeerUnavailable,
                other => other,
            }),
            Err(error) => {
                tracing::error!(error = %error, "panel task ended without a result");
                Err(PanelError::Internal)
            }
        }
    }

    /// Writes and screens that only the local host serves: refused while a peer is selected.
    pub fn require_local(&self, session: &Session) -> Result<(), PanelError> {
        if session.info.host.is_some() {
            return Err(PanelError::LocalOnly);
        }
        Ok(())
    }

    /// Checks the password in `spawn_blocking`, one verification at a time. A user that does not exist costs
    /// the same work with a real user's hash, so that the response time does not reveal who exists, and is
    /// never accepted.
    pub async fn verify_password(&self, user: &str, password: String) -> bool {
        let known = self.inner.users.get(user).cloned();
        let exists = known.is_some();
        let Some(hash) = known.or_else(|| self.inner.decoy_hash.clone()) else {
            return false;
        };
        let Ok(_permit) = self.inner.verifications.acquire().await else {
            tracing::error!("password verification queue closed");
            return false;
        };
        let verdict = tokio::task::spawn_blocking(move || password_matches(&password, &hash)).await;
        match verdict {
            Ok(matched) => matched && exists,
            Err(error) => {
                tracing::error!(error = %error, "password verification ended without a result");
                false
            }
        }
    }

    /// What every layout needs: the CSRF token (empty outside a session), the host and the demo mark.
    pub fn chrome(&self, info: &SessionInfo) -> Chrome {
        Chrome {
            csrf: info.csrf.clone(),
            demo: self.demo,
            peers: self.peers.iter().map(|(name, _)| name.clone()).collect(),
            selected: info.host.clone().unwrap_or_default(),
            ..Chrome::anonymous()
        }
    }

    pub fn caller(user: &str, request_id: String) -> Result<Caller, CoreError> {
        Ok(Caller {
            actor: Actor::panel(user)?,
            request_id,
        })
    }
}

/// Password against the PHC hash. An unreadable hash matches no password.
fn password_matches(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed))
        .is_ok_and(|result| result.is_ok())
}

/// Memory that argon2 allocates per verification, in KiB (`m` of the PHC hash), read from the hash itself.
fn hash_memory_kib(hash: &PasswordHash) -> Option<u32> {
    argon2::Params::try_from(hash).ok().map(|p| p.m_cost())
}

/// An expensive hash uses up the daemon's memory limit at each login; the warning names the user at startup.
fn warn_if_hash_is_heavy(user: &str, hash: &PasswordHash) {
    if let Some(kib) = hash_memory_kib(hash).filter(|kib| *kib > HEAVY_HASH_KIB) {
        tracing::warn!(
            user,
            memory_mib = kib / 1024,
            "the panel password hash uses a lot of memory per login; prefer m=4096 to m=19456"
        );
    }
}

/// Request identifier for the audit trail (16 random bytes in hexadecimal).
pub fn new_request_id() -> String {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // Without entropy the identifier is no longer unique, but the fact is still audited.
        return tr("req-no-entropy", "req-sem-entropia").to_string();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hash generated by argon2 0.5: those that an installation already has in its configuration must stay
    /// valid when the library changes.
    const STORED_HASH: &str = "$argon2id$v=19$m=4096,t=3,p=1$c2FsdHNhbHRzYWx0cw$Z+4F2B+feZgXTFcRPZx4ZvbX2r1Jl+iqUxOQSpidMag";

    #[test]
    fn a_stored_argon2id_hash_accepts_only_its_own_password() {
        assert!(password_matches("password", STORED_HASH));
        assert!(!password_matches("Password", STORED_HASH));
        assert!(!password_matches("", STORED_HASH));
    }

    #[test]
    fn an_unreadable_hash_accepts_nothing() {
        assert!(!password_matches("password", ""));
        assert!(!password_matches("password", "password"));
        assert!(!password_matches(
            "password",
            "$argon2id$v=19$m=65536,t=2,p=1$c29tc2FsdA"
        ));
    }
}
