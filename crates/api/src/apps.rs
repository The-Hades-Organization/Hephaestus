use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DesiredState {
    Running,
    Stopped,
}

/// Estado lido do systemd. `Unknown` quando a unit não existe ou o systemd não respondeu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ObservedState {
    Running,
    Stopped,
    Failed,
    Transitioning,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ControlAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub status: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppView {
    pub name: String,
    pub port: u16,
    pub linux_user: String,
    pub memory_max_mb: u32,
    pub cpu_quota_percent: u32,
    #[serde(default)]
    pub domain: Option<String>,
    /// Outros hosts que levam ao app (além de `domain`).
    #[serde(default)]
    pub aliases: Vec<String>,
    pub desired_state: DesiredState,
    pub observed_state: ObservedState,
    /// Versão apontada pelo symlink `current`, se houver.
    #[serde(default)]
    pub current_release: Option<String>,
    /// Instante de criação, ISO 8601 em UTC.
    pub created_at: String,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    /// Tempo de CPU acumulado da cgroup, em microssegundos.
    #[serde(default)]
    pub cpu_usage_usec: Option<u64>,
    /// Reinícios da unit (`NRestarts`). Ausente: o systemd não informou.
    #[serde(default)]
    pub restarts: Option<u32>,
    /// Código de saída do processo principal (`ExecMainStatus`).
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Desde quando a unit está ativa, ISO 8601 em UTC.
    #[serde(default)]
    pub active_since: Option<String>,
    /// Uma entrada por instância, na ordem do índice. Vazio: servidor anterior às instâncias
    /// (um cliente novo trata como uma instância só, a de `port`).
    #[serde(default)]
    pub instances: Vec<InstanceView>,
}

/// Estado de uma instância do app. `port` da instância 0 é a mesma de `AppView::port`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceView {
    pub index: u8,
    pub port: u16,
    pub observed_state: ObservedState,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    #[serde(default)]
    pub cpu_usage_usec: Option<u64>,
    #[serde(default)]
    pub restarts: Option<u32>,
}

/// Corpo de `POST /v1/apps/{nome}/scale`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScaleRequest {
    /// Quantas instâncias o app deve ter (de 1 ao teto do daemon).
    pub instances: u8,
    /// Obrigatório (igual ao nome do app) para reduzir: tira instâncias do ar.
    #[serde(default)]
    pub confirm: Option<String>,
}

/// Corpo de `PUT /v1/apps/{nome}/limits`. Campo ausente mantém o valor atual; ao menos um.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitsRequest {
    #[serde(default)]
    pub memory_max_mb: Option<u32>,
    #[serde(default)]
    pub cpu_quota_percent: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppList {
    pub apps: Vec<AppView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAppRequest {
    pub name: String,
    pub port: u16,
    /// Padrão: `hph-<nome>`.
    #[serde(default)]
    pub linux_user: Option<String>,
    pub memory_max_mb: u32,
    pub cpu_quota_percent: u32,
    #[serde(default)]
    pub domain: Option<String>,
    /// O processo roda com `data/` como diretório de trabalho (o padrão é `current/`), para apps que
    /// gravam em caminhos relativos (`./files`, `./logs`). `data/files` e `data/logs` são criados.
    #[serde(default)]
    pub workdir_data: bool,
}

/// Corpo de `DELETE /v1/apps/{nome}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveAppRequest {
    /// Tem de ser o nome do app: a remoção apaga releases, env e a unit.
    pub confirm: String,
    /// Remove também o banco e o papel do app, depois de um backup final. Padrão: o banco fica.
    #[serde(default)]
    pub drop_database: bool,
}

/// Resultado de `DELETE /v1/apps/{nome}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveAppReport {
    pub name: String,
    /// `true` se o banco e o papel foram removidos nesta chamada.
    pub database_dropped: bool,
    /// Backup final feito antes de remover o banco, quando houve remoção.
    #[serde(default)]
    pub final_backup: Option<String>,
}
