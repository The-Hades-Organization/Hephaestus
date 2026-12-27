use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Value the API shows in place of a variable's real value.
pub const ENV_REDACTED: &str = "***";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVarView {
    pub name: String,
    /// Always [`ENV_REDACTED`]: the clear value never leaves through the API.
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvView {
    /// In alphabetical order.
    pub vars: Vec<EnvVarView>,
}

/// Change to an app's variables: `set` writes or replaces, `unset` removes. A key that appears in
/// neither stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvChange {
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    #[serde(default)]
    pub unset: Vec<String>,
    /// Restarts the app after writing.
    #[serde(default)]
    pub restart: bool,
    /// The change comes from `env import`: the history version gets the `import` origin.
    #[serde(default)]
    pub import: bool,
}

/// Where a version of the env history came from. The enum only gains variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EnvOrigin {
    /// First version of an app: the `env` that already existed when the history began.
    Baseline,
    Set,
    Unset,
    Import,
    Rollback,
    /// The database provisioning wrote `DATABASE_URL`.
    Provision,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

impl EnvOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Set => "set",
            Self::Unset => "unset",
            Self::Import => "import",
            Self::Rollback => "rollback",
            Self::Provision => "provision",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Baseline,
            Self::Set,
            Self::Unset,
            Self::Import,
            Self::Rollback,
            Self::Provision,
        ]
        .into_iter()
        .find(|origin| origin.as_str() == text)
    }
}

/// A version of an app's env. Names only: values never leave through the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVersionView {
    pub version: u32,
    /// UTC instant, ISO 8601 with `Z`.
    pub at: String,
    /// `cli:<user>`, `panel:<user>`, `mcp:<token>` or `system`.
    pub actor: String,
    /// `cli`, `panel`, `mcp`, `webhook` or `system`.
    pub interface: String,
    pub origin: EnvOrigin,
    /// Only on a rollback: the version whose contents were restored.
    #[serde(default)]
    pub restored_from: Option<u32>,
    /// Names that are new compared with the previous env.
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Names whose value changed (decided by an HMAC of the value, never shown).
    pub changed: Vec<String>,
}

/// `GET /v1/apps/{name}/env/history`: newest version first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvHistoryView {
    pub versions: Vec<EnvVersionView>,
    /// How many versions the daemon keeps per app.
    pub retention: u32,
}

/// `GET /v1/apps/{name}/env/diff?from=<v>&to=<v>`: names only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvDiffView {
    pub from: u32,
    pub to: u32,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

/// Body of `POST /v1/apps/{name}/env/rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvRollbackRequest {
    pub version: u32,
    /// Must be the app's name: the rollback replaces all the variables.
    pub confirm: String,
    /// Restarts the app after writing.
    #[serde(default)]
    pub restart: bool,
}

/// Result of the rollback: the history is not rewritten, the rollback is a new version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvRollbackView {
    pub restored_from: u32,
    pub version: u32,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}
