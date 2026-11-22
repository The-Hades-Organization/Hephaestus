use crate::app::LinuxUser;
use crate::error::CoreError;

/// Garante o usuário Linux do app. Atrás de trait para testar sem root.
pub trait UserProvisioner: Send + Sync {
    /// Idempotente: não falha se o usuário já existe.
    fn ensure_user(&self, user: &LinuxUser) -> Result<(), CoreError>;
    /// Idempotente: não falha se o usuário já não existe. Implementação padrão: nada a remover.
    fn remove_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
        Ok(())
    }
}
