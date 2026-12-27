use serde::{Deserialize, Serialize};

/// One line of the journal of the app's unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// ISO 8601 in UTC.
    pub at: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogPage {
    /// Oldest to newest.
    pub lines: Vec<LogLine>,
}
