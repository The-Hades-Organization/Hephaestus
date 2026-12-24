use crate::app::LinuxUser;
use crate::error::CoreError;

/// Garante o usuário Linux do app. Atrás de trait para testar sem root.
pub trait UserProvisioner: Send + Sync {
    /// Idempotente: não falha se o usuário já existe.
    fn ensure_user(&self, user: &LinuxUser) -> Result<(), CoreError>;
    /// A conta já existe no sistema? Implementação padrão (dublês de teste): não.
    fn exists(&self, _user: &LinuxUser) -> Result<bool, CoreError> {
        Ok(false)
    }
    /// Idempotente: não falha se o usuário já não existe. Implementação padrão: nada a remover.
    fn remove_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
        Ok(())
    }
    /// `(uid, gid)` do usuário, para rodar processos como ele (a migração). `None`: sem identidade
    /// real (dublês de teste); o processo roda como o daemon.
    fn credentials(&self, _user: &LinuxUser) -> Result<Option<(u32, u32)>, CoreError> {
        Ok(None)
    }
    /// Passa a posse de `dir` ao usuário (e ao grupo primário dele). Implementação padrão: nada a
    /// fazer (os dublês de teste não têm usuário real).
    fn own_dir(&self, _user: &LinuxUser, _dir: &std::path::Path) -> Result<(), CoreError> {
        Ok(())
    }
}
