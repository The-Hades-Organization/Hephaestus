use serde::{Deserialize, Serialize};

use crate::ControlAction;

/// Request to record a destructive action that the MCP server refused for lack of `confirm`.
/// Hephaestus records the refusal in the trail with the actor of whoever asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpRefusal {
    pub app: String,
    pub action: ControlAction,
}
