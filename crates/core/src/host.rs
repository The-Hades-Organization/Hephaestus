use crate::app::LinuxUser;
use crate::error::CoreError;

/// Ensures that the app's Linux user exists. Behind a trait so it can be tested without root.
pub trait UserProvisioner: Send + Sync {
    /// Idempotent: does not fail if the user already exists.
    fn ensure_user(&self, user: &LinuxUser) -> Result<(), CoreError>;
    /// Does the account already exist on the system? Default implementation (test doubles): no.
    fn exists(&self, _user: &LinuxUser) -> Result<bool, CoreError> {
        Ok(false)
    }
    /// Idempotent: does not fail if the user no longer exists. Default implementation: nothing to
    /// remove.
    fn remove_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
        Ok(())
    }
    /// `(uid, gid)` of the user, to run processes as that user (the migration). `None`: no real
    /// identity (test doubles); the process runs as the daemon.
    fn credentials(&self, _user: &LinuxUser) -> Result<Option<(u32, u32)>, CoreError> {
        Ok(None)
    }
    /// Hands the ownership of `dir` to the user (and to the user's primary group). Default
    /// implementation: nothing to do (the test doubles have no real user).
    fn own_dir(&self, _user: &LinuxUser, _dir: &std::path::Path) -> Result<(), CoreError> {
        Ok(())
    }
}
