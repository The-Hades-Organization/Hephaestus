//! App operations that the panel uses but that belong to other modules (env, logs, releases,
//! rollback, domain). The panel depends on this trait, not on the `Manager`: the daemon plugs in
//! the real implementation when the module exists; without it, [`Unavailable`] applies and the
//! screen shows "unavailable in this version". Every implementation decides access through the
//! `Manager`.

use hephaestus_core::CoreError;
use hephaestus_core::actor::Caller;

/// Value shown in place of the real value of an environment variable.
pub const ENV_MASK: &str = "***";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvRow {
    pub name: String,
    /// Always redacted: the plain value never reaches the screen.
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseRow {
    pub version: String,
    pub created_at: String,
    pub published_by: Option<String>,
    pub current: bool,
}

/// A release published on the app's source (GitHub).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReleaseRow {
    pub tag: String,
    /// Already formatted for the screen; empty if the source does not give it.
    pub published_at: String,
    pub prerelease: bool,
    /// Name of the asset that fits this machine; `None` if the release does not have one.
    pub asset: Option<String>,
    pub installed: bool,
}

/// The latest releases of the app's source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReleases {
    pub repo: String,
    pub rows: Vec<RemoteReleaseRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRow {
    /// ISO 8601 in UTC.
    pub at: String,
    pub message: String,
}

#[derive(Debug)]
pub enum OpsError {
    /// The module that owns the operation is not in this version.
    NotInstalled,
    Core(CoreError),
}

impl From<CoreError> for OpsError {
    fn from(error: CoreError) -> Self {
        Self::Core(error)
    }
}

/// Change of a variable: writes (`Set`) or removes (`Unset`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvEdit {
    Set { name: String, value: String },
    Unset { name: String },
}

/// Every method has a default "not installed" body, so the real implementation covers only what the
/// module already delivers.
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

    /// The latest releases of the app's GitHub source; `NotInstalled` when the app has no source.
    fn remote_releases(&self, _caller: &Caller, _app: &str) -> Result<RemoteReleases, OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// Deploy of the release `tag` (or `latest`) from the app's source.
    fn pull_release(&self, _caller: &Caller, _app: &str, _tag: &str) -> Result<(), OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// `release: None` goes back to the previous one.
    fn rollback(
        &self,
        _caller: &Caller,
        _app: &str,
        _release: Option<&str>,
    ) -> Result<(), OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// `domain: None` removes the domain.
    fn set_domain(
        &self,
        _caller: &Caller,
        _app: &str,
        _domain: Option<&str>,
    ) -> Result<(), OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// Opens a log reading session: records `app.logs` in the trail once. Lines newer than `since`
    /// (ISO 8601 UTC); without `since`, the last `lines`.
    fn logs(
        &self,
        _caller: &Caller,
        _app: &str,
        _lines: usize,
        _since: Option<&str>,
    ) -> Result<Vec<LogRow>, OpsError> {
        Err(OpsError::NotInstalled)
    }

    /// Continues a session opened by `logs`: same reading, permission checked, no new line in the
    /// trail. `lines == 0` only checks access.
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

/// Implementation for when no module plugs in the operations.
pub struct Unavailable;

impl AppOps for Unavailable {}

/// Accepted environment variable name: `[A-Za-z_][A-Za-z0-9_]*`, up to 128 characters.
pub fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    starts && name.len() <= 128 && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Accepted domain: `[a-z0-9-]` labels separated by dots, up to 253 characters, without scheme or
/// path (it becomes a Caddyfile line, so nothing outside this list passes).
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
