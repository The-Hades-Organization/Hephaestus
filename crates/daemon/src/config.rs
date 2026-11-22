//! Configuração tipada, lida uma vez na subida. Arquivo ausente ou inválido derruba o processo com
//! uma mensagem que diz o que consertar; não há valor padrão para segredo.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hephaestus_core::actor::Actor;
use serde::Deserialize;

use crate::auth::{TokenKind, parse_digest};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/hephaestus/config.toml";

const CONFIG_READ_CAP: u64 = 256 * 1024;
const HTTP_PORT_MIN: u16 = 1024;
const TIMEOUT_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=120;
const BODY_BYTES_RANGE: std::ops::RangeInclusive<usize> = 1024..=1024 * 1024;
/// Caracteres que o systemd interpreta numa unit: a raiz dos apps é interpolada nelas.
const UNIT_UNSAFE_CHARS: [char; 4] = ['%', '$', '"', '\\'];

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(
        "não consegui ler {path}: {reason}; crie o arquivo (ele pode ser vazio para usar os padrões)"
    )]
    Read { path: PathBuf, reason: String },
    #[error("configuração inválida: {0}")]
    Parse(String),
    #[error("configuração inválida: {0}")]
    Invalid(String),
}

/// Token de API para a interface HTTP. Só o SHA-256 fica no arquivo.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenConfig {
    pub name: String,
    pub kind: TokenKind,
    /// SHA-256 do token em hexadecimal minúsculo (64 caracteres).
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub apps_root: PathBuf,
    pub state_db: PathBuf,
    pub socket_path: PathBuf,
    /// Usuários do SO aceitos no socket, por uid (o root sempre pode entrar pelo padrão).
    pub socket_allowed_uids: Vec<u32>,
    /// Porta HTTP em 127.0.0.1.
    pub http_port: u16,
    pub systemd_unit_dir: PathBuf,
    pub cgroup_root: PathBuf,
    pub passwd_file: PathBuf,
    pub request_timeout_secs: u64,
    pub systemd_timeout_secs: u64,
    pub max_body_bytes: usize,
    pub tokens: Vec<TokenConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            apps_root: PathBuf::from("/srv/apps"),
            state_db: PathBuf::from("/var/lib/hephaestus/state.db"),
            socket_path: PathBuf::from("/run/hephaestus/api.sock"),
            socket_allowed_uids: vec![0],
            http_port: 8787,
            systemd_unit_dir: PathBuf::from("/etc/systemd/system"),
            cgroup_root: PathBuf::from("/sys/fs/cgroup"),
            passwd_file: PathBuf::from("/etc/passwd"),
            request_timeout_secs: 15,
            systemd_timeout_secs: 10,
            max_body_bytes: 64 * 1024,
            tokens: Vec::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = read_capped(path).map_err(|error| ConfigError::Read {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let config: Self =
            toml::from_str(text).map_err(|error| ConfigError::Parse(error.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.request_timeout_secs)
    }

    pub fn systemd_timeout(&self) -> Duration {
        Duration::from_secs(self.systemd_timeout_secs)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        require_absolute("apps_root", &self.apps_root)?;
        require_absolute("state_db", &self.state_db)?;
        require_absolute("socket_path", &self.socket_path)?;
        require_absolute("systemd_unit_dir", &self.systemd_unit_dir)?;
        require_absolute("cgroup_root", &self.cgroup_root)?;
        require_absolute("passwd_file", &self.passwd_file)?;
        let root = self.apps_root.to_string_lossy();
        if root
            .chars()
            .any(|c| c.is_whitespace() || UNIT_UNSAFE_CHARS.contains(&c))
        {
            return Err(ConfigError::Invalid(
                "apps_root não pode ter espaço, %, $, \" nem \\ (o caminho entra nas units do systemd)".to_string(),
            ));
        }
        if self.http_port < HTTP_PORT_MIN {
            return Err(ConfigError::Invalid(format!(
                "http_port deve ser {HTTP_PORT_MIN} ou mais"
            )));
        }
        require_range(
            "request_timeout_secs",
            self.request_timeout_secs,
            &TIMEOUT_SECS_RANGE,
        )?;
        require_range(
            "systemd_timeout_secs",
            self.systemd_timeout_secs,
            &TIMEOUT_SECS_RANGE,
        )?;
        require_range("max_body_bytes", self.max_body_bytes, &BODY_BYTES_RANGE)?;
        if self.socket_allowed_uids.is_empty() {
            return Err(ConfigError::Invalid(
                "socket_allowed_uids não pode ser vazio".to_string(),
            ));
        }
        self.validate_tokens()
    }

    fn validate_tokens(&self) -> Result<(), ConfigError> {
        let mut seen = Vec::new();
        for token in &self.tokens {
            let actor = match token.kind {
                TokenKind::Panel => Actor::panel(&token.name),
                TokenKind::Mcp => Actor::mcp(&token.name),
            }
            .map_err(|_| {
                ConfigError::Invalid(format!("nome de token inválido: {:?}", token.name))
            })?;
            if seen.contains(&actor) {
                return Err(ConfigError::Invalid(format!("token repetido: {actor}")));
            }
            if parse_digest(&token.sha256).is_none() {
                return Err(ConfigError::Invalid(format!(
                    "o sha256 do token {actor} deve ter 64 caracteres hexadecimais minúsculos"
                )));
            }
            seen.push(actor);
        }
        Ok(())
    }
}

fn require_absolute(field: &str, path: &Path) -> Result<(), ConfigError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(ConfigError::Invalid(format!(
            "{field} deve ser um caminho absoluto"
        )))
    }
}

fn require_range<T: PartialOrd + std::fmt::Display + Copy>(
    field: &str,
    value: T,
    range: &std::ops::RangeInclusive<T>,
) -> Result<(), ConfigError> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(ConfigError::Invalid(format!(
            "{field} deve estar entre {} e {}",
            range.start(),
            range.end()
        )))
    }
}

fn read_capped(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    let read = std::fs::File::open(path)?
        .take(CONFIG_READ_CAP + 1)
        .read_to_string(&mut text)?;
    if u64::try_from(read).unwrap_or(u64::MAX) > CONFIG_READ_CAP {
        return Err(std::io::Error::other("arquivo grande demais"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn empty_file_gives_defaults() {
        let config = Config::parse("").unwrap();
        assert_eq!(config.http_port, 8787);
        assert_eq!(config.socket_allowed_uids, vec![0]);
        assert!(config.tokens.is_empty());
    }

    #[test]
    fn unknown_field_is_rejected() {
        let error = Config::parse("http_prot = 9000").unwrap_err();
        assert!(matches!(error, ConfigError::Parse(_)), "{error}");
    }

    #[test]
    fn relative_path_is_rejected_naming_the_field() {
        let error = Config::parse("apps_root = \"apps\"").unwrap_err();
        assert!(error.to_string().contains("apps_root"), "{error}");
    }

    #[test]
    fn apps_root_with_unit_special_character_is_rejected() {
        for root in ["/srv/my apps", "/srv/a%b", "/srv/a$b", "/srv/a\\\\b"] {
            let text = format!("apps_root = \"{root}\"");
            assert!(Config::parse(&text).is_err(), "{root}");
        }
    }

    #[test]
    fn privileged_port_is_rejected() {
        assert!(Config::parse("http_port = 80").is_err());
        assert!(Config::parse("http_port = 1024").is_ok());
    }

    #[test]
    fn limits_have_bounds_on_both_ends() {
        assert!(Config::parse("request_timeout_secs = 0").is_err());
        assert!(Config::parse("request_timeout_secs = 121").is_err());
        assert!(Config::parse("max_body_bytes = 1023").is_err());
        assert!(Config::parse("max_body_bytes = 1048577").is_err());
        assert!(Config::parse("socket_allowed_uids = []").is_err());
    }

    #[test]
    fn token_is_validated() {
        let ok =
            format!("[[tokens]]\nname = \"painel\"\nkind = \"panel\"\nsha256 = \"{DIGEST}\"\n");
        assert_eq!(Config::parse(&ok).unwrap().tokens.len(), 1);

        let short = "[[tokens]]\nname = \"painel\"\nkind = \"panel\"\nsha256 = \"abc\"\n";
        assert!(
            Config::parse(short)
                .unwrap_err()
                .to_string()
                .contains("sha256")
        );

        let bad_name =
            format!("[[tokens]]\nname = \"a b\"\nkind = \"mcp\"\nsha256 = \"{DIGEST}\"\n");
        assert!(Config::parse(&bad_name).is_err());

        let unknown_kind =
            format!("[[tokens]]\nname = \"x\"\nkind = \"cli\"\nsha256 = \"{DIGEST}\"\n");
        assert!(Config::parse(&unknown_kind).is_err());
    }

    #[test]
    fn duplicate_token_is_rejected() {
        let entry = format!("[[tokens]]\nname = \"x\"\nkind = \"mcp\"\nsha256 = \"{DIGEST}\"\n");
        assert!(Config::parse(&format!("{entry}{entry}")).is_err());
    }

    #[test]
    fn missing_file_message_names_the_path() {
        let error = Config::load(Path::new("/nonexistent/hephaestus.toml")).unwrap_err();
        assert!(error.to_string().contains("/nonexistent/hephaestus.toml"));
    }
}
