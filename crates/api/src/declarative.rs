//! Config declarativa por app (`hephaestus.toml`): o plano e o resultado do `apply`.
//!
//! O corpo de `POST /v1/declarative/plan` e `/apply` é o próprio TOML (`text/plain`); só as
//! respostas são JSON, e estes tipos são o contrato delas.

use serde::{Deserialize, Serialize};

/// Versão do formato do arquivo que este servidor entende (`version = 1`).
pub const DECLARATIVE_FORMAT_VERSION: u32 = 1;

/// O que o plano faz com um campo. O enum só ganha variantes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ChangeAction {
    /// O campo (ou o app) ainda não existe.
    Create,
    /// O valor atual é outro.
    Change,
    /// O campo existe e o arquivo não o quer mais (domínio, alias, cabeçalho).
    Remove,
    /// Já está como o arquivo descreve.
    Unchanged,
}

impl ChangeAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Change => "change",
            Self::Remove => "remove",
            Self::Unchanged => "unchanged",
        }
    }

    /// `true` quando o `apply` teria o que fazer.
    pub const fn is_pending(self) -> bool {
        !matches!(self, Self::Unchanged)
    }
}

/// Uma linha do plano: um campo do arquivo contra o estado atual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChange {
    /// Caminho do campo, como no arquivo (`app.instances`, `domains.aliases`,
    /// `domains.headers.<host>.<nome>`).
    pub field: String,
    pub action: ChangeAction,
    /// Valor atual; ausente quando o campo não existe. Nunca leva segredo.
    #[serde(default)]
    pub from: Option<String>,
    /// Valor pedido; ausente quando o campo sai.
    #[serde(default)]
    pub to: Option<String>,
    /// `false` quando nenhuma operação da API muda o campo (vem do arquivo de configuração do
    /// daemon, ou o app já existe e o campo só se define na criação).
    pub applicable: bool,
    /// Por que o campo não é aplicável, ou um aviso sobre ele.
    #[serde(default)]
    pub note: Option<String>,
}

/// Resultado de `POST /v1/declarative/plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanReport {
    pub version: u32,
    pub app: String,
    /// `false` quando o app ainda não existe: o `apply` o cria.
    pub app_exists: bool,
    /// SHA-256 (hex) do texto recebido.
    pub file_sha256: String,
    pub changes: Vec<FieldChange>,
    /// Quantos campos o `apply` mudaria (os pendentes que são aplicáveis).
    pub pending: usize,
    /// Quantos campos diferem mas nenhuma operação da API muda (ver `FieldChange::applicable`).
    #[serde(default)]
    pub not_applicable: usize,
    /// Quantas dessas mudanças tiram algo do ar (exigem confirmação no `apply`).
    pub removals: usize,
    /// Avisos que não são mudança: variável de env declarada que falta, por exemplo.
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl PlanReport {
    /// `true` quando o arquivo difere do estado atual em algum campo, aplicável ou não.
    pub fn has_changes(&self) -> bool {
        self.changes.iter().any(|change| change.action.is_pending())
    }
}

/// Como um passo do `apply` terminou. O enum só ganha variantes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StepStatus {
    Applied,
    /// Não aplicável pela API (ver `FieldChange::note`) ou parado por um passo anterior.
    Skipped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyStep {
    pub field: String,
    pub status: StepStatus,
    /// Erro (código estável e mensagem) ou o motivo do salto.
    #[serde(default)]
    pub detail: Option<String>,
}

/// Resultado de `POST /v1/declarative/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyReport {
    /// O plano de que o `apply` partiu.
    pub plan: PlanReport,
    pub steps: Vec<ApplyStep>,
    /// `true` quando nenhum passo falhou nem ficou por fazer.
    pub complete: bool,
    /// Os passos rodaram, mas a trilha de auditoria do `apply` não foi gravada. Os passos
    /// aplicados continuam valendo (cada um já foi auditado pela própria operação).
    #[serde(default)]
    pub audit_failed: bool,
}

/// Resultado de `GET /v1/apps/{nome}/export`: o arquivo do estado atual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportView {
    pub toml: String,
}
