use serde::{Deserialize, Deserializer, Serialize};

/// Headers of `POST /v1/apps/{name}/releases`. In lower case, as hyper delivers them.
pub const HEADER_VERSION: &str = "x-hephaestus-version";
pub const HEADER_SHA256: &str = "x-hephaestus-sha256";
pub const HEADER_ARCH: &str = "x-hephaestus-arch";

/// An installed release of an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseView {
    pub version: String,
    pub sha256: String,
    /// `x86_64` or `aarch64`.
    pub arch: String,
    pub size_bytes: u64,
    /// Creation time, ISO 8601 in UTC.
    pub created_at: String,
    /// Actor that published it (`cli:ana`, `panel:x`, `mcp:y`), when the record exists.
    #[serde(default)]
    pub published_by: Option<String>,
    /// `true` for the release that the `current` symlink points to.
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseList {
    pub releases: Vec<ReleaseView>,
}

/// Body of `POST /v1/apps/{name}/rollback`. `release: null` goes back to the previous one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackRequest {
    #[serde(default)]
    pub release: Option<String>,
}

/// Body of `PUT /v1/apps/{name}/domain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainRequest {
    pub domain: String,
}

/// What is live after a deploy or rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeployOutcome {
    /// The requested release became `current` and answered healthy.
    Activated,
    /// The new release did not come up: `current` went back to the previous one (see `reason`).
    RolledBack,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

/// Result of `POST .../releases` and of `POST .../rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployReport {
    pub outcome: DeployOutcome,
    /// The release that was requested (the uploaded one, or the rollback target).
    pub release: ReleaseView,
    /// Version that `current` points to at the end. `None` when the first deploy failed and there
    /// was no previous release.
    #[serde(default)]
    pub current: Option<String>,
    /// `true` when the requested release passed the health check.
    pub health_ok: bool,
    /// Reason for the health failure or for the automatic rollback.
    #[serde(default)]
    pub reason: Option<String>,
    /// Summary of the migration command output, if the app declares one.
    #[serde(default)]
    pub migration_output: Option<String>,
    /// Findings of the check that runs before the migration, one per item. Empty when nothing was
    /// found or the app has no check.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub migration_check: Vec<String>,
    /// How the release was put live. Absent on a server older than the deploy strategy.
    #[serde(default)]
    pub strategy: Option<DeployStrategy>,
    /// Warning when the requested strategy could not be used (memory, for example) and the deploy
    /// went on with the restart.
    #[serde(default)]
    pub notice: Option<String>,
    /// Drain of the old release, when the deploy was blue/green and the switch stayed.
    #[serde(default)]
    pub drain: Option<DrainReport>,
    /// The new release has a pending schema migration and two versions were live together (the
    /// schema has to be compatible with both: expand, then contract).
    #[serde(default)]
    pub migration_warning: Option<String>,
}

/// What the drain of the old release measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrainReport {
    /// Configured drain deadline, in ms.
    pub deadline_ms: u64,
    /// Connections established on the old release's port when the drain started. `None` if they
    /// could not be measured.
    pub connections_at_start: Option<u32>,
    /// Time between the start of the drain and the stop of the old release, in ms.
    pub drained_ms: u64,
    /// Connections still open when the deadline ran out and the old release was killed. `None` if
    /// they could not be measured.
    pub connections_cut: Option<u32>,
}

/// How the deploy switches the release of a single-instance app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeployStrategy {
    /// The new release starts on a temporary port and the Caddy route only changes after health is
    /// ok.
    BlueGreen,
    /// Switches `current`, restarts the unit and waits for health: there is a short window without
    /// answers.
    Restart,
}

impl DeployStrategy {
    pub const ALL: [Self; 2] = [Self::BlueGreen, Self::Restart];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BlueGreen => "blue_green",
            Self::Restart => "restart",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == text)
    }
}

/// Where the effective strategy of an app comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StrategySource {
    /// Chosen through the API, CLI, MCP or panel.
    Chosen,
    /// From the configuration file (`[deploy.apps.<app>] strategy`).
    Config,
    /// Default: `blue_green` with `health_url`, otherwise `restart`.
    Default,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

/// `GET` and `PUT /v1/apps/{name}/deploy-strategy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployStrategyView {
    /// The strategy that the next deploy will try.
    pub strategy: DeployStrategy,
    pub source: StrategySource,
    /// What the next deploy will really do: the same as `strategy`, or `restart` when a blue/green
    /// condition does not hold today. Absent on a server that does not report it yet.
    #[serde(default)]
    pub effective: Option<DeployStrategy>,
    /// Why `effective` differs from `strategy` (domain, instances, memory).
    #[serde(default)]
    pub reason: Option<String>,
}

/// Body of `PUT /v1/apps/{name}/deploy-strategy`. `strategy: null` goes back to the configuration
/// or to the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployStrategyRequest {
    #[serde(default)]
    pub strategy: Option<DeployStrategy>,
}

/// Per-app deploy option that the API stores (and that wins over the daemon's configuration file).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeployOption {
    HealthUrl,
    DrainSecs,
    Github,
}

impl DeployOption {
    pub const ALL: [Self; 3] = [Self::HealthUrl, Self::DrainSecs, Self::Github];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HealthUrl => "health_url",
            Self::DrainSecs => "drain_secs",
            Self::Github => "github",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.as_str() == text)
    }
}

/// GitHub source of an app: where `deploy --from-release` and the webhook pull releases from. The
/// token, the webhook secret and the minisign key stay only in the daemon's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubOptions {
    /// `owner/name`.
    pub repo: String,
    pub asset_pattern: String,
    /// Default `SHA256SUMS`.
    #[serde(default)]
    pub checksums_name: Option<String>,
}

/// An effective value and where it comes from (`chosen`: stored by the API; `config`: the daemon's
/// file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionValue<T> {
    pub value: Option<T>,
    pub source: StrategySource,
}

/// `GET` and `PUT /v1/apps/{name}/deploy-options`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployOptionsView {
    pub health_url: OptionValue<String>,
    pub drain_secs: OptionValue<u64>,
    pub github: OptionValue<GithubOptions>,
}

/// Body of `PUT /v1/apps/{name}/deploy-options`. An absent field does not change; `clear` erases
/// the choice and goes back to the daemon's file (or to the default). Setting and clearing the same
/// field is an error.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployOptionsRequest {
    /// Health URL on loopback; with it the deploy becomes blue/green.
    #[serde(default)]
    pub health_url: Option<String>,
    /// Seconds to drain the old release (0 to 300).
    #[serde(default)]
    pub drain_secs: Option<u64>,
    #[serde(default, deserialize_with = "closed_github")]
    pub github: Option<GithubOptions>,
    #[serde(default)]
    pub clear: Vec<DeployOption>,
}

/// [`GithubOptions`] in a request. The type itself stays open, because it is also part of an answer, where a client
/// accepts the fields of a newer version.
#[derive(Deserialize)]
#[serde(remote = "GithubOptions", deny_unknown_fields)]
struct ClosedGithub {
    repo: String,
    asset_pattern: String,
    #[serde(default)]
    checksums_name: Option<String>,
}

fn closed_github<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<GithubOptions>, D::Error> {
    #[derive(Deserialize)]
    struct Closed(#[serde(with = "ClosedGithub")] GithubOptions);
    Ok(Option::<Closed>::deserialize(deserializer)?.map(|closed| closed.0))
}

/// Body of `POST /v1/apps/{name}/releases/pull`: pulls a release from the app's GitHub source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullReleaseRequest {
    /// Release tag, or `latest` for the most recent published one.
    pub release: String,
}

/// A release published on the app's source (GitHub).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteReleaseView {
    pub tag: String,
    /// Publication time, ISO 8601 in UTC; empty if the source does not give it.
    #[serde(default)]
    pub published_at: Option<String>,
    pub prerelease: bool,
    /// Name of the asset that the app's pattern chose for this machine, if there is one.
    #[serde(default)]
    pub asset: Option<String>,
    /// `true` if this tag is already installed as a release of the app.
    pub installed: bool,
}

/// `GET /v1/apps/{name}/releases/remote`: the latest releases of the source, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteReleaseList {
    pub repo: String,
    pub releases: Vec<RemoteReleaseView>,
}

/// A response header of one of the app's domains. `value: null` removes the header from the app's
/// response (`delete` in Caddy).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderView {
    pub host: String,
    /// Name in lower case.
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
}

impl HeaderView {
    /// A rule stored by an earlier version that this one does not send to Caddy.
    pub fn is_ignored(&self) -> bool {
        self.value.as_deref().is_some_and(header_value_has_braces)
    }
}

/// `{` and `}` are not accepted in the value of a response header.
pub fn header_value_has_braces(value: &str) -> bool {
    value.contains(['{', '}'])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderList {
    pub headers: Vec<HeaderView>,
}

/// Body of `PUT /v1/apps/{name}/headers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeaderRequest {
    pub host: String,
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
}
