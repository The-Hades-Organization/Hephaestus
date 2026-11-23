//! Operações do app que o painel consome mas que são de outras unidades (env, logs, releases,
//! rollback, domínio). O painel depende deste trait, não do `Manager`: o daemon liga a
//! implementação real quando a unidade existe; sem ela, vale [`Unavailable`] e a tela mostra
//! "indisponível nesta versão". Toda implementação decide o acesso pelo `Manager`.

use hephaestus_core::CoreError;
use hephaestus_core::actor::Caller;

/// Valor mostrado no lugar do valor real de uma variável de ambiente.
pub const ENV_MASK: &str = "***";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvRow {
    pub name: String,
    /// Sempre redigido: o valor em claro nunca chega à tela.
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseRow {
    pub version: String,
    pub created_at: String,
    pub published_by: Option<String>,
    pub current: bool,
}

/// Uma release publicada na fonte (GitHub) da app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReleaseRow {
    pub tag: String,
    /// Já formatado para a tela; vazio se a fonte não informa.
    pub published_at: String,
    pub prerelease: bool,
    /// Nome do asset que serve a esta máquina; `None` se a release não tem um.
    pub asset: Option<String>,
    pub installed: bool,
}

/// As últimas releases da fonte da app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReleases {
    pub repo: String,
    pub rows: Vec<RemoteReleaseRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRow {
    /// ISO 8601 em UTC.
    pub at: String,
    pub message: String,
}

#[derive(Debug)]
pub enum OpsError {
    /// A unidade dona da operação não está nesta versão.
    NotInstalled,
    Core(CoreError),
}

impl From<CoreError> for OpsError {
    fn from(error: CoreError) -> Self {
        Self::Core(error)
    }
}

/// Mudança de uma variável: grava (`Set`) ou remove (`Unset`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvEdit {
    Set { name: String, value: String },
    Unset { name: String },
}

/// Todos os métodos têm corpo padrão "não instalado", para a implementação real cobrir só o que a
/// unidade já entrega.
pub trait AppOps: Send + Sync + 'static {
    fn env(&self, _caller: &Caller, _app: &str) -> Result<Vec<EnvRow>, OpsError> {
        Err(OpsError::NotInstalled)
    }

    fn edit_env(
        &self,
        _caller: &Caller,
        _app: &str,
        _edit: EnvEdit,
        _restart: bool,
    ) -> Result<(), OpsError> {
        Err(OpsError::NotInstalled)
    }

    fn releases(&self, _caller: &Caller, _app: &str) -> Result<Vec<ReleaseRow>, OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// As últimas releases da fonte GitHub da app; `NotInstalled` quando a app não tem fonte.
    fn remote_releases(&self, _caller: &Caller, _app: &str) -> Result<RemoteReleases, OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// Deploy da release `tag` (ou `latest`) da fonte da app.
    fn pull_release(&self, _caller: &Caller, _app: &str, _tag: &str) -> Result<(), OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// `release: None` volta para a anterior.
    fn rollback(
        &self,
        _caller: &Caller,
        _app: &str,
        _release: Option<&str>,
    ) -> Result<(), OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// `domain: None` remove o domínio.
    fn set_domain(
        &self,
        _caller: &Caller,
        _app: &str,
        _domain: Option<&str>,
    ) -> Result<(), OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// Abre uma sessão de leitura de logs: grava `app.logs` na trilha uma vez. Linhas mais novas
    /// que `since` (ISO 8601 UTC); sem `since`, as últimas `lines`.
    fn logs(
        &self,
        _caller: &Caller,
        _app: &str,
        _lines: usize,
        _since: Option<&str>,
    ) -> Result<Vec<LogRow>, OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// Continuação de uma sessão aberta por `logs`: mesma leitura, permissão conferida, sem nova
    /// linha na trilha. `lines == 0` só confere o acesso.
    fn poll_logs(
        &self,
        _caller: &Caller,
        _app: &str,
        _lines: usize,
        _since: Option<&str>,
    ) -> Result<Vec<LogRow>, OpsError> {
        Err(OpsError::NotInstalled)
    }
}

/// Implementação de quando nenhuma unidade liga as operações.
pub struct Unavailable;

impl AppOps for Unavailable {}

/// Nome de variável de ambiente aceito: `[A-Za-z_][A-Za-z0-9_]*`, até 128 caracteres.
pub fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    starts && name.len() <= 128 && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Domínio aceito: rótulos `[a-z0-9-]` separados por ponto, até 253 caracteres, sem esquema nem
/// caminho (ele vira linha de Caddyfile, então nada fora dessa lista passa).
pub fn valid_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= 253
        && domain.split('.').count() >= 2
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_names_follow_the_shell_identifier_rule() {
        assert!(valid_env_name("DATABASE_URL"));
        assert!(valid_env_name("_x1"));
        assert!(!valid_env_name(""));
        assert!(!valid_env_name("1ABC"));
        assert!(!valid_env_name("A B"));
        assert!(!valid_env_name("A=B"));
        assert!(!valid_env_name(&"A".repeat(129)));
    }

    #[test]
    fn domains_reject_schemes_paths_and_whitespace() {
        assert!(valid_domain("app.exemplo.com.br"));
        assert!(!valid_domain("localhost"));
        assert!(!valid_domain("https://a.com"));
        assert!(!valid_domain("a.com/x"));
        assert!(!valid_domain("a.com {"));
        assert!(!valid_domain("-a.com"));
        assert!(!valid_domain("A.com"));
        assert!(!valid_domain(""));
    }

    #[test]
    fn the_default_implementation_reports_not_installed() {
        let caller = Caller {
            actor: hephaestus_core::actor::Actor::panel("ana").unwrap(),
            request_id: "r".into(),
        };
        assert!(matches!(
            Unavailable.env(&caller, "x"),
            Err(OpsError::NotInstalled)
        ));
    }
}
