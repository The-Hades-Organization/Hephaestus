//! Estado compartilhado do painel: o `Manager`, os usuários, as sessões e o limite de login.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hephaestus_api::VerifyReport;

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordVerifier};
use hephaestus_core::CoreError;
use hephaestus_core::actor::{Actor, Caller};
use hephaestus_core::manager::Manager;
use tokio::sync::Semaphore;

use crate::error::PanelError;
use crate::host::HostInfo;
use crate::ops::{AppOps, Unavailable};
use crate::session::{LoginThrottle, SessionStore};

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
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            users: Vec::new(),
            secure_cookie: true,
            session_ttl: Duration::from_secs(8 * 3_600),
            max_sessions: 64,
            demo: false,
        }
    }
}

const LOGIN_MAX_FAILURES: usize = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);
/// Verificações de senha ao mesmo tempo. O argon2 aloca a memória inteira do hash (de 4 MiB a mais
/// de 64 MiB, conforme o hash configurado) e o daemon roda sob `MemoryMax=64M`: duas ao mesmo
/// tempo já podem estourar o teto, e o laço de login recebe tentativas de qualquer um.
/// Acima disto (20 MiB) um login passa de um terço do `MemoryMax` de 64 MiB do daemon.
const HEAVY_HASH_KIB: u32 = 20 * 1024;
const MAX_CONCURRENT_VERIFICATIONS: usize = 1;

pub struct Inner {
    pub manager: Arc<Manager>,
    pub ops: Arc<dyn AppOps>,
    pub users: HashMap<String, String>,
    pub sessions: SessionStore,
    pub throttle: LoginThrottle,
    pub secure_cookie: bool,
    pub demo: bool,
    /// Verificação da cadeia por usuário (a permissão é por usuário): vale 10 minutos.
    chain_cache: Mutex<HashMap<String, (Instant, VerifyReport)>>,
    /// Hash de um usuário real, usado para gastar o mesmo trabalho quando o usuário não existe.
    /// `None` só sem nenhum usuário configurado, caso em que ninguém existe para vazar.
    decoy_hash: Option<String>,
    verifications: Semaphore,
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
                CoreError::invalid(format!("hash de senha inválido para {}", user.name))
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
                users,
                sessions: SessionStore::new(config.session_ttl, config.max_sessions),
                throttle: LoginThrottle::new(LOGIN_MAX_FAILURES, LOGIN_WINDOW),
                secure_cookie: config.secure_cookie,
                demo: config.demo,
                chain_cache: Mutex::new(HashMap::new()),
                decoy_hash,
                verifications: Semaphore::new(MAX_CONCURRENT_VERIFICATIONS),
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
                tracing::error!(error = %error, "tarefa do painel terminou sem resultado");
                Err(PanelError::Internal)
            }
        }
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
            tracing::error!("fila de verificação de senha fechada");
            return false;
        };
        let verdict = tokio::task::spawn_blocking(move || {
            PasswordHash::new(&hash)
                .map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed))
                .is_ok_and(|result| result.is_ok())
        })
        .await;
        match verdict {
            Ok(matched) => matched && exists,
            Err(error) => {
                tracing::error!(error = %error, "verificação de senha terminou sem resultado");
                false
            }
        }
    }

    /// O que todo layout precisa: o token CSRF (vazio fora de sessão), o host e a marca de demonstração.
    pub fn chrome(&self, csrf: &str) -> Chrome {
        Chrome {
            csrf: csrf.to_string(),
            demo: self.demo,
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

/// Memória que o argon2 aloca por verificação, em KiB (`m` do hash PHC), lida do próprio hash.
fn hash_memory_kib(hash: &PasswordHash<'_>) -> Option<u32> {
    argon2::Params::try_from(hash).ok().map(|p| p.m_cost())
}

/// Um hash caro come o teto de memória do daemon a cada login; o aviso aponta o usuário na subida.
fn warn_if_hash_is_heavy(user: &str, hash: &PasswordHash<'_>) {
    if let Some(kib) = hash_memory_kib(hash).filter(|kib| *kib > HEAVY_HASH_KIB) {
        tracing::warn!(
            user,
            memory_mib = kib / 1024,
            "hash de senha do painel usa muita memória por login; prefira m=4096 a m=19456"
        );
    }
}

/// Identificador de requisição para a trilha de auditoria (16 bytes aleatórios em hexadecimal).
pub fn new_request_id() -> String {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // Sem entropia o identificador perde a unicidade, mas o fato continua auditado.
        return "req-sem-entropia".to_string();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
