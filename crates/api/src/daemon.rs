//! O próprio daemon: uptime, versão, uso de memória e CPU do processo e da cgroup, e os picos.
//! `GET /v1/daemon?range=1h|24h|7d`, permissão `system.read`.

use serde::{Deserialize, Serialize};

use crate::MetricsRange;

/// Fração do teto de memória da cgroup a partir da qual o pico vira aviso.
pub const PEAK_WARNING_RATIO: f64 = 0.8;

/// Uma leitura do processo num instante. Campo ausente: a fonte não estava legível.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonSampleView {
    /// Instante da leitura, ISO 8601 em UTC.
    pub at: String,
    /// Memória residente do processo.
    #[serde(default)]
    pub rss_bytes: Option<u64>,
    /// CPU do processo no intervalo, em porcentagem de um núcleo. Ausente na primeira amostra
    /// depois de uma reinicialização do daemon (o contador recomeça).
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub open_fds: Option<u32>,
    /// Tamanho do arquivo SQLite (páginas × tamanho da página).
    #[serde(default)]
    pub db_bytes: Option<u64>,
    /// Registros na trilha de auditoria.
    #[serde(default)]
    pub audit_entries: Option<u64>,
    /// `memory.current` da cgroup do daemon (inclui cache de arquivo).
    #[serde(default)]
    pub cgroup_memory_bytes: Option<u64>,
    /// Maior valor de `memory.peak` visto na janela do balde.
    #[serde(default)]
    pub cgroup_peak_bytes: Option<u64>,
    #[serde(default)]
    pub cgroup_swap_bytes: Option<u64>,
}

/// Estado do daemon e a série da janela pedida.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub version: String,
    pub pid: u32,
    /// Instante da subida, ISO 8601 em UTC.
    pub started_at: String,
    pub uptime_secs: u64,
    /// `MemoryMax` da cgroup; ausente sem teto ou sem cgroup legível.
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    /// Maior memória da cgroup vista desde a subida do daemon (`memory.peak` ou, sem ele, o maior
    /// `memory.current` amostrado).
    #[serde(default)]
    pub memory_peak_bytes: Option<u64>,
    /// `memory_peak_bytes` sobre `memory_limit_bytes`.
    #[serde(default)]
    pub peak_ratio: Option<f64>,
    /// O pico passou de 80% do teto.
    pub peak_warning: bool,
    /// A leitura mais recente; ausente se o amostrador ainda não gravou nada.
    #[serde(default)]
    pub current: Option<DaemonSampleView>,
    pub range: MetricsRange,
    /// Largura de cada ponto, em segundos.
    pub step_secs: u64,
    /// Do mais antigo para o mais novo.
    pub points: Vec<DaemonSampleView>,
}
