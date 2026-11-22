use serde::{Deserialize, Serialize};

use crate::ControlAction;

/// Pedido de registro de uma ação destrutiva que o servidor MCP recusou por falta de `confirm`.
/// O Hephaestus grava a recusa na trilha com o ator de quem pediu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpRefusal {
    pub app: String,
    pub action: ControlAction,
}
