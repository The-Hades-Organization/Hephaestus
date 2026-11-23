//! Métricas históricas de um app: CPU e memória da cgroup e o resultado do health, uma amostra por
//! minuto e retenção de 7 dias. `GET /v1/apps/{nome}/metrics?range=1h|24h|7d`, permissão `app.read`.

use serde::{Deserialize, Serialize};

/// Janela pedida. O servidor decide a resolução (`step_secs` na resposta).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum MetricsRange {
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
}

impl MetricsRange {
    /// Forma textual do fio.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::Day => "24h",
            Self::Week => "7d",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "1h" => Some(Self::Hour),
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            _ => None,
        }
    }

    pub const fn duration_secs(self) -> u64 {
        match self {
            Self::Hour => 3_600,
            Self::Day => 86_400,
            Self::Week => 604_800,
        }
    }
}

/// Resultado do health numa amostra: a porta do app aceitou conexão, ou não.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum HealthResult {
    Healthy,
    Unhealthy,
    /// A unit não estava ativa: não houve o que checar.
    NotRunning,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricPoint {
    /// Instante da amostra (ou do início do balde), ISO 8601 em UTC.
    pub at: String,
    /// Uso de CPU da cgroup no intervalo, em porcentagem de um núcleo. Ausente na primeira amostra
    /// depois de uma pausa ou de uma reinicialização do contador.
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    pub health: HealthResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsSeries {
    pub app: String,
    pub range: MetricsRange,
    /// Largura de cada ponto, em segundos.
    pub step_secs: u64,
    /// Do mais antigo para o mais novo.
    pub points: Vec<MetricPoint>,
}

/// `GET /v1/metrics/summary`: 24 h em 30 pontos de cada app que o chamador lê, numa chamada só
/// (a Frota do painel usa para as sparklines, sem uma consulta por app).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsSummary {
    /// Largura de cada ponto, em segundos (2880 = 48 min).
    pub step_secs: u64,
    pub apps: Vec<MetricsSeries>,
}
