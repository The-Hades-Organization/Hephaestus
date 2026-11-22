use serde::{Deserialize, Serialize};

/// Um registro da trilha. Vem do `AuditRecord` do Themis (nível `forensic`); os campos de
/// operação do Hephaestus saem do `meta` dele.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntryView {
    pub id: i64,
    /// ISO 8601 em UTC.
    pub at: String,
    /// `cli:<usuário>`, `panel:<usuário>`, `mcp:<token>` ou `system`.
    pub actor: String,
    /// Ação do Themis (`grant_add`, `role_assign`, `decision`...).
    pub action: String,
    pub object: String,
    /// `applied`, `rejected`, `allowed` ou `denied`.
    pub outcome: String,
    #[serde(default)]
    pub interface: Option<String>,
    /// Operação do Hephaestus (`app.create`...), quando o registro é de uma operação.
    #[serde(default)]
    pub operation: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    /// `ok` ou o código estável do erro.
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// Parâmetros da operação, com segredos redigidos.
    #[serde(default)]
    pub params: Option<serde_json::Value>,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditPage {
    /// Do mais novo para o mais antigo.
    pub entries: Vec<AuditEntryView>,
    /// Passe em `before_id` para a próxima página; ausente na última.
    #[serde(default)]
    pub next_before_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub checked: u64,
    #[serde(default)]
    pub first_bad_id: Option<i64>,
    /// `tampered`, `broken_link`, `unchained`, `gap` ou `truncated`.
    #[serde(default)]
    pub reason: Option<String>,
}
