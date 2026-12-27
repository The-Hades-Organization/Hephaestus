//! Types of the managed database: one database and one role per app, with backup and restore.

use serde::{Deserialize, Serialize};

/// How the backup came to be. Goes into the backup id and the listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BackupKind {
    /// Triggered by the daemon's scheduler.
    Scheduled,
    /// Triggered by `POST .../database/backups`.
    Manual,
    /// Safety dump made before a restore.
    PreRestore,
    /// A value from a newer version, which this one does not know.
    #[serde(other)]
    Unknown,
}

impl BackupKind {
    pub const ALL: [Self; 3] = [Self::Scheduled, Self::Manual, Self::PreRestore];

    /// Stable text form: the one on the wire and in the backup file name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Manual => "manual",
            Self::PreRestore => "pre-restore",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupView {
    pub id: String,
    pub kind: BackupKind,
    /// Instant of the backup, ISO 8601 in UTC.
    pub created_at: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupList {
    /// Newest to oldest.
    pub backups: Vec<BackupView>,
}

/// An app's database. Never carries the password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseView {
    pub name: String,
    pub role: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub last_backup: Option<BackupView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRequest {
    /// Id of a backup from the listing.
    pub backup: String,
    /// Must be the app's name: the restore overwrites the database.
    pub confirm: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreView {
    pub restored_backup: String,
    /// Dump of the previous state, made before restoring.
    pub safety_backup: String,
    /// `true` if the app started and answered after the restore, or if it was stopped and stays stopped.
    pub healthy: bool,
}
