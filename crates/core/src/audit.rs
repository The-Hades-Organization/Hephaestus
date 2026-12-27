//! Single audit trail: Strig's `AuditSink` over the SQLite `audit_log` table.
//!
//! The hash chaining is Strig's (`forensic` level, `Auditor::resume_chain`,
//! `strig::audit::verify_chain_anchored`); here there is only storage, paged reads and the
//! verification in batches. Hephaestus mutations go in as `decision` records with the operation's
//! data in `meta` (`docs/decisions.md`). The table rejects `UPDATE` and `DELETE` by trigger.

use std::sync::Arc;

use hephaestus_api::tr;
use hephaestus_api::{AuditEntryView, AuditPage, ControlAction, ErrorCode, VerifyReport};
use rusqlite::{OptionalExtension, params};
use strig::audit::{ChainError, record_hash, verify_chain_anchored};
use strig::{
    Attributes, AuditAction, AuditError, AuditLevel, AuditOutcome, AuditRecord, AuditSink, Auditor,
    RoleChange, Value,
};

use crate::actor::Interface;
use crate::error::CoreError;
use crate::store::Db;
use crate::{Clock, iso_utc};

/// Cap of items per page of `GET /v1/audit`.
pub const MAX_PAGE: usize = 200;
const VERIFY_BATCH: usize = 500;
const REDACTED: &str = "***";
const MAX_REDACT_DEPTH: usize = 8;
/// Fragments (lower case) that mark a field name as secret.
const SECRET_KEY_FRAGMENTS: [&str; 6] = [
    "password",
    "senha",
    "secret",
    "token",
    "key",
    "authorization",
];

const META_INTERFACE: &str = "interface";
const META_OPERATION: &str = "op";
const META_REQUEST_ID: &str = "request_id";
const META_PARAMS: &str = "params";
const META_RESULT: &str = "result";
const META_DURATION_MS: &str = "duration_ms";
const RESULT_OK: &str = "ok";

/// Hephaestus operation that changes state. The enum only grows: the text goes to the trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    AppCreate,
    AppRemove,
    AppStart,
    AppStop,
    AppRestart,
    AppScale,
    AppLimitsSet,
    AppEnvSet,
    AppEnvRollback,
    AppLogs,
    PanelLogin,
    PanelLoginFailed,
    PanelLogout,
    DeployRelease,
    DeployRollback,
    DeployAutoRollback,
    DeployStrategySet,
    DeployOptionsSet,
    DomainSet,
    DomainClear,
    DomainAliasAdd,
    DomainAliasRemove,
    DomainHeaderSet,
    DomainHeaderUnset,
    DatabaseProvision,
    DatabaseBackup,
    DatabaseRestore,
    DatabaseOffsite,
    DeclarativeApply,
}

impl Operation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppCreate => "app.create",
            Self::AppRemove => "app.remove",
            Self::AppStart => "app.start",
            Self::AppStop => "app.stop",
            Self::AppRestart => "app.restart",
            Self::AppScale => "app.scale",
            Self::AppLimitsSet => "app.limits.set",
            Self::AppEnvSet => "app.env.set",
            Self::AppEnvRollback => "app.env.rollback",
            Self::AppLogs => "app.logs",
            Self::PanelLogin => "panel.login",
            Self::PanelLoginFailed => "panel.login_failed",
            Self::PanelLogout => "panel.logout",
            Self::DeployRelease => "deploy.release",
            Self::DeployRollback => "deploy.rollback",
            Self::DeployAutoRollback => "deploy.auto_rollback",
            Self::DeployStrategySet => "deploy.strategy_set",
            Self::DeployOptionsSet => "deploy.options_set",
            Self::DomainSet => "app.domain_set",
            Self::DomainClear => "app.domain_clear",
            Self::DomainAliasAdd => "app.alias_add",
            Self::DomainAliasRemove => "app.alias_remove",
            Self::DomainHeaderSet => "app.header_set",
            Self::DomainHeaderUnset => "app.header_unset",
            Self::DatabaseProvision => "database.provision",
            Self::DatabaseBackup => "database.backup",
            Self::DatabaseRestore => "database.restore",
            Self::DatabaseOffsite => "database.offsite",
            Self::DeclarativeApply => "declarative.apply",
        }
    }

    pub const fn from_control(action: ControlAction) -> Self {
        match action {
            ControlAction::Start => Self::AppStart,
            ControlAction::Stop => Self::AppStop,
            ControlAction::Restart => Self::AppRestart,
            _ => Self::AppRestart,
        }
    }
}

/// Facts of an operation already executed, written to the record's `meta`.
#[derive(Debug, Clone)]
pub struct OperationReport {
    pub interface: Interface,
    pub operation: Operation,
    pub request_id: String,
    /// Parameters in JSON; `redact` is applied when writing.
    pub params: serde_json::Value,
    /// `Ok` or the stable error code.
    pub result: Result<(), ErrorCode>,
    pub duration_ms: u64,
}

impl OperationReport {
    pub fn into_meta(self) -> Attributes {
        let mut meta = Attributes::new();
        meta.insert(META_INTERFACE.into(), self.interface.as_str().into());
        meta.insert(META_OPERATION.into(), self.operation.as_str().into());
        meta.insert(META_REQUEST_ID.into(), self.request_id.into());
        meta.insert(META_PARAMS.into(), redact(&self.params).to_string().into());
        let result = self.result.map_or_else(ErrorCode::as_str, |()| RESULT_OK);
        meta.insert(META_RESULT.into(), result.into());
        meta.insert(
            META_DURATION_MS.into(),
            i64::try_from(self.duration_ms).unwrap_or(i64::MAX).into(),
        );
        meta
    }
}

/// Meta of a record that is not of an operation (access denial): interface and request id.
pub fn access_meta(interface: Interface, request_id: &str) -> Attributes {
    let mut meta = Attributes::new();
    meta.insert(META_INTERFACE.into(), interface.as_str().into());
    meta.insert(META_REQUEST_ID.into(), request_id.into());
    meta
}

/// Replaces with `***` the value of every field whose name suggests a secret. Limited depth.
pub fn redact(value: &serde_json::Value) -> serde_json::Value {
    redact_at(value, 0)
}

fn redact_at(value: &serde_json::Value, depth: usize) -> serde_json::Value {
    if depth >= MAX_REDACT_DEPTH {
        return serde_json::Value::String(REDACTED.to_string());
    }
    match value {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(key, inner)| {
                    let lower = key.to_ascii_lowercase();
                    let secret = SECRET_KEY_FRAGMENTS.iter().any(|f| lower.contains(f));
                    let shown = if secret {
                        serde_json::Value::String(REDACTED.to_string())
                    } else {
                        redact_at(inner, depth + 1)
                    };
                    (key.clone(), shown)
                })
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(|i| redact_at(i, depth + 1)).collect())
        }
        other => other.clone(),
    }
}

/// Writes each Strig record as a row of `audit_log`.
pub struct SqliteAuditSink {
    db: Db,
}

impl SqliteAuditSink {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

impl AuditSink for SqliteAuditSink {
    fn write(&self, record: &AuditRecord) -> Result<(), AuditError> {
        let hash = record.hash.as_deref().ok_or_else(|| {
            AuditError::Sink(
                tr(
                    "record without a hash: the trail requires the forensic level",
                    "registro sem hash: a trilha exige o nível forensic",
                )
                .into(),
            )
        })?;
        let at_ms = i64::try_from(record.at).map_err(|_| {
            AuditError::Sink(tr("instant out of range", "instante fora da faixa").into())
        })?;
        let json = serde_json::to_string(record)?;
        self.db
            .with(|conn| {
                conn.execute(
                    "INSERT INTO audit_log (at_ms, hash, record) VALUES (?1, ?2, ?3)",
                    params![at_ms, hash, json],
                )?;
                Ok(())
            })
            .map_err(|error| AuditError::Sink(error.to_string()))
    }
}

/// Hash of the last record written, to resume the chain.
pub fn last_hash(db: &Db) -> Result<Option<String>, CoreError> {
    db.with(|conn| {
        Ok(conn
            .query_row(
                "SELECT hash FROM audit_log ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?)
    })
}

/// Id of the trail row with this hash, to link an event to the record that originated it.
pub fn id_of_hash(db: &Db, hash: &str) -> Result<Option<i64>, CoreError> {
    db.with(|conn| {
        Ok(conn
            .query_row(
                "SELECT id FROM audit_log WHERE hash = ?1",
                params![hash],
                |row| row.get(0),
            )
            .optional()?)
    })
}

/// The process's `Auditor`: forensic level, injected clock, chain resumed from the database.
pub fn new_auditor(db: &Db, clock: &Clock) -> Result<Auditor, CoreError> {
    let sink = Arc::new(SqliteAuditSink::new(db.clone()));
    let clock = Arc::clone(clock);
    let auditor = Auditor::new(AuditLevel::Forensic, sink).with_clock(move || clock());
    Ok(match last_hash(db)? {
        Some(hash) => auditor.resume_chain(hash),
        None => auditor,
    })
}

const fn action_text(action: AuditAction) -> &'static str {
    match action {
        AuditAction::GrantAdd => "grant_add",
        AuditAction::GrantRemove => "grant_remove",
        AuditAction::TupleAdd => "tuple_add",
        AuditAction::TupleRemove => "tuple_remove",
        AuditAction::RoleAssign => "role_assign",
        AuditAction::RoleRevoke => "role_revoke",
        AuditAction::Decision => "decision",
        AuditAction::ExclusiveAcquire => "exclusive_acquire",
        AuditAction::ExclusivePreempt => "exclusive_preempt",
        AuditAction::ExclusiveRelease => "exclusive_release",
        AuditAction::ExclusiveExpire => "exclusive_expire",
        AuditAction::MutationPropose => "mutation_propose",
        AuditAction::MutationApprove => "mutation_approve",
        AuditAction::MutationReject => "mutation_reject",
        AuditAction::MutationExpire => "mutation_expire",
        AuditAction::ElevationReview => "elevation_review",
        AuditAction::RecertOpen => "recert_open",
        AuditAction::RecertDecide => "recert_decide",
        AuditAction::RecertClose => "recert_close",
        // Strig's enum is `non_exhaustive`: a future action shows up with a visible name, it does
        // not vanish.
        _ => "unknown",
    }
}

const fn outcome_text(outcome: AuditOutcome) -> &'static str {
    match outcome {
        AuditOutcome::Applied => "applied",
        AuditOutcome::Rejected => "rejected",
        AuditOutcome::Allowed => "allowed",
        AuditOutcome::Denied => "denied",
        AuditOutcome::Pending => "pending",
        // Also `non_exhaustive`: a future outcome shows up as unknown, never as success.
        _ => "unknown",
    }
}

/// Unscoped role given or taken away, in the form the trail records. Strig 1.0's `RoleChange` has
/// no public constructor; its JSON form is stable and is the same one that stays in the record.
pub(crate) fn unscoped_role(subject: &str, role: &str) -> Result<RoleChange, CoreError> {
    let json = serde_json::json!({ "subject": subject, "role": role });
    Ok(serde_json::from_value(json)?)
}

fn meta_str<'a>(record: &'a AuditRecord, key: &str) -> Option<&'a str> {
    record.meta.get(key).and_then(Value::as_str)
}

fn entry_view(id: i64, at_ms: i64, hash: String, record: &AuditRecord) -> AuditEntryView {
    let duration_ms = match record.meta.get(META_DURATION_MS) {
        Some(Value::Int(ms)) => u64::try_from(*ms).ok(),
        _ => None,
    };
    AuditEntryView {
        id,
        at: iso_utc(at_ms),
        actor: record.actor.clone(),
        action: action_text(record.action).to_string(),
        object: record.object.clone(),
        outcome: outcome_text(record.outcome).to_string(),
        interface: meta_str(record, META_INTERFACE).map(str::to_string),
        operation: meta_str(record, META_OPERATION).map(str::to_string),
        request_id: meta_str(record, META_REQUEST_ID).map(str::to_string),
        result: meta_str(record, META_RESULT).map(str::to_string),
        duration_ms,
        params: meta_str(record, META_PARAMS).and_then(|text| serde_json::from_str(text).ok()),
        hash,
    }
}

struct Row {
    id: i64,
    at_ms: i64,
    hash: String,
    record: String,
}

fn read_rows(db: &Db, sql: &str, bind: impl rusqlite::Params) -> Result<Vec<Row>, CoreError> {
    db.with(|conn| {
        let mut statement = conn.prepare(sql)?;
        let rows = statement
            .query_map(bind, |row| {
                Ok(Row {
                    id: row.get(0)?,
                    at_ms: row.get(1)?,
                    hash: row.get(2)?,
                    record: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

/// Optional filters of the trail; each one is an exact equality and all of them apply together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditFilter {
    pub actor: Option<String>,
    pub operation: Option<String>,
    pub outcome: Option<String>,
}

/// Page of the trail, newest first. `limit` above [`MAX_PAGE`] is refused.
pub fn page(db: &Db, before_id: Option<i64>, limit: usize) -> Result<AuditPage, CoreError> {
    page_filtered(db, before_id, limit, &AuditFilter::default())
}

/// Like [`page`], filtering in the query: the page comes out full even when the filter discards
/// almost everything. The fields come from the record's JSON (`actor`, `meta.op`, `outcome`).
pub fn page_filtered(
    db: &Db,
    before_id: Option<i64>,
    limit: usize,
    filter: &AuditFilter,
) -> Result<AuditPage, CoreError> {
    if limit == 0 || limit > MAX_PAGE {
        return Err(CoreError::invalid(tr(
            "limit out of 1..=200",
            "limit fora de 1..=200",
        )));
    }
    let fetch = i64::try_from(limit + 1)
        .map_err(|_| CoreError::invalid(tr("limit out of range", "limit fora da faixa")))?;
    let mut rows = read_rows(
        db,
        "SELECT id, at_ms, hash, record FROM audit_log \
         WHERE (?1 IS NULL OR id < ?1) \
           AND (?3 IS NULL OR json_extract(record, '$.actor') = ?3) \
           AND (?4 IS NULL OR json_extract(record, '$.meta.op') = ?4) \
           AND (?5 IS NULL OR json_extract(record, '$.outcome') = ?5) \
         ORDER BY id DESC LIMIT ?2",
        params![
            before_id,
            fetch,
            filter.actor,
            filter.operation,
            filter.outcome
        ],
    )?;
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let next_before_id = if has_more {
        rows.last().map(|row| row.id)
    } else {
        None
    };
    let entries = rows
        .into_iter()
        .map(|row| {
            let record: AuditRecord = serde_json::from_str(&row.record)?;
            Ok(entry_view(row.id, row.at_ms, row.hash, &record))
        })
        .collect::<Result<Vec<_>, CoreError>>()?;
    Ok(AuditPage {
        entries,
        next_before_id,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BadReason {
    Tampered,
    BrokenLink,
    Unchained,
    Gap,
    Truncated,
}

impl BadReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Tampered => "tampered",
            Self::BrokenLink => "broken_link",
            Self::Unchained => "unchained",
            Self::Gap => "gap",
            Self::Truncated => "truncated",
        }
    }
}

type Bad = (i64, BadReason);

/// Verifies the whole chain in batches (bounded memory). `first_bad_id` is the id of the first
/// record with a problem; in `gap` and `truncated` it is the id that should exist and does not.
pub fn verify(db: &Db) -> Result<VerifyReport, CoreError> {
    let mut checked: u64 = 0;
    let mut last_id: i64 = 0;
    let mut carry: Option<AuditRecord> = None;
    loop {
        let rows = read_rows(
            db,
            "SELECT id, at_ms, hash, record FROM audit_log WHERE id > ?1 ORDER BY id LIMIT ?2",
            params![
                last_id,
                i64::try_from(VERIFY_BATCH).map_err(|_| CoreError::invalid("lote"))?
            ],
        )?;
        if rows.is_empty() {
            break;
        }
        let (records, structural) = parse_batch(&rows, last_id, carry.is_none());
        let chain = chain_problem(&rows, &records, carry.as_ref());
        let bad = [structural, chain]
            .into_iter()
            .flatten()
            .min_by_key(|(id, _)| *id);
        if let Some((id, reason)) = bad {
            return Ok(failed(checked, id, reason));
        }
        checked += rows.len() as u64;
        last_id = rows.last().map_or(last_id, |row| row.id);
        carry = records.into_iter().last();
    }
    let sequence = sequence_end(db)?;
    if last_id < sequence {
        return Ok(failed(checked, last_id + 1, BadReason::Truncated));
    }
    Ok(VerifyReport {
        ok: true,
        checked,
        first_bad_id: None,
        reason: None,
    })
}

fn failed(checked: u64, id: i64, reason: BadReason) -> VerifyReport {
    VerifyReport {
        ok: false,
        checked,
        first_bad_id: Some(id),
        reason: Some(reason.as_str().to_string()),
    }
}

fn sequence_end(db: &Db) -> Result<i64, CoreError> {
    db.with(|conn| {
        Ok(conn
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'audit_log'",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0))
    })
}

/// Contiguous ids, readable JSON, `hash` column equal to the record's hash and empty first
/// `prev_hash`.
fn parse_batch(rows: &[Row], after_id: i64, first_batch: bool) -> (Vec<AuditRecord>, Option<Bad>) {
    let mut records = Vec::with_capacity(rows.len());
    let mut expected = after_id + 1;
    let mut problem: Option<Bad> = None;
    for row in rows {
        if row.id != expected && problem.is_none() {
            problem = Some((expected, BadReason::Gap));
        }
        expected = row.id + 1;
        match serde_json::from_str::<AuditRecord>(&row.record) {
            Ok(record) => {
                if record.hash.as_deref() != Some(row.hash.as_str()) && problem.is_none() {
                    problem = Some((row.id, BadReason::Tampered));
                }
                records.push(record);
            }
            Err(_) => {
                if problem.is_none() {
                    problem = Some((row.id, BadReason::Tampered));
                }
                return (records, problem);
            }
        }
    }
    if first_batch
        && problem.is_none()
        && let (Some(first), Some(record)) = (rows.first(), records.first())
        && record.prev_hash.is_some()
    {
        problem = Some((first.id, BadReason::BrokenLink));
    }
    (records, problem)
}

/// Strig's `verify_chain_anchored` on a window that overlaps the last record of the previous batch.
fn chain_problem(
    rows: &[Row],
    records: &[AuditRecord],
    carry: Option<&AuditRecord>,
) -> Option<Bad> {
    if records.len() != rows.len() {
        return None;
    }
    let overlap = usize::from(carry.is_some());
    let window: Vec<AuditRecord> = carry
        .into_iter()
        .cloned()
        .chain(records.iter().cloned())
        .collect();
    // The window with overlap does not start at the opening of the chain: it starts from the link
    // that the repeated record itself declares, already verified in the previous batch. Without
    // overlap, it starts from the opening.
    let start = carry.and_then(|record| record.prev_hash.as_deref());
    let error = verify_chain_anchored(&window, start, None).err()?;
    let (index, reason) = match error {
        ChainError::Tampered { index } => (index, BadReason::Tampered),
        ChainError::Broken { index } => (index, BadReason::BrokenLink),
        ChainError::Unchained { index } => (index, BadReason::Unchained),
        ChainError::NonCanonical { index } => (index, BadReason::Tampered),
        // An anchor that does not match is a broken link at the start of the window; a future error
        // also fails.
        _ => (0, BadReason::BrokenLink),
    };
    let row = rows.get(index.saturating_sub(overlap)).or(rows.first())?;
    Some((row.id, reason))
}

/// Checks the declared hash against the recomputed one, for whoever reads a single record.
pub fn hash_matches(record: &AuditRecord) -> bool {
    record_hash(record).ok().as_deref() == record.hash.as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{fixed_clock, memory_db};
    use strig::Subject;

    fn emit(auditor: &Auditor, count: usize) {
        for n in 0..count {
            let change = unscoped_role(&format!("cli:u{n}"), "reader").unwrap();
            auditor
                .role_change(
                    &Subject::of_kind("system", "system"),
                    true,
                    &change,
                    AuditOutcome::Applied,
                    &Attributes::new(),
                )
                .unwrap();
        }
    }

    fn drop_triggers(db: &Db) {
        db.with(|conn| {
            conn.execute_batch(
                "DROP TRIGGER audit_log_no_update; DROP TRIGGER audit_log_no_delete;",
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn exec(db: &Db, sql: &str) {
        db.with(|conn| Ok(conn.execute(sql, [])?)).unwrap();
    }

    fn setup(count: usize) -> (Db, Auditor) {
        let db = memory_db();
        let auditor = new_auditor(&db, &fixed_clock()).unwrap();
        emit(&auditor, count);
        (db, auditor)
    }

    fn emit_with(auditor: &Auditor, outcome: AuditOutcome, op: &str) {
        let change = unscoped_role("cli:u", "reader").unwrap();
        let mut meta = Attributes::new();
        meta.insert(META_OPERATION.into(), op.into());
        auditor
            .role_change(
                &Subject::of_kind("system", "system"),
                true,
                &change,
                outcome,
                &meta,
            )
            .unwrap();
    }

    #[test]
    fn filtered_page_is_full_when_matches_are_sparse() {
        let db = memory_db();
        let auditor = new_auditor(&db, &fixed_clock()).unwrap();
        emit_with(&auditor, AuditOutcome::Applied, "app.stop");
        for _ in 0..5 {
            emit_with(&auditor, AuditOutcome::Applied, "app.start");
        }
        let filter = AuditFilter {
            operation: Some("app.stop".into()),
            ..AuditFilter::default()
        };
        let page = page_filtered(&db, None, 1, &filter).unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].operation.as_deref(), Some("app.stop"));
        assert_eq!(page.next_before_id, None);
    }

    #[test]
    fn filters_combine_and_an_empty_match_is_an_empty_page() {
        let db = memory_db();
        let auditor = new_auditor(&db, &fixed_clock()).unwrap();
        emit_with(&auditor, AuditOutcome::Denied, "app.stop");
        emit_with(&auditor, AuditOutcome::Applied, "app.stop");
        let denied_stop = AuditFilter {
            operation: Some("app.stop".into()),
            outcome: Some("denied".into()),
            ..AuditFilter::default()
        };
        let page = page_filtered(&db, None, 10, &denied_stop).unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].outcome, "denied");
        let nobody = AuditFilter {
            actor: Some("cli:ninguem".into()),
            ..AuditFilter::default()
        };
        assert!(
            page_filtered(&db, None, 10, &nobody)
                .unwrap()
                .entries
                .is_empty()
        );
    }

    #[test]
    fn filter_text_is_a_parameter_not_sql() {
        let (db, _) = setup(2);
        let hostile = AuditFilter {
            actor: Some("x' OR '1'='1".into()),
            ..AuditFilter::default()
        };
        assert!(
            page_filtered(&db, None, 10, &hostile)
                .unwrap()
                .entries
                .is_empty()
        );
    }

    #[test]
    fn empty_trail_verifies() {
        let report = verify(&memory_db()).unwrap();
        assert!(report.ok);
        assert_eq!(report.checked, 0);
    }

    #[test]
    fn intact_chain_verifies_across_batches() {
        let (db, _) = setup(VERIFY_BATCH + 3);
        let report = verify(&db).unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.checked, (VERIFY_BATCH + 3) as u64);
    }

    #[test]
    fn altered_row_is_detected() {
        let (db, _) = setup(3);
        drop_triggers(&db);
        exec(
            &db,
            "UPDATE audit_log SET record = replace(record, 'cli:u1', 'cli:zz') WHERE id = 2",
        );
        let report = verify(&db).unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(2));
        assert_eq!(report.reason.as_deref(), Some("tampered"));
    }

    #[test]
    fn removed_middle_row_is_detected_as_gap() {
        let (db, _) = setup(3);
        drop_triggers(&db);
        exec(&db, "DELETE FROM audit_log WHERE id = 2");
        let report = verify(&db).unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(2));
        assert_eq!(report.reason.as_deref(), Some("gap"));
    }

    #[test]
    fn removed_last_row_is_detected_as_truncated() {
        let (db, _) = setup(3);
        drop_triggers(&db);
        exec(&db, "DELETE FROM audit_log WHERE id = 3");
        let report = verify(&db).unwrap();
        assert!(!report.ok);
        assert_eq!(report.reason.as_deref(), Some("truncated"));
        assert_eq!(report.first_bad_id, Some(3));
    }

    #[test]
    fn removed_first_row_is_detected() {
        let (db, _) = setup(3);
        drop_triggers(&db);
        exec(&db, "DELETE FROM audit_log WHERE id = 1");
        let report = verify(&db).unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(1));
        assert_eq!(report.reason.as_deref(), Some("gap"));
    }

    #[test]
    fn restarted_auditor_continues_the_same_chain() {
        let (db, _) = setup(2);
        let resumed = new_auditor(&db, &fixed_clock()).unwrap();
        emit(&resumed, 2);
        let report = verify(&db).unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.checked, 4);
    }

    #[test]
    fn page_is_newest_first_with_cursor() {
        let (db, _) = setup(3);
        let first = page(&db, None, 2).unwrap();
        let ids: Vec<_> = first.entries.iter().map(|e| e.id).collect();
        assert_eq!(ids, [3, 2]);
        assert_eq!(first.next_before_id, Some(2));
        let second = page(&db, first.next_before_id, 2).unwrap();
        assert_eq!(second.entries.len(), 1);
        assert_eq!(second.next_before_id, None);
    }

    #[test]
    fn page_refuses_limit_above_the_cap_and_zero() {
        let db = memory_db();
        for limit in [0, MAX_PAGE + 1] {
            assert!(matches!(page(&db, None, limit), Err(CoreError::Invalid(_))));
        }
        assert!(page(&db, None, MAX_PAGE).is_ok());
    }

    #[test]
    fn operation_meta_surfaces_as_view_fields_with_secrets_redacted() {
        let db = memory_db();
        let auditor = new_auditor(&db, &fixed_clock()).unwrap();
        let meta = OperationReport {
            interface: Interface::Cli,
            operation: Operation::AppCreate,
            request_id: "req-1".into(),
            params: serde_json::json!({"name": "loja", "db_password": "hunter2"}),
            result: Err(ErrorCode::Conflict),
            duration_ms: 12,
        }
        .into_meta();
        let change = unscoped_role("cli:a", "admin").unwrap();
        auditor
            .role_change(
                &Subject::of_kind("system", "system"),
                true,
                &change,
                AuditOutcome::Applied,
                &meta,
            )
            .unwrap();
        let view = &page(&db, None, 10).unwrap().entries[0];
        assert_eq!(view.operation.as_deref(), Some("app.create"));
        assert_eq!(view.interface.as_deref(), Some("cli"));
        assert_eq!(view.result.as_deref(), Some("conflict"));
        assert_eq!(view.duration_ms, Some(12));
        assert_eq!(view.request_id.as_deref(), Some("req-1"));
        let params = view.params.as_ref().unwrap();
        assert_eq!(params["name"], "loja");
        assert_eq!(params["db_password"], "***");
    }

    #[test]
    fn redact_hides_nested_secret_fields_and_caps_depth() {
        let value =
            serde_json::json!({"a": {"API_TOKEN": "x", "ok": 1}, "list": [{"Secret": "y"}]});
        let out = redact(&value);
        assert_eq!(out["a"]["API_TOKEN"], "***");
        assert_eq!(out["a"]["ok"], 1);
        assert_eq!(out["list"][0]["Secret"], "***");
        let mut deep = serde_json::json!("fundo");
        for _ in 0..(MAX_REDACT_DEPTH + 2) {
            deep = serde_json::json!({ "n": deep });
        }
        assert!(redact(&deep).to_string().contains("***"));
    }

    #[test]
    fn sink_refuses_a_record_without_hash() {
        let db = memory_db();
        let sink = SqliteAuditSink::new(db);
        let plain = Auditor::new(AuditLevel::Minimal, Arc::new(sink));
        let change = unscoped_role("cli:a", "admin").unwrap();
        let result = plain.role_change(
            &Subject::anonymous(),
            true,
            &change,
            AuditOutcome::Applied,
            &Attributes::new(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn declared_hash_matches_recomputed_for_stored_records() {
        let (db, _) = setup(1);
        let rows = read_rows(&db, "SELECT id, at_ms, hash, record FROM audit_log", []).unwrap();
        let record: AuditRecord = serde_json::from_str(&rows[0].record).unwrap();
        assert!(hash_matches(&record));
    }
}
