//! Cria o usuário Linux de cada app com `useradd`, sem shell e sem home.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

    fn exists(&self, user: &LinuxUser) -> Result<bool, CoreError> {
        let passwd = std::fs::read_to_string(&self.passwd_file)?;
        Ok(passwd
            .lines()
            .any(|line| line.split(':').next() == Some(user.as_str())))
    }
}

impl UserProvisioner for UseraddProvisioner {
    fn ensure_user(&self, user: &LinuxUser) -> Result<(), CoreError> {
        if self.exists(user)? {
            return Ok(());
        }
        // Argumentos separados, sem shell: o nome já passou pela validação de `LinuxUser`.
        let mut child = Command::new("useradd")
            .args(["--system", "--no-create-home", "--shell", NOLOGIN_SHELL])
            .arg(user.as_str())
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
                    Err(CoreError::Internal(format!(
                        "useradd terminou com {status}"
                    )))
                };
            }
            if started.elapsed() > USERADD_TIMEOUT {
                child.kill()?;
                child.wait()?;
                return Err(CoreError::Internal(
                    "useradd excedeu o tempo limite".to_string(),
                ));
            }
            std::thread::sleep(POLL_INTERVAL);
        }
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
        // Só o caso "já existe" é exercitado: `ensure_user` não chama `useradd` nesse caminho.
        assert!(provisioner.ensure_user(&present).is_ok());
        std::fs::remove_file(path).ok();
    }
}
