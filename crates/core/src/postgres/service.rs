//! Use cases of the managed database: provision, back up (with an external copy and retention) and
//! restore with a way back to the previous state. It knows nothing of Strig or the audit: the one
//! who decides and records is `Manager`, which calls this service.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hephaestus_api::BackupKind;
use hephaestus_api::tr;

use crate::app::{AppName, ObservedState};
use crate::error::CoreError;
use crate::systemd::{ServiceManager, observed_from};

use super::backups::{BackupEntry, BackupId, BackupStore, expired, is_due};
use super::envfile::{read_key, upsert_key};
use super::offsite::{OffsiteCommand, OffsiteOutcome};
use super::runner::{CommandRunner, ProcessRunner};
use super::secret::{
    OsRandom, Password, RandomSource, database_url, is_managed_url, upgrade_legacy_url,
};
use super::{CliPgAdmin, DbIdent, DbStatus, HealthProbe, PgAdmin, PostgresSettings, TcpHealth};

/// Key of the app's env that receives the connection.
pub const DATABASE_URL_KEY: &str = "DATABASE_URL";

/// Step between two looks at a unit that is stopping.
const STOP_POLL: Duration = Duration::from_millis(100);

/// The dump carries the app's data: only the owner reads it.
const BACKUP_FILE_MODE: u32 = 0o600;

fn msg_busy() -> &'static str {
    tr(
        "there is already a database operation in progress for this app",
        "já existe uma operação de banco em andamento neste app",
    )
}
fn msg_restore_rolled_back() -> &'static str {
    tr(
        "the restore failed; the previous state of the database was restored",
        "o restore falhou; o estado anterior do banco foi restaurado",
    )
}
fn msg_restore_rollback_failed() -> &'static str {
    tr(
        "the restore failed and so did going back to the previous state; the safety dump \
     is still on disk",
        "o restore falhou e a volta ao estado anterior também; o dump de segurança \
     continua em disco",
    )
}

/// The app that the restore stops and starts again.
#[derive(Debug, Clone, Copy)]
pub struct RestoreTarget<'a> {
    pub name: &'a AppName,
    pub port: u16,
    pub unit: &'a str,
    /// Unit of the slot that is not in use. A release that a deploy refused can still be ending there, or serving.
    pub other_slot: Option<&'a str>,
    /// Whether the app is meant to be up: one that keeps crashing, or that systemd gave up on, is not a stopped app.
    pub wanted_up: bool,
    /// Longest wait for the unit to end after it was asked to stop.
    pub stop_timeout: Duration,
}

#[derive(Debug)]
pub struct BackupOutcome {
    pub entry: BackupEntry,
    /// Backups deleted by the retention.
    pub pruned: Vec<BackupId>,
    pub offsite: OffsiteOutcome,
}

#[derive(Debug, Clone, Copy)]
pub struct RestoreOutcome {
    pub restored: BackupId,
    pub safety: BackupId,
    pub healthy: bool,
}

pub struct PostgresService {
    settings: PostgresSettings,
    admin: Arc<dyn PgAdmin>,
    runner: Arc<dyn CommandRunner>,
    health: Arc<dyn HealthProbe>,
    random: Arc<dyn RandomSource>,
    store: BackupStore,
    offsite: Option<OffsiteCommand>,
    busy: Mutex<HashSet<String>>,
    last_attempt: Mutex<HashMap<String, i64>>,
}

/// Marks the app as busy until it goes out of scope.
struct BusyGuard<'a> {
    busy: &'a Mutex<HashSet<String>>,
    name: String,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        lock(self.busy).remove(&self.name);
    }
}

/// A panic while holding the lock must not block the database of every app: the state is only a set.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl PostgresService {
    pub fn new(
        settings: PostgresSettings,
        admin: Arc<dyn PgAdmin>,
        runner: Arc<dyn CommandRunner>,
        health: Arc<dyn HealthProbe>,
        random: Arc<dyn RandomSource>,
    ) -> Result<Self, CoreError> {
        settings.validate()?;
        let store = BackupStore::open(&settings.backup_dir)?;
        let offsite = settings
            .offsite_command
            .as_deref()
            .map(OffsiteCommand::parse)
            .transpose()?;
        Ok(Self {
            settings,
            admin,
            runner,
            health,
            random,
            store,
            offsite,
            busy: Mutex::new(HashSet::new()),
            last_attempt: Mutex::new(HashMap::new()),
        })
    }

    /// Production assembly: real `psql`/`pg_dump`/`pg_restore` and a TCP probe.
    pub fn system(settings: PostgresSettings) -> Result<Self, CoreError> {
        let runner: Arc<dyn CommandRunner> = Arc::new(ProcessRunner);
        let admin = Arc::new(CliPgAdmin::new(settings.clone(), Arc::clone(&runner)));
        Self::new(
            settings,
            admin,
            runner,
            Arc::new(TcpHealth),
            Arc::new(OsRandom),
        )
    }

    fn claim(&self, name: &AppName) -> Result<BusyGuard<'_>, CoreError> {
        if !lock(&self.busy).insert(name.as_str().to_string()) {
            return Err(CoreError::Conflict(msg_busy().to_string()));
        }
        Ok(BusyGuard {
            busy: &self.busy,
            name: name.as_str().to_string(),
        })
    }

    /// Creates role and database and writes `DATABASE_URL` to the env. `true` if it created
    /// something; `false` if everything was already in place (it does not change the password of a
    /// database the app already uses).
    pub fn provision(&self, name: &AppName, env_file: &Path) -> Result<bool, CoreError> {
        let _guard = self.claim(name)?;
        let ident = DbIdent::for_app(name);
        let status = self.admin.status(&ident)?;
        let current_url =
            read_key(env_file, DATABASE_URL_KEY)?.filter(|url| !url.trim().is_empty());
        if current_url.is_some() && status.role_exists && status.database_exists() {
            // App provisioned with the old form of the URL: rewrites it to use the socket, with the
            // same password.
            if let Some(upgraded) = current_url.as_deref().and_then(upgrade_legacy_url) {
                upsert_key(env_file, DATABASE_URL_KEY, &upgraded)?;
            }
            return Ok(false);
        }
        // Someone else's database: writing over it would lose the address and the password.
        if current_url
            .as_deref()
            .is_some_and(|url| !is_managed_url(url, ident.role()))
        {
            return Err(CoreError::Conflict(
                tr(
                    "the app already has a DATABASE_URL that Hephaestus did not write: remove it from the env first",
                    "a app já tem uma DATABASE_URL que o Hephaestus não gravou: tire-a do env antes",
                )
                .to_string(),
            ));
        }
        let password = Password::generate(self.random.as_ref())?;
        self.admin.provision(&ident, &status, &password)?;
        let url = database_url(
            ident.role(),
            &password,
            ident.database(),
            &self.settings.socket_dir,
        );
        upsert_key(env_file, DATABASE_URL_KEY, &url)?;
        Ok(true)
    }

    fn existing_status(&self, ident: &DbIdent) -> Result<DbStatus, CoreError> {
        let status = self.admin.status(ident)?;
        if status.database_exists() {
            Ok(status)
        } else {
            Err(CoreError::NotFound)
        }
    }

    /// Database size and last backup. `NotFound` if the app's database does not exist.
    pub fn view(&self, name: &AppName) -> Result<(DbIdent, u64, Option<BackupEntry>), CoreError> {
        let ident = DbIdent::for_app(name);
        let status = self.existing_status(&ident)?;
        let last = self.store.list(name)?.into_iter().next();
        Ok((ident, status.size_bytes.unwrap_or_default(), last))
    }

    pub fn backups(&self, name: &AppName) -> Result<Vec<BackupEntry>, CoreError> {
        self.store.list(name)
    }

    /// Dump to a partial file that only becomes a backup by renaming; then the external copy and
    /// the retention. A failed copy does not delete the dump; the retention never deletes the
    /// backup just created.
    pub fn backup(
        &self,
        name: &AppName,
        kind: BackupKind,
        now_ms: i64,
    ) -> Result<BackupOutcome, CoreError> {
        let _guard = self.claim(name)?;
        let ident = DbIdent::for_app(name);
        self.existing_status(&ident)?;
        let entry = self.dump_to_store(name, &ident, kind, now_ms)?;
        let offsite = self.copy_offsite(name, entry.id);
        let pruned = self.prune(name, entry.id).unwrap_or_else(|error| {
            tracing::warn!(app = %name, %error, "retention could not delete old backups");
            Vec::new()
        });
        Ok(BackupOutcome {
            entry,
            pruned,
            offsite,
        })
    }

    /// Removes the app's database and role after a final backup (manual kind), which stays in the
    /// backup store. Idempotent: without a database, it only removes a leftover role. Returns the
    /// final backup, if there was one. A backup failure aborts before anything is deleted.
    pub fn drop_database(
        &self,
        name: &AppName,
        now_ms: i64,
    ) -> Result<Option<BackupEntry>, CoreError> {
        let _guard = self.claim(name)?;
        let ident = DbIdent::for_app(name);
        let status = self.admin.status(&ident)?;
        let entry = if status.database_exists() {
            let entry = self.dump_to_store(name, &ident, BackupKind::Manual, now_ms)?;
            if let OffsiteOutcome::Failed(_) = self.copy_offsite(name, entry.id) {
                tracing::warn!(app = %name, backup = %entry.id, "off-site copy of the final backup failed");
            }
            Some(entry)
        } else {
            None
        };
        if status.database_exists() || status.role_exists {
            self.admin.drop_database(&ident)?;
        }
        Ok(entry)
    }

    fn dump_to_store(
        &self,
        name: &AppName,
        ident: &DbIdent,
        kind: BackupKind,
        now_ms: i64,
    ) -> Result<BackupEntry, CoreError> {
        let id = BackupId::new(now_ms, kind);
        let (partial, target) = self.store.prepare(name, id)?;
        if let Err(error) = self.admin.dump(ident, &partial) {
            discard_partial(&partial);
            return Err(error);
        }
        if let Err(error) =
            fs::set_permissions(&partial, fs::Permissions::from_mode(BACKUP_FILE_MODE))
        {
            discard_partial(&partial);
            return Err(error.into());
        }
        if let Err(error) = fs::rename(&partial, &target) {
            discard_partial(&partial);
            return Err(error.into());
        }
        self.store.find(name, id)
    }

    fn copy_offsite(&self, name: &AppName, id: BackupId) -> OffsiteOutcome {
        let Some(command) = &self.offsite else {
            return OffsiteOutcome::Skipped;
        };
        match self.store.path_of(name, id) {
            Ok(file) => command.copy(
                self.runner.as_ref(),
                self.settings.offsite_timeout,
                &file,
                name,
                id,
            ),
            Err(error) => {
                tracing::warn!(app = %name, backup = %id, %error, "off-site copy without the backup's path");
                OffsiteOutcome::Failed(super::offsite::OffsiteFailure::NotStarted)
            }
        }
    }

    fn prune(&self, name: &AppName, keep: BackupId) -> Result<Vec<BackupId>, CoreError> {
        let entries = self.store.list(name)?;
        let doomed: Vec<BackupId> = expired(&entries, self.settings.retention)
            .into_iter()
            .filter(|id| *id != keep)
            .collect();
        for id in &doomed {
            self.store.remove(name, *id)?;
        }
        Ok(doomed)
    }

    /// Restores `backup` over the app's database, with no process of the app left. If the app was up, or meant to
    /// be, it starts after; any failure takes the database back to the safety dump made at the beginning.
    pub fn restore(
        &self,
        target: RestoreTarget<'_>,
        services: &dyn ServiceManager,
        backup: BackupId,
        now_ms: i64,
    ) -> Result<RestoreOutcome, CoreError> {
        let _guard = self.claim(target.name)?;
        let ident = DbIdent::for_app(target.name);
        self.existing_status(&ident)?;
        let source = self.store.find(target.name, backup)?;
        let source_path = self.store.path_of(target.name, source.id)?;
        self.admin.check_restorable(&ident)?;
        let state = observed_from(&services.status(target.unit)?);
        let was_running = state == ObservedState::Running
            || (matches!(state, ObservedState::Transitioning | ObservedState::Failed)
                && target.wanted_up);
        let other_slot = match target.other_slot {
            Some(unit) if is_busy(observed_from(&services.status(unit)?)) => Some(unit),
            _ => None,
        };

        let safety_path = self
            .store
            .path_of(target.name, BackupId::new(now_ms, BackupKind::PreRestore))?;
        let mut busy = other_slot
            .into_iter()
            .chain(is_busy(state).then_some(target.unit));
        if let Err(error) =
            busy.try_for_each(|unit| stop_and_wait(services, unit, target.stop_timeout))
        {
            self.start_if(was_running, services, target.unit);
            return Err(error);
        }
        let safety = match self.dump_to_store(target.name, &ident, BackupKind::PreRestore, now_ms) {
            Ok(entry) => entry,
            Err(error) => {
                self.start_if(was_running, services, target.unit);
                return Err(error);
            }
        };

        let healthy = match self.restore_and_check(
            &ident,
            &source_path,
            &target,
            services,
            was_running,
        ) {
            Ok(healthy) => healthy,
            Err(error) => {
                tracing::warn!(app = %target.name, %error, "restore failed; going back to the safety dump");
                return Err(self.roll_back(&ident, &safety_path, &target, services, was_running));
            }
        };
        if !healthy {
            return Err(self.roll_back(&ident, &safety_path, &target, services, was_running));
        }
        Ok(RestoreOutcome {
            restored: source.id,
            safety: safety.id,
            healthy,
        })
    }

    fn restore_and_check(
        &self,
        ident: &DbIdent,
        source: &Path,
        target: &RestoreTarget<'_>,
        services: &dyn ServiceManager,
        was_running: bool,
    ) -> Result<bool, CoreError> {
        self.admin.restore(ident, source)?;
        if !was_running {
            return Ok(true);
        }
        start(services, target.unit)?;
        Ok(self
            .health
            .wait_healthy(target.port, self.settings.health_attempts))
    }

    fn start_if(&self, was_running: bool, services: &dyn ServiceManager, unit: &str) {
        if was_running && let Err(error) = start(services, unit) {
            tracing::error!(unit, %error, "the app did not come back up");
        }
    }

    /// Stops the app, restores the safety dump and starts it again. The returned error is the one
    /// the API shows.
    fn roll_back(
        &self,
        ident: &DbIdent,
        safety: &Path,
        target: &RestoreTarget<'_>,
        services: &dyn ServiceManager,
        was_running: bool,
    ) -> CoreError {
        let outcome = (|| {
            if was_running {
                stop_and_wait(services, target.unit, target.stop_timeout)?;
            }
            self.admin.restore(ident, safety)?;
            if was_running {
                start(services, target.unit)?;
            }
            Ok::<(), CoreError>(())
        })();
        match outcome {
            Ok(()) => CoreError::Conflict(msg_restore_rolled_back().to_string()),
            Err(error) => {
                tracing::error!(app = %target.name, %error, "going back to the safety dump failed");
                CoreError::Internal(msg_restore_rollback_failed().to_string())
            }
        }
    }

    /// Is this app's scheduled backup due now? If so, records the attempt (so as not to repeat
    /// every minute when it fails) and returns `true`. Only considers apps with a database.
    pub fn claim_scheduled(&self, name: &AppName, now_ms: i64) -> Result<bool, CoreError> {
        let ident = DbIdent::for_app(name);
        if !self.admin.status(&ident)?.database_exists() {
            return Ok(false);
        }
        let last_backup = self
            .store
            .list(name)?
            .into_iter()
            .find(|entry| entry.id.kind() != BackupKind::PreRestore)
            .map(|entry| entry.id.at_ms());
        let mut attempts = lock(&self.last_attempt);
        let last_attempt = attempts.get(name.as_str()).copied();
        if !is_due(
            now_ms,
            self.settings.hour_for(name.as_str()),
            last_backup,
            last_attempt,
        ) {
            return Ok(false);
        }
        attempts.insert(name.as_str().to_string(), now_ms);
        Ok(true)
    }
}

/// Clears the count of failed starts first: systemd refuses to start an app that crashed too many times in a row.
fn start(services: &dyn ServiceManager, unit: &str) -> Result<(), CoreError> {
    if let Err(error) = services.reset_failed(unit) {
        tracing::warn!(unit, %error, "could not clear the failed state");
    }
    services.start(unit)
}

/// The unit has a process, or can have one in a moment: systemd is starting it, stopping it or about to try again.
fn is_busy(state: ObservedState) -> bool {
    matches!(state, ObservedState::Running | ObservedState::Transitioning)
}

/// `StopUnit` returns with the job queued. Until the process ends it can still write to the database, and what it
/// writes after the safety dump would be lost.
fn stop_and_wait(
    services: &dyn ServiceManager,
    unit: &str,
    timeout: Duration,
) -> Result<(), CoreError> {
    services.stop(unit)?;
    let deadline = Instant::now() + timeout;
    loop {
        if !is_busy(observed_from(&services.status(unit)?)) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(CoreError::Unavailable(
                tr("the unit did not stop in time", "a unit não parou a tempo").to_string(),
            ));
        }
        std::thread::sleep(STOP_POLL);
    }
}

fn discard_partial(partial: &Path) {
    if let Err(error) = fs::remove_file(partial)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "the partial dump was not removed");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use super::super::backups::RetentionPolicy;
    use super::super::runner::{CommandOutput, CommandSpec, RunError};
    use super::super::secret::tests::CountingRandom;
    use super::*;
    use crate::systemd::{ResourceUsage, UnitStatus};

    const T0: i64 = 1_700_000_000_000;
    const DAY: i64 = 86_400_000;

    #[derive(Default)]
    struct FakeAdmin {
        state: Mutex<DbStatus>,
        provisions: AtomicU32,
        restores: Mutex<Vec<String>>,
        fail_restore_of: Mutex<Option<String>>,
        fail_dump: Mutex<bool>,
        unrestorable: Mutex<bool>,
    }

    impl FakeAdmin {
        fn with_database() -> Arc<Self> {
            let admin = Self::default();
            *lock(&admin.state) = DbStatus {
                role_exists: true,
                size_bytes: Some(4096),
            };
            Arc::new(admin)
        }
    }

    impl PgAdmin for FakeAdmin {
        fn status(&self, _: &DbIdent) -> Result<DbStatus, CoreError> {
            Ok(*lock(&self.state))
        }
        fn provision(&self, _: &DbIdent, _: &DbStatus, _: &Password) -> Result<(), CoreError> {
            self.provisions.fetch_add(1, Ordering::SeqCst);
            *lock(&self.state) = DbStatus {
                role_exists: true,
                size_bytes: Some(8192),
            };
            Ok(())
        }
        fn dump(&self, _: &DbIdent, dest: &Path) -> Result<(), CoreError> {
            if *lock(&self.fail_dump) {
                fs::write(dest, b"meio").unwrap();
                return Err(CoreError::Internal("dump falhou".into()));
            }
            fs::write(dest, b"dump").unwrap();
            Ok(())
        }
        fn drop_database(&self, _: &DbIdent) -> Result<(), CoreError> {
            *lock(&self.state) = DbStatus::default();
            Ok(())
        }
        fn check_restorable(&self, _: &DbIdent) -> Result<(), CoreError> {
            if *lock(&self.unrestorable) {
                return Err(CoreError::Conflict("concessões encadeadas".into()));
            }
            Ok(())
        }
        fn restore(&self, _: &DbIdent, src: &Path) -> Result<(), CoreError> {
            let file = src.file_name().unwrap().to_string_lossy().into_owned();
            lock(&self.restores).push(file.clone());
            match lock(&self.fail_restore_of).as_deref() {
                Some(bad) if file.contains(bad) => {
                    Err(CoreError::Internal("restore falhou".into()))
                }
                _ => Ok(()),
            }
        }
    }

    struct FakeServices {
        running: Mutex<bool>,
        calls: Mutex<Vec<&'static str>>,
    }

    impl FakeServices {
        fn new(running: bool) -> Self {
            Self {
                running: Mutex::new(running),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl ServiceManager for FakeServices {
        fn install_unit(&self, _: &str, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn start(&self, _: &str) -> Result<(), CoreError> {
            *lock(&self.running) = true;
            lock(&self.calls).push("start");
            Ok(())
        }
        fn stop(&self, _: &str) -> Result<(), CoreError> {
            *lock(&self.running) = false;
            lock(&self.calls).push("stop");
            Ok(())
        }
        fn restart(&self, _: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn status(&self, _: &str) -> Result<UnitStatus, CoreError> {
            let active = if *lock(&self.running) {
                "active"
            } else {
                "inactive"
            };
            Ok(UnitStatus {
                load_state: "loaded".into(),
                active_state: active.into(),
                sub_state: String::new(),
            })
        }
        fn usage(&self, _: &str) -> ResourceUsage {
            ResourceUsage::default()
        }
    }

    struct FakeHealth(bool);

    impl HealthProbe for FakeHealth {
        fn wait_healthy(&self, _: u16, _: u32) -> bool {
            self.0
        }
    }

    struct FakeRunner {
        success: bool,
        calls: Mutex<Vec<CommandSpec>>,
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, RunError> {
            lock(&self.calls).push(spec.clone());
            Ok(CommandOutput {
                success: self.success,
                code: Some(i32::from(!self.success)),
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    struct Rig {
        service: PostgresService,
        admin: Arc<FakeAdmin>,
        runner: Arc<FakeRunner>,
        dir: std::path::PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn rig(tag: &str, offsite: Option<&str>, copy_ok: bool, healthy: bool) -> Rig {
        let dir = std::env::temp_dir().join(format!("hph-svc-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let settings = PostgresSettings {
            admin_user: "hephaestus".into(),
            socket_dir: "/var/run/postgresql".into(),
            bin_dir: None,
            backup_dir: dir.join("backups"),
            default_backup_hour_utc: 3,
            app_backup_hours: BTreeMap::new(),
            retention: RetentionPolicy {
                daily: 2,
                weekly: 0,
            },
            offsite_command: offsite.map(str::to_string),
            offsite_timeout: Duration::from_secs(5),
            command_timeout: Duration::from_secs(5),
            health_attempts: 1,
        };
        let admin = FakeAdmin::with_database();
        let runner = Arc::new(FakeRunner {
            success: copy_ok,
            calls: Mutex::new(Vec::new()),
        });
        let service = PostgresService::new(
            settings,
            admin.clone(),
            runner.clone(),
            Arc::new(FakeHealth(healthy)),
            Arc::new(CountingRandom::new()),
        )
        .unwrap();
        Rig {
            service,
            admin,
            runner,
            dir,
        }
    }

    fn app() -> AppName {
        AppName::parse("loja").unwrap()
    }

    #[test]
    fn provision_writes_the_url_keeps_other_keys_and_is_idempotent() {
        let rig = rig("prov", None, true, true);
        *lock(&rig.admin.state) = DbStatus::default();
        fs::create_dir_all(&rig.dir).unwrap();
        let env = rig.dir.join("env");
        fs::write(&env, "PORT=8080\n").unwrap();

        assert!(rig.service.provision(&app(), &env).unwrap());
        let content = fs::read_to_string(&env).unwrap();
        assert!(content.contains("PORT=8080"));
        assert!(content.contains("DATABASE_URL=postgres"));

        assert!(!rig.service.provision(&app(), &env).unwrap());
        assert_eq!(rig.admin.provisions.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn provision_upgrades_a_legacy_url_keeping_the_password() {
        let rig = rig("legacy", None, true, true);
        fs::create_dir_all(&rig.dir).unwrap();
        let env = rig.dir.join("env");
        fs::write(
            &env,
            "DATABASE_URL=postgresql://app_loja:s3nha@localhost/app_loja?host=%2Fvar%2Frun%2Fpostgresql\n",
        )
        .unwrap();

        assert!(!rig.service.provision(&app(), &env).unwrap());
        assert_eq!(
            read_key(&env, DATABASE_URL_KEY).unwrap().as_deref(),
            Some("postgresql://app_loja:s3nha@%2Fvar%2Frun%2Fpostgresql/app_loja")
        );
        assert_eq!(rig.admin.provisions.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn provision_does_not_write_over_the_url_of_another_database() {
        let rig = rig("foreign", None, true, true);
        *lock(&rig.admin.state) = DbStatus::default();
        fs::create_dir_all(&rig.dir).unwrap();
        let env = rig.dir.join("env");
        let before = "DATABASE_URL=postgresql://shop:s3cret@db.example.com/shop\n";
        fs::write(&env, before).unwrap();

        let error = rig.service.provision(&app(), &env).unwrap_err();
        assert!(matches!(error, CoreError::Conflict(_)), "{error:?}");
        assert_eq!(fs::read_to_string(&env).unwrap(), before);
        assert_eq!(rig.admin.provisions.load(Ordering::SeqCst), 0);

        // Its own URL, with the database gone: creates it again.
        fs::write(
            &env,
            "DATABASE_URL=postgresql://app_loja:old@%2Fvar%2Frun%2Fpostgresql/app_loja\n",
        )
        .unwrap();
        assert!(rig.service.provision(&app(), &env).unwrap());
    }

    #[test]
    fn backup_file_is_readable_only_by_its_owner() {
        let rig = rig("mode", None, true, true);
        rig.service.backup(&app(), BackupKind::Manual, T0).unwrap();
        let entry = rig.service.backups(&app()).unwrap().remove(0);
        let path = rig.service.store.path_of(&app(), entry.id).unwrap();
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn view_of_an_app_without_database_is_not_found() {
        let rig = rig("view", None, true, true);
        *lock(&rig.admin.state) = DbStatus::default();
        assert!(matches!(rig.service.view(&app()), Err(CoreError::NotFound)));
    }

    #[test]
    fn an_unrestorable_database_is_refused_before_the_app_stops() {
        let rig = rig("unrestorable", None, true, true);
        rig.service.backup(&app(), BackupKind::Manual, T0).unwrap();
        let backup = rig.service.backups(&app()).unwrap().remove(0).id;
        *lock(&rig.admin.unrestorable) = true;
        let services = FakeServices::new(true);
        let name = app();
        let target = RestoreTarget {
            name: &name,
            unit: "hephaestus-loja",
            other_slot: None,
            wanted_up: true,
            port: 8080,
            stop_timeout: Duration::from_secs(5),
        };
        let refused = rig.service.restore(target, &services, backup, T0 + DAY);
        assert!(matches!(refused, Err(CoreError::Conflict(_))));
        assert!(lock(&services.calls).is_empty());
        assert!(lock(&rig.admin.restores).is_empty());
    }

    #[test]
    fn retention_prunes_old_backups_but_never_the_new_one() {
        let rig = rig("ret", None, true, true);
        for n in 0..3 {
            rig.service
                .backup(&app(), BackupKind::Scheduled, T0 + n * DAY)
                .unwrap();
        }
        let listed = rig.service.backups(&app()).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id.at_ms(), (T0 + 2 * DAY) / 1000 * 1000);
    }

    #[test]
    fn failed_dump_leaves_no_partial_file_and_no_backup() {
        let rig = rig("dumpfail", None, true, true);
        *lock(&rig.admin.fail_dump) = true;
        assert!(rig.service.backup(&app(), BackupKind::Manual, T0).is_err());
        assert!(rig.service.backups(&app()).unwrap().is_empty());
        let dir = rig.dir.join("backups").join("loja");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    }

    #[test]
    fn offsite_failure_keeps_the_local_dump_and_is_reported() {
        let rig = rig(
            "offsite",
            Some("rclone copyto {arquivo} r:{app}/{nome}"),
            false,
            true,
        );
        let outcome = rig.service.backup(&app(), BackupKind::Manual, T0).unwrap();
        assert!(matches!(outcome.offsite, OffsiteOutcome::Failed(_)));
        assert_eq!(rig.service.backups(&app()).unwrap().len(), 1);
        assert_eq!(lock(&rig.runner.calls).len(), 1);
    }

    #[test]
    fn without_offsite_command_the_copy_is_skipped() {
        let rig = rig("nooff", None, true, true);
        let outcome = rig.service.backup(&app(), BackupKind::Manual, T0).unwrap();
        assert_eq!(outcome.offsite, OffsiteOutcome::Skipped);
    }

    fn target(name: &AppName) -> RestoreTarget<'_> {
        RestoreTarget {
            name,
            port: 8080,
            unit: "hephaestus-loja.service",
            other_slot: None,
            wanted_up: true,
            stop_timeout: Duration::from_secs(5),
        }
    }

    #[test]
    fn restore_stops_dumps_restores_and_starts_a_running_app() {
        let rig = rig("restok", None, true, true);
        let name = app();
        let backup = rig
            .service
            .backup(&name, BackupKind::Manual, T0)
            .unwrap()
            .entry
            .id;
        let services = FakeServices::new(true);
        let outcome = rig
            .service
            .restore(target(&name), &services, backup, T0 + 5_000)
            .unwrap();
        assert!(outcome.healthy);
        assert_eq!(outcome.safety.kind(), BackupKind::PreRestore);
        assert_eq!(*lock(&services.calls), vec!["stop", "start"]);
        assert_eq!(lock(&rig.admin.restores).len(), 1);
    }

    #[test]
    fn unhealthy_app_after_restore_rolls_back_to_the_safety_dump() {
        let rig = rig("restbad", None, true, false);
        let name = app();
        let backup = rig
            .service
            .backup(&name, BackupKind::Manual, T0)
            .unwrap()
            .entry
            .id;
        let services = FakeServices::new(true);
        let error = rig
            .service
            .restore(target(&name), &services, backup, T0 + 5_000)
            .unwrap_err();
        assert!(matches!(error, CoreError::Conflict(_)));
        let restores = lock(&rig.admin.restores).clone();
        assert_eq!(restores.len(), 2);
        assert!(restores[1].contains("pre-restore"));
        assert!(*lock(&services.running));
    }

    #[test]
    fn rollback_that_fails_is_an_internal_error() {
        let rig = rig("restdouble", None, true, true);
        let name = app();
        let backup = rig
            .service
            .backup(&name, BackupKind::Manual, T0)
            .unwrap()
            .entry
            .id;
        let services = FakeServices::new(false);
        *lock(&rig.admin.fail_restore_of) = Some("-".into());
        let error = rig
            .service
            .restore(target(&name), &services, backup, T0 + 5_000)
            .unwrap_err();
        assert!(matches!(error, CoreError::Internal(_)));
    }

    #[test]
    fn restore_of_a_stopped_app_does_not_start_it() {
        let rig = rig("reststop", None, true, true);
        let name = app();
        let backup = rig
            .service
            .backup(&name, BackupKind::Manual, T0)
            .unwrap()
            .entry
            .id;
        let services = FakeServices::new(false);
        rig.service
            .restore(target(&name), &services, backup, T0 + 5_000)
            .unwrap();
        assert!(lock(&services.calls).is_empty());
    }

    #[test]
    fn unknown_backup_is_not_found_before_touching_the_app() {
        let rig = rig("restnone", None, true, true);
        let name = app();
        let services = FakeServices::new(true);
        let missing = BackupId::new(T0, BackupKind::Manual);
        assert!(matches!(
            rig.service.restore(target(&name), &services, missing, T0),
            Err(CoreError::NotFound)
        ));
        assert!(lock(&services.calls).is_empty());
    }

    #[test]
    fn scheduled_backup_is_claimed_once_per_retry_window() {
        let rig = rig("sched", None, true, true);
        let now = T0.div_euclid(DAY) * DAY + 5 * 3_600_000;
        assert!(rig.service.claim_scheduled(&app(), now).unwrap());
        assert!(!rig.service.claim_scheduled(&app(), now + 60_000).unwrap());
    }

    #[test]
    fn concurrent_operation_on_the_same_app_is_a_conflict() {
        let rig = rig("busy", None, true, true);
        let _held = rig.service.claim(&app()).unwrap();
        assert!(matches!(
            rig.service.backup(&app(), BackupKind::Manual, T0),
            Err(CoreError::Conflict(_))
        ));
    }
}
