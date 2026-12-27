use serde::{Deserialize, Serialize};

/// A record of the trail. It comes from Strig's `AuditRecord` (`forensic` level); the Hephaestus
/// operation fields come from its `meta`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntryView {
    pub id: i64,
    /// ISO 8601 in UTC.
    pub at: String,
    /// `cli:<user>`, `panel:<user>`, `mcp:<token>` or `system`.
    pub actor: String,
    /// Strig action (`grant_add`, `role_assign`, `decision`...).
    pub action: String,
    pub object: String,
    /// `applied`, `rejected`, `allowed` or `denied`.
    pub outcome: String,
    #[serde(default)]
    pub interface: Option<String>,
    /// Hephaestus operation (`app.create`...), when the record is of an operation.
    #[serde(default)]
    pub operation: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    /// `ok` or the stable error code.
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// Parameters of the operation, with secrets redacted.
    #[serde(default)]
    pub params: Option<serde_json::Value>,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditPage {
    /// Newest first.
    pub entries: Vec<AuditEntryView>,
    /// Pass it in `before_id` for the next page; absent on the last one.
    #[serde(default)]
    pub next_before_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub checked: u64,
    #[serde(default)]
    pub first_bad_id: Option<i64>,
    /// `tampered`, `broken_link`, `unchained`, `gap` or `truncated`.
    #[serde(default)]
    pub reason: Option<String>,
}
