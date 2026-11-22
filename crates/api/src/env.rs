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
}
