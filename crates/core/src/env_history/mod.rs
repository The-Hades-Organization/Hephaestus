//! Version history of each app's `env`.
//!
//! Each change writes a row to `env_versions`: who, when, from where and the diff of names. The whole text of
//! the file is encrypted (`key.rs`); the `fingerprints` column keeps only the HMAC of each name's value,
//! which is enough to say "changed" without keeping the value in the clear. Nothing here returns a value:
//! whoever needs the text (the rollback) calls `open_text` inside the daemon.

pub mod key;

use std::collections::BTreeMap;

use hephaestus_api::tr;
use hephaestus_api::{EnvDiffView, EnvOrigin, EnvVersionView};
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::CoreError;
use crate::store::Db;

pub use key::EnvHistoryKey;

pub const DEFAULT_RETENTION: u32 = 50;
pub const MAX_RETENTION: u32 = 500;

/// Actor and interface of the versions created by the daemon's startup.
const SYSTEM_ACTOR: &str = "system";
const SYSTEM_INTERFACE: &str = "system";

/// The env at an instant: the exact text of the file and the value of each name (the last duplicate wins).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvSnapshot {
    pub text: String,
    pub values: BTreeMap<String, String>,
}

impl EnvSnapshot {
    pub fn parse(text: String) -> Self {
        let values = crate::env::entry_values(&text);
        Self { text, values }
    }
}

/// Who made the change and what kind of change it is.
#[derive(Debug, Clone)]
pub struct VersionMeta {
    pub at_ms: i64,
    pub actor: String,
    pub interface: String,
    pub origin: EnvOrigin,
    pub restored_from: Option<u32>,
}

/// Difference in names between two versions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

fn diff_fingerprints(from: &BTreeMap<String, String>, to: &BTreeMap<String, String>) -> NameDiff {
    let mut diff = NameDiff::default();
    for (name, print) in to {
        match from.get(name) {
            None => diff.added.push(name.clone()),
            Some(old) if old != print => diff.changed.push(name.clone()),
            Some(_) => {}
        }
    }
    diff.removed = from
        .keys()
        .filter(|name| !to.contains_key(*name))
        .cloned()
        .collect();
    diff
}

struct StoredRow {
    version: u32,
    at_ms: i64,
    actor: String,
    interface: String,
    origin: String,
    restored_from: Option<u32>,
    added: String,
    removed: String,
    changed: String,
}

const ROW_COLUMNS: &str =
    "version, at_ms, actor, interface, origin, restored_from, added, removed, changed";

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredRow> {
    Ok(StoredRow {
        version: row.get(0)?,
        at_ms: row.get(1)?,
        actor: row.get(2)?,
        interface: row.get(3)?,
        origin: row.get(4)?,
        restored_from: row.get(5)?,
        added: row.get(6)?,
        removed: row.get(7)?,
        changed: row.get(8)?,
    })
}

fn names(json: &str) -> Result<Vec<String>, CoreError> {
    serde_json::from_str(json).map_err(|e| {
        CoreError::Internal(tr!(
            "unreadable list of names in the history: {e}",
            "lista de nomes do histórico ilegível: {e}"
        ))
    })
}

fn view_of(row: StoredRow) -> Result<EnvVersionView, CoreError> {
    let origin = EnvOrigin::parse(&row.origin).ok_or_else(|| {
        CoreError::Internal(tr!(
            "unknown origin in the history: {}",
            "origem desconhecida no histórico: {}",
            row.origin
        ))
    })?;
    Ok(EnvVersionView {
        version: row.version,
        at: crate::iso_utc(row.at_ms),
        actor: row.actor,
        interface: row.interface,
        origin,
        restored_from: row.restored_from,
        added: names(&row.added)?,
        removed: names(&row.removed)?,
        changed: names(&row.changed)?,
    })
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, CoreError> {
    serde_json::to_string(value).map_err(|e| {
        CoreError::Internal(tr!(
            "could not serialize the history: {e}",
            "não consegui serializar o histórico: {e}"
        ))
    })
}

fn latest(conn: &Connection, app: &str) -> Result<Option<u32>, CoreError> {
    Ok(conn.query_row(
        "SELECT MAX(version) FROM env_versions WHERE app = ?1",
        [app],
        |row| row.get::<_, Option<u32>>(0),
    )?)
}

fn stored_fingerprints(
    conn: &Connection,
    app: &str,
    version: u32,
) -> Result<BTreeMap<String, String>, CoreError> {
    let json: Option<String> = conn
        .query_row(
            "SELECT fingerprints FROM env_versions WHERE app = ?1 AND version = ?2",
            params![app, version],
            |row| row.get(0),
        )
        .optional()?;
    let json = json.ok_or(CoreError::NotFound)?;
    serde_json::from_str(&json).map_err(|e| {
        CoreError::Internal(tr!(
            "unreadable fingerprints in the history: {e}",
            "impressões do histórico ilegíveis: {e}"
        ))
    })
}

pub struct EnvHistory {
    key: EnvHistoryKey,
    retention: u32,
}

impl EnvHistory {
    /// `retention` outside `1..=MAX_RETENTION` is a configuration error, not a value adjusted in silence.
    pub fn new(key: EnvHistoryKey, retention: u32) -> Result<Self, CoreError> {
        if !(1..=MAX_RETENTION).contains(&retention) {
            return Err(CoreError::invalid(tr!(
                "the env history retention must be between 1 and {MAX_RETENTION} versions",
                "retenção do histórico de env deve ficar entre 1 e {MAX_RETENTION} versões"
            )));
        }
        Ok(Self { key, retention })
    }

    pub const fn retention(&self) -> u32 {
        self.retention
    }

    fn fingerprints(
        &self,
        app: &str,
        snapshot: &EnvSnapshot,
    ) -> Result<BTreeMap<String, String>, CoreError> {
        snapshot
            .values
            .iter()
            .map(|(name, value)| Ok((name.clone(), self.key.fingerprint(app, name, value)?)))
            .collect()
    }

    /// Inserts the next version and prunes those past the retention. Already inside the transaction.
    fn insert(
        &self,
        conn: &Connection,
        app: &str,
        meta: &VersionMeta,
        snapshot: &EnvSnapshot,
        previous: Option<u32>,
    ) -> Result<u32, CoreError> {
        let version = previous.map_or(1, |last| last.saturating_add(1));
        let prints = self.fingerprints(app, snapshot)?;
        let before = match previous {
            Some(last) => stored_fingerprints(conn, app, last)?,
            None => BTreeMap::new(),
        };
        let diff = diff_fingerprints(&before, &prints);
        let (nonce, sealed) = self.key.seal(app, version, snapshot.text.as_bytes())?;
        conn.execute(
            "INSERT INTO env_versions (app, version, at_ms, actor, interface, origin, restored_from, \
             added, removed, changed, fingerprints, nonce, sealed) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                app,
                version,
                meta.at_ms,
                meta.actor,
                meta.interface,
                meta.origin.as_str(),
                meta.restored_from,
                to_json(&diff.added)?,
                to_json(&diff.removed)?,
                to_json(&diff.changed)?,
                to_json(&prints)?,
                nonce.as_slice(),
                sealed,
            ],
        )?;
        if let Some(cutoff) = version.checked_sub(self.retention) {
            conn.execute(
                "DELETE FROM env_versions WHERE app = ?1 AND version <= ?2",
                params![app, cutoff],
            )?;
        }
        Ok(version)
    }

    /// Stores the version that `after` represents. An app without history first gets a baseline version with
    /// `before`, so that the first change has something to compare with and can be undone.
    pub fn record(
        &self,
        db: &Db,
        app: &str,
        meta: &VersionMeta,
        before: &EnvSnapshot,
        after: &EnvSnapshot,
    ) -> Result<u32, CoreError> {
        db.with(|conn| {
            let tx = conn.transaction()?;
            let mut previous = latest(&tx, app)?;
            if previous.is_none() {
                previous = Some(self.insert(&tx, app, &baseline_meta(meta.at_ms), before, None)?);
            }
            let version = self.insert(&tx, app, meta, after, previous)?;
            tx.commit()?;
            Ok(version)
        })
    }

    /// Creates the baseline version of an app without history. Returns whether it did; a repeat does nothing.
    pub fn seed(
        &self,
        db: &Db,
        app: &str,
        at_ms: i64,
        current: &EnvSnapshot,
    ) -> Result<bool, CoreError> {
        db.with(|conn| {
            let tx = conn.transaction()?;
            if latest(&tx, app)?.is_some() {
                return Ok(false);
            }
            self.insert(&tx, app, &baseline_meta(at_ms), current, None)?;
            tx.commit()?;
            Ok(true)
        })
    }

    /// Undoes a version whose file write failed: the history does not record what did not happen.
    pub fn discard(&self, db: &Db, app: &str, version: u32) -> Result<(), CoreError> {
        db.with(|conn| {
            conn.execute(
                "DELETE FROM env_versions WHERE app = ?1 AND version = ?2",
                params![app, version],
            )?;
            Ok(())
        })
    }

    /// From newest to oldest.
    pub fn list(&self, db: &Db, app: &str) -> Result<Vec<EnvVersionView>, CoreError> {
        db.with(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {ROW_COLUMNS} FROM env_versions WHERE app = ?1 ORDER BY version DESC LIMIT ?2"
            ))?;
            let rows = stmt
                .query_map(params![app, self.retention], read_row)?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter().map(view_of).collect()
        })
    }

    pub fn latest_version(&self, db: &Db, app: &str) -> Result<Option<u32>, CoreError> {
        db.with(|conn| latest(conn, app))
    }

    /// Only names. A version that does not exist (or was already pruned) is `NotFound`.
    pub fn diff(&self, db: &Db, app: &str, from: u32, to: u32) -> Result<EnvDiffView, CoreError> {
        db.with(|conn| {
            let before = stored_fingerprints(conn, app, from)?;
            let after = stored_fingerprints(conn, app, to)?;
            let diff = diff_fingerprints(&before, &after);
            Ok(EnvDiffView {
                from,
                to,
                added: diff.added,
                removed: diff.removed,
                changed: diff.changed,
            })
        })
    }

    /// The text of the file at that version. Internal use by the rollback: it never crosses the API.
    pub fn open_text(&self, db: &Db, app: &str, version: u32) -> Result<String, CoreError> {
        let (nonce, sealed): (Vec<u8>, Vec<u8>) = db.with(|conn| {
            conn.query_row(
                "SELECT nonce, sealed FROM env_versions WHERE app = ?1 AND version = ?2",
                params![app, version],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(CoreError::NotFound)
        })?;
        let plain = self.key.open(app, version, &nonce, &sealed)?;
        String::from_utf8(plain).map_err(|_| {
            CoreError::Internal(
                tr(
                    "history text is not UTF-8",
                    "texto do histórico não é UTF-8",
                )
                .to_string(),
            )
        })
    }
}

fn baseline_meta(at_ms: i64) -> VersionMeta {
    VersionMeta {
        at_ms,
        actor: SYSTEM_ACTOR.to_string(),
        interface: SYSTEM_INTERFACE.to_string(),
        origin: EnvOrigin::Baseline,
        restored_from: None,
    }
}

#[cfg(test)]
mod tests;
