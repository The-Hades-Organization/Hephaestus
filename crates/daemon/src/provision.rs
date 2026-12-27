//! Creates and removes the Linux user of each app with `useradd` and `userdel`, without shell and
//! without home.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use hephaestus_api::tr;
use hephaestus_core::CoreError;
use hephaestus_core::app::LinuxUser;
use hephaestus_core::host::UserProvisioner;

const USERADD_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const NOLOGIN_SHELL: &str = "/usr/sbin/nologin";

pub struct UseraddProvisioner {
    passwd_file: std::path::PathBuf,
}

impl UseraddProvisioner {
    pub fn new(passwd_file: std::path::PathBuf) -> Self {
        Self { passwd_file }
    }

    fn ids_of(&self, user: &LinuxUser) -> Result<(u32, u32), CoreError> {
        let passwd = std::fs::read_to_string(&self.passwd_file)?;
        passwd_ids(&passwd, user.as_str()).ok_or_else(|| {
            CoreError::Internal(tr!(
                "user {user} is not in passwd",
                "usuário {user} não está no passwd"
            ))
        })
    }
}

impl UserProvisioner for UseraddProvisioner {
    fn exists(&self, user: &LinuxUser) -> Result<bool, CoreError> {
        let passwd = std::fs::read_to_string(&self.passwd_file)?;
        Ok(passwd
            .lines()
            .any(|line| line.split(':').next() == Some(user.as_str())))
    }

    fn ensure_user(&self, user: &LinuxUser) -> Result<(), CoreError> {
        if self.exists(user)? {
            return Ok(());
        }
        // Separate arguments, no shell: the name has already passed the `LinuxUser` validation.
        run_with_timeout(
            Command::new("useradd")
                .args(["--system", "--no-create-home", "--shell", NOLOGIN_SHELL])
                .arg(user.as_str()),
            "useradd",
        )
    }

    fn credentials(&self, user: &LinuxUser) -> Result<Option<(u32, u32)>, CoreError> {
        self.ids_of(user).map(Some)
    }

    fn own_dir(&self, user: &LinuxUser, dir: &Path) -> Result<(), CoreError> {
        let (uid, gid) = self.ids_of(user)?;
        std::os::unix::fs::chown(dir, Some(uid), Some(gid))?;
        Ok(())
    }

    fn remove_user(&self, user: &LinuxUser) -> Result<(), CoreError> {
        if !self.exists(user)? {
            return Ok(());
        }
        run_with_timeout(Command::new("userdel").arg(user.as_str()), "userdel")
    }
}

/// `uid` and primary `gid` of the user on a passwd line `name:x:uid:gid:...`.
fn passwd_ids(passwd: &str, user: &str) -> Option<(u32, u32)> {
    let line = passwd
        .lines()
        .find(|line| line.split(':').next() == Some(user))?;
    let mut fields = line.split(':').skip(2);
    let uid = fields.next()?.parse().ok()?;
    let gid = fields.next()?.parse().ok()?;
    Some((uid, gid))
}

fn run_with_timeout(command: &mut Command, what: &str) -> Result<(), CoreError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(CoreError::Internal(tr!(
                    "{what} ended with {status}",
                    "{what} terminou com {status}"
                )))
            };
        }
        if started.elapsed() > USERADD_TIMEOUT {
            child.kill()?;
            child.wait()?;
            return Err(CoreError::Internal(tr!(
                "{what} went over the time limit",
                "{what} excedeu o tempo limite"
            )));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_core::app::AppName;

    #[test]
    fn existing_user_is_not_recreated() {
        let path = std::env::temp_dir().join(format!("hph-prov-passwd-{}", std::process::id()));
        std::fs::write(
            &path,
            "root:x:0:0::/root:/bin/sh\nhph-api:x:900:900::/nonexistent:/usr/sbin/nologin\n",
        )
        .unwrap();
        let provisioner = UseraddProvisioner::new(path.clone());
        let present = LinuxUser::default_for(&AppName::parse("api").unwrap()).unwrap();
        let absent = LinuxUser::default_for(&AppName::parse("web").unwrap()).unwrap();
        assert!(provisioner.exists(&present).unwrap());
        assert!(!provisioner.exists(&absent).unwrap());
        // Only the "already exists" case is exercised: `ensure_user` does not call `useradd` on
        // that path.
        assert!(provisioner.ensure_user(&present).is_ok());
        // Removing someone who no longer exists does not call `userdel` and does not fail.
        assert!(provisioner.remove_user(&absent).is_ok());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn passwd_ids_reads_uid_and_gid_of_the_exact_user() {
        let passwd = "hph-api2:x:901:901::/n:/bin/false\nhph-api:x:900:899::/n:/bin/false\n";
        assert_eq!(passwd_ids(passwd, "hph-api"), Some((900, 899)));
        assert_eq!(passwd_ids(passwd, "hph-web"), None);
        assert_eq!(
            passwd_ids("hph-api:x:abc:1::/n:/bin/false", "hph-api"),
            None
        );
    }
}
