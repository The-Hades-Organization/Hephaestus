//! Backup files: name, listing, choice of what the retention deletes and when a scheduled backup is due. The
//! state is the directory itself: `<backup_dir>/<app>/<instant>-<kind>.dump`.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use hephaestus_api::BackupKind;
use hephaestus_api::tr;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time};

use crate::app::AppName;
use crate::error::CoreError;
use crate::layout::contain;

const DUMP_EXTENSION: &str = "dump";
pub const PARTIAL_SUFFIX: &str = ".partial";
const BACKUP_DIR_MODE: u32 = 0o700;
const MS_PER_SECOND: i64 = 1000;
const MS_PER_HOUR: i64 = 3_600_000;
pub const MS_PER_DAY: i64 = 86_400_000;
/// 1970-01-01 was a Thursday: adding 3 aligns the week to Monday.
const EPOCH_WEEKDAY_OFFSET: i64 = 3;
const DAYS_PER_WEEK: i64 = 7;
/// After an attempt (that worked, failed or found the app without a database), the scheduler waits this long
/// before it tries the same app again.
pub const RETRY_AFTER_MS: i64 = MS_PER_HOUR;
const TIMESTAMP_LEN: usize = 16;

/// Identity of a backup: instant (seconds, UTC) and kind. It becomes a file name, so the grammar is closed:
/// `20231114T221320Z-manual`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupId {
    at_ms: i64,
    kind: BackupKind,
}

impl BackupId {
    pub fn new(at_ms: i64, kind: BackupKind) -> Self {
        Self {
            at_ms: at_ms - at_ms.rem_euclid(MS_PER_SECOND),
            kind,
        }
    }

    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let invalid = || CoreError::invalid(tr("invalid backup id", "id de backup inválido"));
        let (stamp, kind) = text.split_once('-').ok_or_else(invalid)?;
        let kind = BackupKind::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == kind)
            .ok_or_else(invalid)?;
        Ok(Self {
            at_ms: parse_stamp(stamp).ok_or_else(invalid)?,
            kind,
        })
    }

    pub fn at_ms(self) -> i64 {
        self.at_ms
    }

    pub fn kind(self) -> BackupKind {
        self.kind
    }
}

impl std::fmt::Display for BackupId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let stamp = format_stamp(self.at_ms).unwrap_or_default();
        write!(f, "{stamp}-{}", self.kind.as_str())
    }
}

fn format_stamp(ms: i64) -> Option<String> {
    let t = OffsetDateTime::from_unix_timestamp(ms.div_euclid(MS_PER_SECOND)).ok()?;
    Some(format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    ))
}

fn parse_stamp(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let shape_ok = bytes.len() == TIMESTAMP_LEN
        && bytes[8] == b'T'
        && bytes[15] == b'Z'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 15) || b.is_ascii_digit());
    if !shape_ok {
        return None;
    }
    let number = |range: std::ops::Range<usize>| text[range].parse::<u32>().ok();
    let date = Date::from_calendar_date(
        i32::try_from(number(0..4)?).ok()?,
        Month::try_from(u8::try_from(number(4..6)?).ok()?).ok()?,
        u8::try_from(number(6..8)?).ok()?,
    )
    .ok()?;
    let clock = Time::from_hms(
        u8::try_from(number(9..11)?).ok()?,
        u8::try_from(number(11..13)?).ok()?,
        u8::try_from(number(13..15)?).ok()?,
    )
    .ok()?;
    let seconds = PrimitiveDateTime::new(date, clock)
        .assume_utc()
        .unix_timestamp();
    Some(seconds * MS_PER_SECOND)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupEntry {
    pub id: BackupId,
    pub size_bytes: u64,
}

/// Root directory of the backups, canonical, with one subdirectory per app.
#[derive(Debug, Clone)]
pub struct BackupStore {
    root: PathBuf,
}

impl BackupStore {
    /// Creates the root (0700) if it is missing and resolves it. Fails early if the path is not absolute.
    pub fn open(root: &Path) -> Result<Self, CoreError> {
        if !root.is_absolute() {
            return Err(CoreError::invalid(tr(
                "backup_dir must be an absolute path",
                "backup_dir deve ser um caminho absoluto",
            )));
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(BACKUP_DIR_MODE)
            .create(root)?;
        Ok(Self {
            root: root.canonicalize()?,
        })
    }

    fn app_dir(&self, app: &AppName) -> Result<PathBuf, CoreError> {
        contain(&self.root, &self.root.join(app.as_str()))
    }

    /// Path of a backup's dump, inside the root.
    pub fn path_of(&self, app: &AppName, id: BackupId) -> Result<PathBuf, CoreError> {
        let dir = self.app_dir(app)?;
        contain(&self.root, &dir.join(format!("{id}.{DUMP_EXTENSION}")))
    }

    /// Path to write to while the dump runs; it only becomes a backup by a rename.
    pub fn partial_path(&self, app: &AppName, id: BackupId) -> Result<PathBuf, CoreError> {
        let mut path = self.path_of(app, id)?.into_os_string();
        path.push(PARTIAL_SUFFIX);
        Ok(PathBuf::from(path))
    }

    /// Ensures the app's directory (0700) and returns the final path of the backup, without overwriting.
    pub fn prepare(&self, app: &AppName, id: BackupId) -> Result<(PathBuf, PathBuf), CoreError> {
        let dir = self.app_dir(app)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(BACKUP_DIR_MODE)
            .create(&dir)?;
        let target = self.path_of(app, id)?;
        if target.exists() {
            return Err(CoreError::Conflict(
                tr(
                    "there is already a backup at this instant",
                    "já existe um backup neste instante",
                )
                .to_string(),
            ));
        }
        Ok((self.partial_path(app, id)?, target))
    }

    /// Backups of the app, from newest to oldest. A file that does not follow the naming is ignored.
    pub fn list(&self, app: &AppName) -> Result<Vec<BackupEntry>, CoreError> {
        let dir = self.app_dir(app)?;
        let reader = match fs::read_dir(&dir) {
            Ok(reader) => reader,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut entries = Vec::new();
        for item in reader {
            let item = item?;
            let name = item.file_name();
            let Some(stem) = name
                .to_str()
                .and_then(|n| n.strip_suffix(&format!(".{DUMP_EXTENSION}")))
            else {
                continue;
            };
            let Ok(id) = BackupId::parse(stem) else {
                continue;
            };
            entries.push(BackupEntry {
                id,
                size_bytes: item.metadata()?.len(),
            });
        }
        entries.sort_by(|a, b| b.id.at_ms.cmp(&a.id.at_ms));
        Ok(entries)
    }

    pub fn find(&self, app: &AppName, id: BackupId) -> Result<BackupEntry, CoreError> {
        self.list(app)?
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or(CoreError::NotFound)
    }

    pub fn remove(&self, app: &AppName, id: BackupId) -> Result<(), CoreError> {
        fs::remove_file(self.path_of(app, id)?)?;
        Ok(())
    }
}

/// How many backups the retention keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Last backup of each of the N most recent days that have a backup.
    pub daily: u32,
    /// Last backup of each of the N most recent weeks (Monday to Sunday, UTC).
    pub weekly: u32,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            daily: 7,
            weekly: 4,
        }
    }
}

/// Backups that the policy says to delete. `entries` comes from newest to oldest; whatever is not a kept
/// daily or weekly backup is deleted.
pub fn expired(entries: &[BackupEntry], policy: RetentionPolicy) -> Vec<BackupId> {
    let mut days = BTreeSet::new();
    let mut weeks = BTreeSet::new();
    let mut expired = Vec::new();
    for entry in entries {
        let day = entry.id.at_ms.div_euclid(MS_PER_DAY);
        let week = (day + EPOCH_WEEKDAY_OFFSET).div_euclid(DAYS_PER_WEEK);
        let mut keep = false;
        if days.len() < policy.daily as usize && days.insert(day) {
            keep = true;
        }
        if weeks.len() < policy.weekly as usize && weeks.insert(week) {
            keep = true;
        }
        if !keep {
            expired.push(entry.id);
        }
    }
    expired
}

/// Should today's scheduled backup run now? It is due when today's hour (UTC) has passed, there is no backup
/// since that hour and the last attempt was not recent.
pub fn is_due(
    now_ms: i64,
    hour_utc: u8,
    last_backup_ms: Option<i64>,
    last_attempt_ms: Option<i64>,
) -> bool {
    let scheduled = now_ms.div_euclid(MS_PER_DAY) * MS_PER_DAY + i64::from(hour_utc) * MS_PER_HOUR;
    now_ms >= scheduled
        && last_backup_ms.is_none_or(|at| at < scheduled)
        && last_attempt_ms.is_none_or(|at| now_ms - at >= RETRY_AFTER_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = MS_PER_DAY;
    /// 2023-11-14T22:13:20Z, a Tuesday.
    const T0: i64 = 1_700_000_000_000;

    fn entry(at_ms: i64) -> BackupEntry {
        BackupEntry {
            id: BackupId::new(at_ms, BackupKind::Scheduled),
            size_bytes: 1,
        }
    }

    fn newest_first(days_back: impl IntoIterator<Item = i64>) -> Vec<BackupEntry> {
        days_back.into_iter().map(|d| entry(T0 - d * DAY)).collect()
    }

    #[test]
    fn id_round_trips_and_has_a_closed_grammar() {
        let id = BackupId::new(T0, BackupKind::Manual);
        assert_eq!(id.to_string(), "20231114T221320Z-manual");
        assert_eq!(BackupId::parse("20231114T221320Z-manual").unwrap(), id);
        for bad in [
            "",
            "20231114T221320Z",
            "20231114T221320Z-other",
            "../etc/passwd",
            "20231114T221320Z-manual/../x",
            "20231314T221320Z-manual",
            "2023-11-14T221320Z-manual",
        ] {
            assert!(BackupId::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn keeps_seven_daily_and_four_weekly() {
        let entries = newest_first(0..40);
        let dropped = expired(&entries, RetentionPolicy::default());
        let kept = entries.len() - dropped.len();
        // 7 daily (days 0 to 6), plus the last backup of weeks 3 and 4 (days 9 and 16): the week of T0 and
        // the one before are already among the daily ones.
        assert_eq!(kept, 9);
        assert!(!dropped.contains(&entries[9].id));
        assert!(!dropped.contains(&entries[16].id));
        for recent in &entries[..7] {
            assert!(!dropped.contains(&recent.id));
        }
        assert!(dropped.contains(&entries[39].id));
    }

    #[test]
    fn only_the_newest_backup_of_each_day_survives() {
        let hour = 3_600_000;
        let entries = vec![entry(T0), entry(T0 - hour), entry(T0 - 2 * hour)];
        let policy = RetentionPolicy {
            daily: 7,
            weekly: 0,
        };
        assert_eq!(expired(&entries, policy), [entries[1].id, entries[2].id]);
    }

    #[test]
    fn fewer_backups_than_the_limits_keep_everything() {
        let entries = newest_first(0..3);
        assert!(expired(&entries, RetentionPolicy::default()).is_empty());
        assert!(expired(&[], RetentionPolicy::default()).is_empty());
    }

    #[test]
    fn due_only_after_the_hour_and_without_a_backup_since() {
        let day_start = T0.div_euclid(DAY) * DAY;
        let at = |hour: i64| day_start + hour * MS_PER_HOUR;
        assert!(!is_due(at(2), 3, None, None));
        assert!(is_due(at(3), 3, None, None));
        assert!(!is_due(at(5), 3, Some(at(3)), None));
        assert!(is_due(at(5), 3, Some(at(3) - DAY), None));
    }

    #[test]
    fn failed_attempt_waits_before_trying_again() {
        let day_start = T0.div_euclid(DAY) * DAY;
        let now = day_start + 5 * MS_PER_HOUR;
        assert!(!is_due(now, 3, None, Some(now - RETRY_AFTER_MS + 1)));
        assert!(is_due(now, 3, None, Some(now - RETRY_AFTER_MS)));
    }

    #[test]
    fn store_lists_newest_first_and_ignores_foreign_files() {
        let root = std::env::temp_dir().join(format!("hph-bk-{}", std::process::id()));
        let store = BackupStore::open(&root).unwrap();
        let app = AppName::parse("loja").unwrap();
        for at in [T0, T0 + 5_000] {
            let id = BackupId::new(at, BackupKind::Manual);
            let (partial, target) = store.prepare(&app, id).unwrap();
            fs::write(&partial, b"x").unwrap();
            fs::rename(partial, target).unwrap();
        }
        fs::write(store.app_dir(&app).unwrap().join("notas.txt"), b"x").unwrap();
        fs::write(store.app_dir(&app).unwrap().join("lixo.dump"), b"x").unwrap();
        let listed = store.list(&app).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed[0].id.at_ms() > listed[1].id.at_ms());
        assert!(
            store
                .list(&AppName::parse("blog").unwrap())
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            store.find(&app, BackupId::new(T0 + 99_000, BackupKind::Manual)),
            Err(CoreError::NotFound)
        ));
        fs::remove_dir_all(root).ok();
    }
}
