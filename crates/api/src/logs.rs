use serde::{Deserialize, Serialize};

/// Uma linha do journal da unit do app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// ISO 8601 em UTC.
    pub at: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogPage {
    /// Da mais antiga para a mais nova.
    pub lines: Vec<LogLine>,
}
