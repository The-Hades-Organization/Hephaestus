use crate::app::LinuxUser;
use crate::error::CoreError;

/// Garante o usuário Linux do app. Atrás de trait para testar sem root.
pub trait UserProvisioner: Send + Sync {
    /// Idempotente: não falha se o usuário já existe.
    fn ensure_user(&self, user: &LinuxUser) -> Result<(), CoreError>;
}
