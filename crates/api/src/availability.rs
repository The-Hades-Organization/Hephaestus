//! Disponibilidade contínua de um app: o resultado das checagens periódicas (HTTP no `health_url`
//! ou TCP na porta), o histórico por hora e os incidentes.
//! `GET /v1/apps/{nome}/availability?range=24h|7d|30d` e `GET /v1/availability/summary`,
//! permissão `app.read`.

use serde::{Deserialize, Serialize};

/// Estado do app segundo a última decisão do monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AvailabilityState {
    /// A checagem respondeu.
    Healthy,
    /// Falhou o número de vezes seguidas que o monitor exige, ou a unit devia rodar e está parada.
    Unhealthy,
    /// O estado desejado é parado: não há o que checar e não conta como queda.
    Stopped,
    /// Ainda sem checagem registrada.
    Unknown,
}

impl AvailabilityState {
    /// Forma textual do fio e do banco.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Unhealthy => "unhealthy",
            Self::Stopped => "stopped",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "healthy" => Some(Self::Healthy),
            "unhealthy" => Some(Self::Unhealthy),
            "stopped" => Some(Self::Stopped),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// Como o monitor checou.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProbeKind {
    /// GET no `health_url` do app; 2xx é saudável, redirecionamento não é seguido.
    Http,
    /// Conexão TCP na porta do app.
    Tcp,
    /// Nem chegou a checar: a unit não estava ativa.
    Unit,
}

impl ProbeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Tcp => "tcp",
            Self::Unit => "unit",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "http" => Some(Self::Http),
            "tcp" => Some(Self::Tcp),
            "unit" => Some(Self::Unit),
            _ => None,
        }
    }
}

/// Resultado de uma checagem isolada. Uma falha só vira estado `unhealthy` depois de falhar o
/// número de vezes seguidas que o monitor exige.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CheckResult {
    Ok,
    Failed,
    /// O app devia estar parado: sem checagem, fora da conta de disponibilidade.
    Stopped,
}

impl CheckResult {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "ok" => Some(Self::Ok),
            "failed" => Some(Self::Failed),
            "stopped" => Some(Self::Stopped),
            _ => None,
        }
    }
}

/// Uma checagem do histórico bruto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckView {
    pub at: String,
    pub result: CheckResult,
    pub probe: ProbeKind,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub http_status: Option<u16>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Janela do gráfico. A resolução é de uma hora (os agregados horários).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum AvailabilityRange {
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
}

impl AvailabilityRange {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            "30d" => Some(Self::Month),
            _ => None,
        }
    }

    pub const fn hours(self) -> u64 {
        match self {
            Self::Day => 24,
            Self::Week => 7 * 24,
            Self::Month => 30 * 24,
        }
    }
}

/// Porcentagem de checagens saudáveis nas janelas de 24 h, 7 d e 30 d. Ausente quando a janela
/// não tem nenhuma checagem (app novo, parado o tempo todo ou monitor desligado).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct AvailabilityPercent {
    #[serde(default)]
    pub last_24h: Option<f64>,
    #[serde(default)]
    pub last_7d: Option<f64>,
    #[serde(default)]
    pub last_30d: Option<f64>,
}

/// Um ponto do gráfico: uma hora.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilityPoint {
    /// Início da hora, ISO 8601 em UTC.
    pub at: String,
    /// Checagens feitas na hora, sem contar as de app parado.
    pub checks: u64,
    #[serde(default)]
    pub availability_percent: Option<f64>,
    #[serde(default)]
    pub latency_avg_ms: Option<f64>,
    #[serde(default)]
    pub latency_max_ms: Option<u64>,
}

/// Um período fora do ar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Incident {
    pub started_at: String,
    /// Ausente enquanto o incidente segue aberto.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// Até agora, se aberto.
    pub duration_secs: u64,
    /// Motivo curto da falha que abriu o incidente, como `status 503` ou `sem resposta (ConnectionRefused)`.
    #[serde(default)]
    pub detail: Option<String>,
}

/// Uma mudança de estado. É o ponto de entrada da linha do tempo de eventos.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateTransition {
    pub at: String,
    /// Ausente na primeira checagem do app.
    #[serde(default)]
    pub from: Option<AvailabilityState>,
    pub to: AvailabilityState,
    #[serde(default)]
    pub detail: Option<String>,
}

/// `GET /v1/apps/{nome}/availability`: estado atual, porcentagens, série e incidentes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilityReport {
    pub app: String,
    pub state: AvailabilityState,
    /// Desde quando o app está neste estado.
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub last_check_at: Option<String>,
    #[serde(default)]
    pub probe: Option<ProbeKind>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    /// Código HTTP da última checagem HTTP.
    #[serde(default)]
    pub http_status: Option<u16>,
    /// Motivo curto da última falha, se a última checagem falhou.
    #[serde(default)]
    pub detail: Option<String>,
    pub availability: AvailabilityPercent,
    pub range: AvailabilityRange,
    /// Largura de cada ponto, em segundos.
    pub step_secs: u64,
    /// Do mais antigo para o mais novo.
    pub points: Vec<AvailabilityPoint>,
    /// Do mais novo para o mais antigo, no máximo [`MAX_INCIDENTS`].
    pub incidents: Vec<Incident>,
    /// Mudanças de estado dos últimos 30 dias, da mais nova para a mais antiga.
    pub transitions: Vec<StateTransition>,
    /// Últimas checagens brutas, da mais nova para a mais antiga, no máximo [`MAX_RECENT_CHECKS`].
    pub recent_checks: Vec<CheckView>,
}

/// Teto de incidentes e de transições numa resposta.
pub const MAX_INCIDENTS: usize = 50;
/// Teto de checagens brutas numa resposta.
pub const MAX_RECENT_CHECKS: usize = 20;

/// Uma linha do resumo da frota.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilitySummaryRow {
    pub app: String,
    pub state: AvailabilityState,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub last_check_at: Option<String>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub detail: Option<String>,
    pub availability: AvailabilityPercent,
}

/// `GET /v1/availability/summary`: uma linha por app que o chamador lê.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilitySummary {
    pub apps: Vec<AvailabilitySummaryRow>,
}
