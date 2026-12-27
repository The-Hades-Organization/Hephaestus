//! systemd driver over D-Bus (`zbus`). One connection per operation: operations are rare and an idle
//! connection would cost memory in the daemon. Called from `spawn_blocking`; the timeout covers each call.

use std::collections::HashMap;
use std::future::Future;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Duration;

use hephaestus_api::tr;
use hephaestus_core::CoreError;
use hephaestus_core::systemd::{
    CgroupReader, ResourceUsage, ServiceManager, UnitDetails, UnitStatus,
};
use tokio::runtime::Handle;
use zbus::{OwnedObjectPath, OwnedVariant};

const DESTINATION: &str = "org.freedesktop.systemd1";
const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER_INTERFACE: &str = "org.freedesktop.systemd1.Manager";
const UNIT_INTERFACE: &str = "org.freedesktop.systemd1.Unit";
const SERVICE_INTERFACE: &str = "org.freedesktop.systemd1.Service";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const REPLACE_MODE: &str = "replace";
const UNIT_FILE_MODE: u32 = 0o644;
/// Value of `Service.Result` when systemd refuses to start because of too many restarts.
const RESULT_START_LIMIT_HIT: &str = "start-limit-hit";

pub struct DbusServiceManager {
    runtime: Handle,
    unit_dir: PathBuf,
    cgroups: CgroupReader,
    timeout: Duration,
}

impl DbusServiceManager {
    pub fn new(
        runtime: Handle,
        unit_dir: PathBuf,
        cgroup_root: PathBuf,
        timeout: Duration,
    ) -> Self {
        Self {
            runtime,
            unit_dir,
            cgroups: CgroupReader::new(cgroup_root),
            timeout,
        }
    }

    fn block_on<T>(&self, call: impl Future<Output = zbus::Result<T>>) -> Result<T, CoreError> {
        match self
            .runtime
            .block_on(tokio::time::timeout(self.timeout, call))
        {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(CoreError::Unavailable(error.to_string())),
            Err(_) => Err(CoreError::Unavailable(
                tr(
                    "time limit in the call to systemd",
                    "tempo limite na chamada ao systemd",
                )
                .to_string(),
            )),
        }
    }

    fn unit_job(&self, method: &'static str, unit: &str) -> Result<(), CoreError> {
        self.unit_job_with(method, unit, &(unit, REPLACE_MODE))
    }

    fn unit_job_with<B>(&self, method: &'static str, unit: &str, body: &B) -> Result<(), CoreError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        check_unit_name(unit)?;
        self.block_on(async {
            let connection = zbus::Connection::system().await?;
            connection
                .call_method(
                    Some(DESTINATION),
                    MANAGER_PATH,
                    Some(MANAGER_INTERFACE),
                    method,
                    body,
                )
                .await?;
            Ok(())
        })
    }

    fn disable_unit_files(&self, unit: &str) -> Result<(), CoreError> {
        self.block_on(async {
            let connection = zbus::Connection::system().await?;
            connection
                .call_method(
                    Some(DESTINATION),
                    MANAGER_PATH,
                    Some(MANAGER_INTERFACE),
                    "DisableUnitFiles",
                    &(vec![unit], false),
                )
                .await?;
            Ok(())
        })
    }

    fn reload(&self) -> Result<(), CoreError> {
        self.block_on(async {
            let connection = zbus::Connection::system().await?;
            connection
                .call_method(
                    Some(DESTINATION),
                    MANAGER_PATH,
                    Some(MANAGER_INTERFACE),
                    "Reload",
                    &(),
                )
                .await?;
            Ok(())
        })
    }
}

/// The unit name becomes a file name: only what `unit_name`, `template_unit_name` and
/// `instance_unit_name` produce gets through (a single `@`, for template and instance).
fn check_unit_name(unit: &str) -> Result<(), CoreError> {
    let valid = unit.ends_with(".service")
        && !unit.starts_with('.')
        && !unit.starts_with('@')
        && unit.matches('@').count() <= 1
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'));
    if valid {
        Ok(())
    } else {
        Err(CoreError::invalid(tr(
            "invalid unit name",
            "nome de unit inválido",
        )))
    }
}

/// File that defines the unit: the instance `app@2.service` comes from the template file `app@.service`.
fn unit_file_name(unit: &str) -> String {
    match unit.split_once('@') {
        Some((prefix, rest)) if !rest.starts_with('.') => format!("{prefix}@.service"),
        _ => unit.to_string(),
    }
}

/// `app@.service`: only the template file, with no loaded instance to stop.
fn is_template(unit: &str) -> bool {
    unit.contains("@.")
}

fn property_text(
    properties: &HashMap<String, OwnedVariant>,
    key: &str,
) -> Result<String, CoreError> {
    let value = properties
        .get(key)
        .ok_or_else(|| {
            CoreError::Unavailable(tr!(
                "systemd did not report {key}",
                "o systemd não informou {key}"
            ))
        })?
        .try_clone()
        .map_err(|error| CoreError::Unavailable(error.to_string()))?;
    String::try_from(value).map_err(|error| CoreError::Unavailable(error.to_string()))
}

fn property_number<T: TryFrom<OwnedVariant>>(
    properties: &HashMap<String, OwnedVariant>,
    key: &str,
) -> Option<T> {
    properties
        .get(key)?
        .try_clone()
        .ok()
        .and_then(|value| T::try_from(value).ok())
}

impl DbusServiceManager {
    /// All the properties of an interface of the unit (`LoadUnit` + `GetAll`).
    fn unit_properties(
        &self,
        unit: &str,
        interface: &'static str,
    ) -> Result<HashMap<String, OwnedVariant>, CoreError> {
        check_unit_name(unit)?;
        self.block_on(async {
            let connection = zbus::Connection::system().await?;
            let reply = connection
                .call_method(
                    Some(DESTINATION),
                    MANAGER_PATH,
                    Some(MANAGER_INTERFACE),
                    "LoadUnit",
                    &(unit,),
                )
                .await?;
            let path: OwnedObjectPath = reply.body().deserialize()?;
            let reply = connection
                .call_method(
                    Some(DESTINATION),
                    path.as_str(),
                    Some(PROPERTIES_INTERFACE),
                    "GetAll",
                    &(interface,),
                )
                .await?;
            reply.body().deserialize()
        })
    }
}

impl ServiceManager for DbusServiceManager {
    fn install_unit(&self, unit: &str, contents: &str) -> Result<(), CoreError> {
        check_unit_name(unit)?;
        let final_path = self.unit_dir.join(unit);
        let temp_path = self.unit_dir.join(format!(".{unit}.tmp"));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(UNIT_FILE_MODE)
            .open(&temp_path)
            .and_then(|mut file| {
                file.write_all(contents.as_bytes())?;
                file.sync_all()
            })
            .and_then(|()| std::fs::rename(&temp_path, &final_path));
        if let Err(error) = written {
            if let Err(cleanup) = std::fs::remove_file(&temp_path) {
                tracing::debug!(error = %cleanup, "the unit's temporary file no longer existed");
            }
            return Err(error.into());
        }
        self.reload()
    }

    fn start(&self, unit: &str) -> Result<(), CoreError> {
        self.unit_job("StartUnit", unit)
    }

    fn stop(&self, unit: &str) -> Result<(), CoreError> {
        self.unit_job("StopUnit", unit)
    }

    fn restart(&self, unit: &str) -> Result<(), CoreError> {
        self.unit_job("RestartUnit", unit)
    }

    fn reset_failed(&self, unit: &str) -> Result<(), CoreError> {
        match self.unit_job_with("ResetFailedUnit", unit, &(unit,)) {
            // Unit not loaded: there is no failure state to clear.
            Err(CoreError::Unavailable(detail)) if detail.contains("NoSuchUnit") => Ok(()),
            other => other,
        }
    }

    fn enable(&self, unit: &str) -> Result<(), CoreError> {
        check_unit_name(unit)?;
        // runtime=false writes the link in /etc (survives a reboot); force=true replaces an old link.
        self.block_on(async {
            let connection = zbus::Connection::system().await?;
            connection
                .call_method(
                    Some(DESTINATION),
                    MANAGER_PATH,
                    Some(MANAGER_INTERFACE),
                    "EnableUnitFiles",
                    &(vec![unit], false, true),
                )
                .await?;
            Ok(())
        })?;
        self.reload()
    }

    fn disable(&self, unit: &str) -> Result<(), CoreError> {
        check_unit_name(unit)?;
        if !self.unit_dir.join(unit_file_name(unit)).exists() {
            return Ok(());
        }
        self.disable_unit_files(unit)?;
        self.reload()
    }

    fn remove_unit(&self, unit: &str) -> Result<(), CoreError> {
        check_unit_name(unit)?;
        let path = self.unit_dir.join(unit_file_name(unit));
        if !path.exists() {
            return Ok(());
        }
        if !is_template(unit) {
            self.unit_job("StopUnit", unit)?;
            self.disable_unit_files(unit)?;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        self.reload()
    }

    fn status(&self, unit: &str) -> Result<UnitStatus, CoreError> {
        check_unit_name(unit)?;
        let properties = self.unit_properties(unit, UNIT_INTERFACE)?;
        Ok(UnitStatus {
            load_state: property_text(&properties, "LoadState")?,
            active_state: property_text(&properties, "ActiveState")?,
            sub_state: property_text(&properties, "SubState")?,
        })
    }

    fn usage(&self, unit: &str) -> ResourceUsage {
        self.cgroups.usage(unit)
    }

    fn oom_kills(&self, unit: &str) -> Option<u64> {
        self.cgroups.oom_kills(unit)
    }

    fn details(&self, unit: &str) -> UnitDetails {
        let unit_props = self.unit_properties(unit, UNIT_INTERFACE);
        let service_props = self.unit_properties(unit, SERVICE_INTERFACE);
        if let (Err(error), Err(_)) = (&unit_props, &service_props) {
            tracing::debug!(%unit, %error, "unit details unavailable");
        }
        UnitDetails {
            restarts: service_props
                .as_ref()
                .ok()
                .and_then(|props| property_number(props, "NRestarts")),
            exit_code: service_props
                .as_ref()
                .ok()
                .and_then(|props| property_number(props, "ExecMainStatus")),
            active_since_ms: unit_props
                .as_ref()
                .ok()
                .and_then(|props| property_number::<u64>(props, "ActiveEnterTimestamp"))
                .filter(|micros| *micros > 0)
                .and_then(|micros| i64::try_from(micros / 1_000).ok()),
            start_limit_hit: service_props
                .as_ref()
                .ok()
                .and_then(|props| property_text(props, "Result").ok())
                .is_some_and(|result| result == RESULT_START_LIMIT_HIT),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_is_defined_by_the_template_file() {
        assert_eq!(
            unit_file_name("hephaestus-a@2.service"),
            "hephaestus-a@.service"
        );
        assert_eq!(
            unit_file_name("hephaestus-a@.service"),
            "hephaestus-a@.service"
        );
        assert_eq!(
            unit_file_name("hephaestus-a.service"),
            "hephaestus-a.service"
        );
    }

    #[test]
    fn unit_names_are_restricted_to_service_files() {
        assert!(check_unit_name("hephaestus-api.service").is_ok());
        assert!(check_unit_name("hephaestus-api@.service").is_ok());
        assert!(check_unit_name("hephaestus-api@2.service").is_ok());
        for bad in [
            "",
            "x",
            "a/b.service",
            "../x.service",
            ".hidden.service",
            "a b.service",
            "x.timer",
            "@x.service",
            "a@b@c.service",
        ] {
            assert!(check_unit_name(bad).is_err(), "{bad:?}");
        }
    }
}
