use serde::{Deserialize, Serialize};

/// Cabeçalhos de `POST /v1/apps/{nome}/releases`. Em minúsculas, como o hyper os entrega.
pub const HEADER_VERSION: &str = "x-hephaestus-version";
pub const HEADER_SHA256: &str = "x-hephaestus-sha256";
pub const HEADER_ARCH: &str = "x-hephaestus-arch";

/// Uma release instalada de um app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseView {
    pub version: String,
    pub sha256: String,
    /// `x86_64` ou `aarch64`.
    pub arch: String,
    pub size_bytes: u64,
    /// Instante de criação, ISO 8601 em UTC.
    pub created_at: String,
    /// Ator que publicou (`cli:ana`, `panel:x`, `mcp:y`), quando o registro existe.
    #[serde(default)]
    pub published_by: Option<String>,
    /// `true` para a release que o symlink `current` aponta.
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseList {
    pub releases: Vec<ReleaseView>,
}

/// Corpo de `POST /v1/apps/{nome}/rollback`. `release: null` volta para a anterior.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackRequest {
    #[serde(default)]
    pub release: Option<String>,
}

/// Corpo de `PUT /v1/apps/{nome}/domain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainRequest {
    pub domain: String,
}

/// O que ficou no ar depois de um deploy ou rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeployOutcome {
    /// A release pedida virou a `current` e respondeu saudável.
    Activated,
    /// A release nova não subiu: o `current` voltou para a anterior (ver `reason`).
    RolledBack,
}

/// Resultado de `POST .../releases` e de `POST .../rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployReport {
    pub outcome: DeployOutcome,
    /// A release que foi pedida (a enviada, ou o alvo do rollback).
    pub release: ReleaseView,
    /// Versão que o `current` aponta ao fim. `None` quando o primeiro deploy falhou e não havia
    /// release anterior.
    #[serde(default)]
    pub current: Option<String>,
    /// `true` quando a release pedida passou na checagem de saúde.
    pub health_ok: bool,
    /// Motivo da falha de saúde ou do rollback automático.
    #[serde(default)]
    pub reason: Option<String>,
    /// Resumo da saída do comando de migração, se o app declara um.
    #[serde(default)]
    pub migration_output: Option<String>,
}

/// Corpo de `POST /v1/apps/{nome}/releases/pull`: puxa uma release da fonte GitHub da app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullReleaseRequest {
    /// Tag da release, ou `latest` para a mais recente publicada.
    pub release: String,
}

/// Uma release publicada na fonte (GitHub) da app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteReleaseView {
    pub tag: String,
    /// Instante da publicação, ISO 8601 em UTC; vazio se a fonte não informa.
    #[serde(default)]
    pub published_at: Option<String>,
    pub prerelease: bool,
    /// Nome do asset que o padrão da app escolheu para esta máquina, se existe.
    #[serde(default)]
    pub asset: Option<String>,
    /// `true` se esta tag já está instalada como release da app.
    pub installed: bool,
}

/// `GET /v1/apps/{nome}/releases/remote`: as últimas releases da fonte, da mais nova à mais antiga.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteReleaseList {
    pub repo: String,
    pub releases: Vec<RemoteReleaseView>,
}

/// Um cabeçalho de resposta de um domínio do app. `value: null` manda remover o cabeçalho da
/// resposta do app (`delete` no Caddy).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderView {
    pub host: String,
    /// Nome em minúsculas.
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderList {
    pub headers: Vec<HeaderView>,
}

/// Corpo de `PUT /v1/apps/{nome}/headers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderRequest {
    pub host: String,
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
}
