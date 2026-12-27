//! Recusa de ação destrutiva sem confirmação, vinda do servidor MCP.

use hephaestus_api::ControlAction;
use hephaestus_api::tr;

use super::Manager;
use crate::actor::Caller;
use crate::audit::Operation;
use crate::authz::PERM_APP_MANAGE;
use crate::error::CoreError;

impl Manager {
    /// Grava na trilha que `caller` tentou `action` em `name` sem confirmar e foi recusado.
    ///
    /// Passa pela mesma checagem de `control_app`: quem não enxerga a app recebe 404 e quem não pode
    /// geri-la, 403, sem registro de recusa (o que o Strig já audita como negação). A operação
    /// gravada é a que se tentou, com resultado `invalid_request`.
    pub fn record_refusal(
        &self,
        caller: &Caller,
        name: &str,
        action: ControlAction,
    ) -> Result<(), CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_MANAGE)?;
        let params = serde_json::json!({ "app": name.as_str(), "reason": "confirm_missing" });
        let outcome = self.run_mutation(
            caller,
            &allowed.explanation,
            Operation::from_control(action),
            params,
            || {
                Err::<(), _>(CoreError::invalid(tr(
                    "missing confirmation",
                    "confirmação ausente",
                )))
            },
        );
        match outcome {
            // A recusa é o resultado esperado: o registro foi gravado.
            Ok(()) | Err(CoreError::Invalid(_)) => Ok(()),
            Err(other) => Err(other),
        }
    }
}
