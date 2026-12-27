//! Modelo de app: tipos validados na fronteira, para o miolo trabalhar com valores já confiáveis.

use std::fmt;

pub use hephaestus_api::{ControlAction, DesiredState, ObservedState};

use crate::error::CoreError;
use hephaestus_api::tr;

pub const NAME_MIN: usize = 2;
pub const NAME_MAX: usize = 32;
pub const PORT_MIN: u16 = 1024;
pub const MEMORY_MAX_MB_RANGE: std::ops::RangeInclusive<u32> = 16..=4096;
pub const CPU_QUOTA_PERCENT_RANGE: std::ops::RangeInclusive<u32> = 5..=400;
const DOMAIN_MAX: usize = 253;
const LABEL_MAX: usize = 63;
const LINUX_USER_MAX: usize = 32;
const VERSION_MAX: usize = 64;
pub const LINUX_USER_PREFIX: &str = "hph-";

macro_rules! text_newtype {
    ($name:ident) => {
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

/// Nome de app: `[a-z][a-z0-9-]*[a-z0-9]`, de 2 a 32 caracteres. Vira nome de unit, de diretório e
/// de binário, então a regra é fechada.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppName(String);
text_newtype!(AppName);

impl AppName {
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let bytes = text.as_bytes();
        let ok = (NAME_MIN..=NAME_MAX).contains(&bytes.len())
            && bytes[0].is_ascii_lowercase()
            && bytes[bytes.len() - 1] != b'-'
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
        if ok {
            Ok(Self(text.to_string()))
        } else {
            Err(CoreError::invalid(tr(
                "app name: 2 to 32 characters, lowercase letters, digits and hyphens, starting \
                 with a letter and not ending with a hyphen",
                "nome de app: 2 a 32 caracteres, minúsculas, dígitos e hífen, começando por \
                 letra e sem terminar em hífen",
            )))
        }
    }
}

/// Usuário Linux dono do processo: `[a-z_][a-z0-9_-]*`, até 32 caracteres, nunca `root`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxUser(String);
text_newtype!(LinuxUser);

impl LinuxUser {
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let bytes = text.as_bytes();
        let ok = !bytes.is_empty()
            && bytes.len() <= LINUX_USER_MAX
            && (bytes[0].is_ascii_lowercase() || bytes[0] == b'_')
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
            && text != "root";
        if ok {
            Ok(Self(text.to_string()))
        } else {
            Err(CoreError::invalid(tr(
                "invalid Linux user",
                "usuário Linux inválido",
            )))
        }
    }

    pub fn default_for(app: &AppName) -> Result<Self, CoreError> {
        Self::parse(&format!("{LINUX_USER_PREFIX}{app}"))
    }

    /// É a conta padrão de `app`, que só o Hephaestus cria?
    pub fn is_default_for(&self, app: &AppName) -> bool {
        self.0.strip_prefix(LINUX_USER_PREFIX) == Some(app.as_str())
    }

    /// Está no espaço de nomes das contas padrão dos apps?
    pub fn is_reserved(&self) -> bool {
        self.0.starts_with(LINUX_USER_PREFIX)
    }
}

/// Nome de host em minúsculas, com ao menos dois rótulos.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Domain(String);
text_newtype!(Domain);

impl Domain {
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let labels: Vec<&str> = text.split('.').collect();
        let label_ok = |label: &&str| {
            let b = label.as_bytes();
            (1..=LABEL_MAX).contains(&b.len())
                && b[0] != b'-'
                && b[b.len() - 1] != b'-'
                && b.iter()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        };
        if text.len() <= DOMAIN_MAX && labels.len() >= 2 && labels.iter().all(label_ok) {
            Ok(Self(text.to_string()))
        } else {
            Err(CoreError::invalid(tr("invalid domain", "domínio inválido")))
        }
    }
}

/// Versão de release: vira nome de diretório, então não aceita separador nem começo por ponto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version(String);
text_newtype!(Version);

impl Version {
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let bytes = text.as_bytes();
        let ok = !bytes.is_empty()
            && bytes.len() <= VERSION_MAX
            && bytes[0].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'));
        if ok {
            Ok(Self(text.to_string()))
        } else {
            Err(CoreError::invalid(tr("invalid version", "versão inválida")))
        }
    }
}

/// SHA-256 em hexadecimal minúsculo (64 caracteres).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sha256Hex(String);
text_newtype!(Sha256Hex);

impl Sha256Hex {
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        if text.len() == 64
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(text.to_string()))
        } else {
            Err(CoreError::invalid(tr(
                "sha256 must have 64 lowercase hexadecimal digits",
                "sha256 deve ter 64 dígitos hexadecimais minúsculos",
            )))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    pub fn parse(text: &str) -> Result<Self, CoreError> {
        match text {
            "x86_64" => Ok(Self::X86_64),
            "aarch64" => Ok(Self::Aarch64),
            _ => Err(CoreError::invalid(tr(
                "unknown architecture",
                "arquitetura desconhecida",
            ))),
        }
    }
}

/// Versão publicada de um app. O fluxo de deploy é de outra unidade; o modelo e a tabela ficam aqui.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub sha256: Sha256Hex,
    pub arch: Arch,
    pub created_at_ms: i64,
}

/// Slot do app de uma instância: cada slot é uma unit com a sua porta, e o deploy sem downtime
/// sobe a release nova no slot parado e passa a rota para ele (`docs/decisions.md` §25).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Slot {
    /// A unit original `hephaestus-<app>.service`.
    #[default]
    A,
    /// A unit `hephaestus-<app>-b.service`.
    B,
}

impl Slot {
    pub const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::B => "b",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "a" => Some(Self::A),
            "b" => Some(Self::B),
            _ => None,
        }
    }
}

/// Limites de recurso da unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub memory_max_mb: u32,
    pub cpu_quota_percent: u32,
}

impl Limits {
    pub fn new(memory_max_mb: u32, cpu_quota_percent: u32) -> Result<Self, CoreError> {
        if !MEMORY_MAX_MB_RANGE.contains(&memory_max_mb) {
            return Err(CoreError::invalid(tr(
                "memory_max_mb out of 16..=4096",
                "memory_max_mb fora de 16..=4096",
            )));
        }
        if !CPU_QUOTA_PERCENT_RANGE.contains(&cpu_quota_percent) {
            return Err(CoreError::invalid(tr(
                "cpu_quota_percent out of 5..=400",
                "cpu_quota_percent fora de 5..=400",
            )));
        }
        Ok(Self {
            memory_max_mb,
            cpu_quota_percent,
        })
    }
}

/// App cadastrado, com o estado desejado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub name: AppName,
    pub port: u16,
    pub linux_user: LinuxUser,
    pub limits: Limits,
    pub domain: Option<Domain>,
    /// Outros hosts que levam ao mesmo app; só existem com `domain` definido.
    pub aliases: Vec<Domain>,
    /// Diretório de trabalho do processo é `data/` em vez de `current/`.
    pub workdir_data: bool,
    /// Portas das instâncias 1.. (a instância 0 usa `port`). Vazio: o app tem uma instância só.
    pub extra_ports: Vec<u16>,
    /// Slot que serve a instância 0; a porta dele é `port`.
    pub active_slot: Slot,
    pub desired: DesiredState,
    pub created_at_ms: i64,
}

impl App {
    /// Quantas instâncias o app tem.
    pub fn instance_count(&self) -> usize {
        1 + self.extra_ports.len()
    }

    /// Porta de cada instância, na ordem do índice (a 0 primeiro).
    pub fn ports(&self) -> Vec<u16> {
        std::iter::once(self.port)
            .chain(self.extra_ports.iter().copied())
            .collect()
    }
}

/// Pedido de criação, já validado.
#[derive(Debug, Clone)]
pub struct NewApp {
    pub name: AppName,
    pub port: u16,
    pub linux_user: LinuxUser,
    pub limits: Limits,
    pub domain: Option<Domain>,
    pub workdir_data: bool,
}

impl NewApp {
    pub fn from_request(
        request: &hephaestus_api::CreateAppRequest,
        reserved_ports: &[u16],
    ) -> Result<Self, CoreError> {
        let name = AppName::parse(&request.name)?;
        if request.port < PORT_MIN || reserved_ports.contains(&request.port) {
            return Err(CoreError::invalid(tr(
                "port out of the allowed range or reserved",
                "porta fora da faixa permitida ou reservada",
            )));
        }
        let linux_user = match &request.linux_user {
            Some(user) => LinuxUser::parse(user)?,
            None => LinuxUser::default_for(&name)?,
        };
        Ok(Self {
            limits: Limits::new(request.memory_max_mb, request.cpu_quota_percent)?,
            domain: request.domain.as_deref().map(Domain::parse).transpose()?,
            name,
            port: request.port,
            linux_user,
            workdir_data: request.workdir_data,
        })
    }
}

pub(crate) fn desired_str(state: DesiredState) -> &'static str {
    match state {
        DesiredState::Running => "running",
        DesiredState::Stopped => "stopped",
        _ => "stopped",
    }
}

pub(crate) fn desired_parse(text: &str) -> Result<DesiredState, CoreError> {
    match text {
        "running" => Ok(DesiredState::Running),
        "stopped" => Ok(DesiredState::Stopped),
        other => Err(CoreError::Internal(tr!(
            "unknown desired state in the database: {other}",
            "estado desejado desconhecido no banco: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_name_accepts_closed_set_only() {
        for ok in ["ab", "vps-b-api", "a1", "x".repeat(NAME_MAX).as_str()] {
            assert!(AppName::parse(ok).is_ok(), "{ok}");
        }
        let too_long = "x".repeat(NAME_MAX + 1);
        for bad in [
            "",
            "a",
            "1ab",
            "Ab",
            "a-",
            "a_b",
            "a b",
            "../x",
            "a/b",
            "ab\n",
            too_long.as_str(),
        ] {
            assert!(AppName::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn linux_user_rejects_root_and_weird_names() {
        assert!(LinuxUser::parse("hph-api").is_ok());
        for bad in ["", "root", "Root", "1a", "a b", "a:b", &"a".repeat(33)] {
            assert!(LinuxUser::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn domain_needs_two_valid_labels() {
        assert!(Domain::parse("api.example.com").is_ok());
        for bad in [
            "localhost",
            "a..b",
            "-a.com",
            "a-.com",
            "A.com",
            "a.com/x",
            ".a.com",
        ] {
            assert!(Domain::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn version_cannot_escape_a_directory() {
        assert!(Version::parse("1.2.3+build-4").is_ok());
        for bad in ["", ".hidden", "..", "a/b", "a\\b", "a b", &"1".repeat(65)] {
            assert!(Version::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn sha256_is_lowercase_hex_of_64() {
        assert!(Sha256Hex::parse(&"a".repeat(64)).is_ok());
        assert!(Sha256Hex::parse(&"A".repeat(64)).is_err());
        assert!(Sha256Hex::parse(&"a".repeat(63)).is_err());
    }

    #[test]
    fn limits_enforce_both_ranges() {
        assert!(Limits::new(16, 5).is_ok());
        assert!(Limits::new(4096, 400).is_ok());
        assert!(Limits::new(15, 100).is_err());
        assert!(Limits::new(64, 401).is_err());
        assert!(Limits::new(64, 0).is_err());
    }

    #[test]
    fn new_app_uses_default_user_and_rejects_reserved_port() {
        let request = hephaestus_api::CreateAppRequest {
            name: "api".into(),
            port: 8080,
            linux_user: None,
            memory_max_mb: 64,
            cpu_quota_percent: 50,
            domain: None,
            workdir_data: false,
        };
        let app = NewApp::from_request(&request, &[7070]).unwrap();
        assert_eq!(app.linux_user.as_str(), "hph-api");
        let reserved = hephaestus_api::CreateAppRequest {
            port: 7070,
            ..request.clone()
        };
        assert!(NewApp::from_request(&reserved, &[7070]).is_err());
        let low = hephaestus_api::CreateAppRequest {
            port: 80,
            ..request
        };
        assert!(NewApp::from_request(&low, &[]).is_err());
    }
}
