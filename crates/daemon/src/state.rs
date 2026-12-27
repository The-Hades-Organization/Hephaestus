use std::sync::Arc;

use hephaestus_core::CoreError;
use hephaestus_core::manager::Manager;
use tracing::Span;

use crate::error::ApiError;

/// Shared state of the handlers: only the `Manager`, which holds authorization and audit.
#[derive(Clone)]
pub struct AppState {
    manager: Arc<Manager>,
}

impl AppState {
    pub fn new(manager: Manager) -> Self {
        Self {
            manager: Arc::new(manager),
        }
    }

    /// The same `Manager`, for the web panel: the panel authenticates by session, but the access decision and
    /// the audit still belong to the `Manager`.
    pub fn manager(&self) -> Arc<Manager> {
        Arc::clone(&self.manager)
    }

    /// The `Manager` is synchronous (SQLite, systemd): it runs outside the event loop, carrying the request's
    /// span so that the logs from inside have its identifier.
    pub async fn blocking<T, F>(&self, work: F) -> Result<T, ApiError>
    where
        T: Send + 'static,
        F: FnOnce(&Manager) -> Result<T, CoreError> + Send + 'static,
    {
        let manager = Arc::clone(&self.manager);
        let span = Span::current();
        let joined = tokio::task::spawn_blocking(move || span.in_scope(|| work(&manager))).await;
        match joined {
            Ok(result) => result.map_err(ApiError::from),
            Err(error) => {
                tracing::error!(error = %error, "core task ended without a result");
                Err(ApiError::internal())
            }
        }
    }
}
