use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Valor que a API mostra no lugar do valor real de uma variável.
pub const ENV_REDACTED: &str = "***";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVarView {
    pub name: String,
    /// Sempre [`ENV_REDACTED`]: o valor em claro nunca sai pela API.
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvView {
    /// Em ordem alfabética.
    pub vars: Vec<EnvVarView>,
}

/// Mudança nas variáveis de um app: `set` grava ou troca, `unset` remove. Chave que não aparece em
/// nenhum dos dois fica como está.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvChange {
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    #[serde(default)]
    pub unset: Vec<String>,
    /// Reinicia o app depois de gravar.
    #[serde(default)]
    pub restart: bool,
    /// A mudança vem de `env import`: a versão do histórico leva a origem `import`.
    #[serde(default)]
    pub import: bool,
}

/// De onde veio uma versão do histórico de env. O enum só ganha variantes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvOrigin {
    /// Primeira versão de um app: o `env` que já existia quando o histórico começou.
    Baseline,
    Set,
    Unset,
    Import,
    Rollback,
    /// A provisão do banco gravou `DATABASE_URL`.
    Provision,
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

/// Uma versão do env de um app. Só nomes: valores nunca saem pela API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVersionView {
    pub version: u32,
    /// Instante UTC, ISO 8601 com `Z`.
    pub at: String,
    /// `cli:<usuário>`, `panel:<usuário>`, `mcp:<token>` ou `system`.
    pub actor: String,
    /// `cli`, `panel`, `mcp`, `webhook` ou `system`.
    pub interface: String,
    pub origin: EnvOrigin,
    /// Só no rollback: a versão cujo conteúdo foi restaurado.
    #[serde(default)]
    pub restored_from: Option<u32>,
    /// Nomes novos em relação ao env anterior.
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Nomes cujo valor mudou (decidido por HMAC do valor, nunca exibido).
    pub changed: Vec<String>,
}

/// `GET /v1/apps/{nome}/env/history`: da versão mais nova à mais antiga.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvHistoryView {
    pub versions: Vec<EnvVersionView>,
    /// Quantas versões o daemon guarda por app.
    pub retention: u32,
}

/// `GET /v1/apps/{nome}/env/diff?from=<v>&to=<v>`: só nomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvDiffView {
    pub from: u32,
    pub to: u32,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

/// Corpo de `POST /v1/apps/{nome}/env/rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvRollbackRequest {
    pub version: u32,
    /// Tem de ser o nome do app: o rollback troca todas as variáveis.
    pub confirm: String,
    /// Reinicia o app depois de gravar.
    #[serde(default)]
    pub restart: bool,
}

/// Resultado do rollback: o histórico não é reescrito, o rollback é uma versão nova.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvRollbackView {
    pub restored_from: u32,
    pub version: u32,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}
