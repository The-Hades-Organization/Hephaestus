//! Refusal of a destructive action without confirmation, coming from the MCP server.

use hephaestus_api::ControlAction;
use hephaestus_api::tr;

use super::Manager;
use crate::actor::Caller;
use crate::audit::Operation;
use crate::authz::PERM_APP_MANAGE;
use crate::error::CoreError;

impl Manager {
    /// Writes to the trail that `caller` tried `action` on `name` without confirming and was refused.
    ///
    /// It goes through the same check as `control_app`: a caller who cannot see the app gets 404
    /// and one who cannot manage it gets 403, with no refusal record (Strig already audits that as
    /// a denial). The recorded operation is the one that was tried, with outcome `invalid_request`.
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
            // The refusal is the expected result: the record was written.
            Ok(()) | Err(CoreError::Invalid(_)) => Ok(()),
            Err(other) => Err(other),
        }
    }
}
