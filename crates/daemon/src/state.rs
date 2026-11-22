use std::sync::Arc;

use hephaestus_core::CoreError;
use hephaestus_core::manager::Manager;
use tracing::Span;

use crate::error::ApiError;

/// Estado compartilhado dos handlers: só o `Manager`, que concentra autorização e auditoria.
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

    /// O mesmo `Manager`, para o painel web: ele autentica por sessão, mas a decisão de acesso e a
    /// auditoria continuam sendo do `Manager`.
    pub fn manager(&self) -> Arc<Manager> {
        Arc::clone(&self.manager)
    }

    /// O `Manager` é síncrono (SQLite, systemd): roda fora do laço de eventos, carregando o span da
    /// requisição para que os logs de dentro levem o identificador dela.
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
                tracing::error!(error = %error, "tarefa do núcleo terminou sem resultado");
                Err(ApiError::internal())
            }
        }
    }
}
