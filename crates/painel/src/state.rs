//! Estado compartilhado do painel: o `Manager`, os usuários, as sessões e o limite de login.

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

/// Um usuário do painel: o nome vira o ator `panel:<nome>`; a senha fica como hash PHC argon2.
#[derive(Debug, Clone)]
pub struct PanelUser {
    pub name: String,
    pub password_hash: String,
}

/// Dados comuns do cabeçalho de toda página.
#[derive(Debug, Clone, Default)]
pub struct Chrome {
    pub csrf: String,
    pub host_line: String,
    pub host_name: String,
    pub host_ram: String,
    pub demo: bool,
    /// Nomes dos pares configurados (o seletor só aparece se houver algum).
    pub peers: Vec<String>,
    /// Par selecionado; vazio é o host local.
    pub selected: String,
}

impl Chrome {
    /// Cabeçalho de páginas sem sessão (erro): sem token, então sem o botão de sair.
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

/// Configuração do painel, já lida e tipada pelo daemon.
#[derive(Debug, Clone)]
pub struct PanelConfig {
    pub users: Vec<PanelUser>,
    pub secure_cookie: bool,
    pub session_ttl: Duration,
    pub max_sessions: usize,
    /// Serve as apps, a auditoria e as métricas do esboço, só leitura (`panel_demo`).
    pub demo: bool,
    /// Pares que o painel mostra e opera; já validados pelo daemon.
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
/// Verificações de senha ao mesmo tempo. O argon2 aloca a memória inteira do hash (de 4 MiB a mais
/// de 64 MiB, conforme o hash configurado) e o daemon roda sob `MemoryMax=64M`: duas ao mesmo
/// tempo já podem estourar o teto, e o laço de login recebe tentativas de qualquer um.
/// Acima disto (20 MiB) um login passa de um terço do `MemoryMax` de 64 MiB do daemon.
const HEAVY_HASH_KIB: u32 = 20 * 1024;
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
    /// Pares na ordem do config; o nome identifica o par na sessão.
    pub peers: Vec<(String, Arc<PeerBackend>)>,
    /// Verificação da cadeia por usuário (a permissão é por usuário): vale 10 minutos.
    chain_cache: Mutex<HashMap<String, (Instant, VerifyReport)>>,
    /// Hash de um usuário real, usado para gastar o mesmo trabalho quando o usuário não existe.
    /// `None` só sem nenhum usuário configurado, caso em que ninguém existe para vazar.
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

    /// Liga as operações das outras unidades (env, logs, releases, domínio).
    pub fn with_ops(
        manager: Arc<Manager>,
        ops: Arc<dyn AppOps>,
        config: PanelConfig,
    ) -> Result<Self, CoreError> {
        let mut users = HashMap::new();
        for user in config.users {
            // Nome inválido para ator derruba a subida: melhor que um usuário que nunca loga.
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

    /// O `Manager` é síncrono (SQLite, systemd): roda fora do laço de eventos.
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

    /// Par pelo nome (`None` é o host local); nome que não está no config não existe.
    pub fn peer(&self, name: &str) -> Option<Arc<PeerBackend>> {
        self.inner
            .peers
            .iter()
            .find(|(peer, _)| peer == name)
            .map(|(_, backend)| Arc::clone(backend))
    }

    /// Leitura no host selecionado na sessão: o `Manager` local ou o daemon do par. Host da sessão
    /// que saiu do config falha fechado como "indisponível".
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

    /// Escritas e telas que só o host local atende: com um par selecionado, recusa.
    pub fn require_local(&self, session: &Session) -> Result<(), PanelError> {
        if session.info.host.is_some() {
            return Err(PanelError::LocalOnly);
        }
        Ok(())
    }

    /// Confere a senha em `spawn_blocking`, uma verificação por vez. Usuário inexistente gasta o
    /// mesmo trabalho com o hash de um usuário real, para o tempo de resposta não revelar quem
    /// existe, e nunca é aceito.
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

    /// O que todo layout precisa: o token CSRF (vazio fora de sessão), o host e a marca de demonstração.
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

/// Senha contra o hash PHC. Hash ilegível não confere com senha nenhuma.
fn password_matches(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed))
        .is_ok_and(|result| result.is_ok())
}

/// Memória que o argon2 aloca por verificação, em KiB (`m` do hash PHC), lida do próprio hash.
fn hash_memory_kib(hash: &PasswordHash) -> Option<u32> {
    argon2::Params::try_from(hash).ok().map(|p| p.m_cost())
}

/// Um hash caro come o teto de memória do daemon a cada login; o aviso aponta o usuário na subida.
fn warn_if_hash_is_heavy(user: &str, hash: &PasswordHash) {
    if let Some(kib) = hash_memory_kib(hash).filter(|kib| *kib > HEAVY_HASH_KIB) {
        tracing::warn!(
            user,
            memory_mib = kib / 1024,
            "the panel password hash uses a lot of memory per login; prefer m=4096 to m=19456"
        );
    }
}

/// Identificador de requisição para a trilha de auditoria (16 bytes aleatórios em hexadecimal).
pub fn new_request_id() -> String {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // Sem entropia o identificador perde a unicidade, mas o fato continua auditado.
        return tr("req-no-entropy", "req-sem-entropia").to_string();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hash gerado pelo argon2 0.5: os que uma instalação já tem gravados na configuração precisam
    /// continuar valendo quando a biblioteca muda.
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
