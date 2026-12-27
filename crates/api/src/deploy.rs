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
    /// Findings of the check that runs before the migration, one per item. Empty when nothing was
    /// found or the app has no check.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub migration_check: Vec<String>,
    /// Como a release foi posta no ar. Ausente em servidor anterior à estratégia de deploy.
    #[serde(default)]
    pub strategy: Option<DeployStrategy>,
    /// Aviso quando a estratégia pedida não pôde ser usada (por exemplo, memória) e o deploy
    /// seguiu pelo reinício.
    #[serde(default)]
    pub notice: Option<String>,
    /// Drenagem da release antiga, quando o deploy foi azul/verde e a troca ficou.
    #[serde(default)]
    pub drain: Option<DrainReport>,
    /// Há migração de esquema pendente na release nova e duas versões ficaram no ar juntas
    /// (o esquema precisa ser compatível com as duas: expandir, depois contrair).
    #[serde(default)]
    pub migration_warning: Option<String>,
}

/// O que a drenagem da release antiga mediu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrainReport {
    /// Prazo de drenagem configurado, em ms.
    pub deadline_ms: u64,
    /// Conexões estabelecidas na porta da antiga quando a drenagem começou. `None` se não deu
    /// para medir.
    pub connections_at_start: Option<u32>,
    /// Tempo entre o início da drenagem e a parada da antiga, em ms.
    pub drained_ms: u64,
    /// Conexões ainda abertas quando o prazo venceu e a antiga foi morta. `None` se não deu
    /// para medir.
    pub connections_cut: Option<u32>,
}

/// Como o deploy troca a release de um app de uma instância.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeployStrategy {
    /// A release nova sobe numa porta temporária e a rota do Caddy só muda depois de a saúde ok.
    BlueGreen,
    /// Troca o `current`, reinicia a unit e espera a saúde: há uma janela curta sem resposta.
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

/// De onde vem a estratégia efetiva de um app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StrategySource {
    /// Escolhida pela API, CLI, MCP ou painel.
    Chosen,
    /// Do arquivo de configuração (`[deploy.apps.<app>] strategy`).
    Config,
    /// Padrão: `blue_green` com `health_url`, senão `restart`.
    Default,
}

/// `GET` e `PUT /v1/apps/{nome}/deploy-strategy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployStrategyView {
    /// A estratégia que o próximo deploy vai tentar.
    pub strategy: DeployStrategy,
    pub source: StrategySource,
    /// O que o próximo deploy vai fazer de fato: igual a `strategy`, ou `restart` quando uma
    /// condição do azul/verde não vale hoje. Ausente em servidor anterior a esta medida.
    #[serde(default)]
    pub effective: Option<DeployStrategy>,
    /// Por que `effective` difere de `strategy` (domínio, instâncias, memória).
    #[serde(default)]
    pub reason: Option<String>,
}

/// Corpo de `PUT /v1/apps/{nome}/deploy-strategy`. `strategy: null` volta à configuração ou ao
/// padrão.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployStrategyRequest {
    #[serde(default)]
    pub strategy: Option<DeployStrategy>,
}

/// Opção de deploy por app que a API guarda (e que vence o arquivo de configuração do daemon).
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

/// Fonte GitHub de um app: de onde `deploy --from-release` e o webhook puxam as releases. Token,
/// segredo do webhook e chave minisign continuam só no arquivo do daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubOptions {
    /// `dono/nome`.
    pub repo: String,
    pub asset_pattern: String,
    /// Padrão `checksums.txt`.
    #[serde(default)]
    pub checksums_name: Option<String>,
}

/// Um valor efetivo e de onde ele vem (`chosen`: guardado pela API; `config`: arquivo do daemon).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionValue<T> {
    pub value: Option<T>,
    pub source: StrategySource,
}

/// `GET` e `PUT /v1/apps/{nome}/deploy-options`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployOptionsView {
    pub health_url: OptionValue<String>,
    pub drain_secs: OptionValue<u64>,
    pub github: OptionValue<GithubOptions>,
}

/// Corpo de `PUT /v1/apps/{nome}/deploy-options`. Campo ausente não muda; `clear` apaga a escolha
/// e volta ao arquivo do daemon (ou ao padrão). Definir e apagar o mesmo campo é erro.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployOptionsRequest {
    /// URL de saúde em loopback; com ela o deploy passa a ser azul/verde.
    #[serde(default)]
    pub health_url: Option<String>,
    /// Segundos de drenagem da release antiga (0 a 300).
    #[serde(default)]
    pub drain_secs: Option<u64>,
    #[serde(default)]
    pub github: Option<GithubOptions>,
    #[serde(default)]
    pub clear: Vec<DeployOption>,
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

/// Corpo de `PUT /v1/apps/{nome}/headers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderRequest {
    pub host: String,
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
}
