//! Environment variables of an app: the `env` file (systemd's `EnvironmentFile` format, 0600).
//!
//! The API never returns values. The write is atomic (temporary file in the same directory, `fsync`
//! and `rename`) and keeps byte for byte the lines that did not change, including those written by
//! another module (`DATABASE_URL`, from `postgres`).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hephaestus_api::tr;
use hephaestus_api::{
    ControlAction, ENV_REDACTED, EnvChange, EnvDiffView, EnvHistoryView, EnvOrigin,
    EnvRollbackRequest, EnvRollbackView, EnvVarView, EnvView,
};

use crate::actor::Caller;
use crate::app::AppName;
use crate::audit::Operation;
use crate::authz::PERM_APP_ENV;
use crate::env_history::{EnvHistory, EnvSnapshot, VersionMeta};
use crate::error::CoreError;
use crate::layout::ENV_FILE_MODE;
use crate::manager::{Manager, now_ms};

pub const MAX_KEY_LEN: usize = 128;
pub const MAX_VALUE_LEN: usize = 4096;
pub const MAX_CHANGES: usize = 128;
pub const MAX_FILE_BYTES: u64 = 64 * 1024;

/// Serializes read-change-write: two simultaneous changes do not lose each other.
static WRITE_LOCK: Mutex<()> = Mutex::new(());
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Entry {
        key: String,
        raw: String,
    },
    /// Comment, empty line or anything that is not `KEY=value`: never touched.
    Other(String),
}

impl Line {
    fn parse(text: &str) -> Self {
        let trimmed = text.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            return Self::Other(text.to_string());
        }
        match trimmed.split_once('=') {
            Some((key, _)) if valid_key(key.trim_end()) => Self::Entry {
                key: key.trim_end().to_string(),
                raw: text.to_string(),
            },
            _ => Self::Other(text.to_string()),
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Entry { raw, .. } | Self::Other(raw) => raw,
        }
    }
}

pub fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    first_ok && key.len() <= MAX_KEY_LEN && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse(text: &str) -> Vec<Line> {
    text.lines().map(Line::parse).collect()
}

fn render(lines: &[Line]) -> String {
    let mut out = String::new();
    for line in lines {
        out.push_str(line.text());
        out.push('\n');
    }
    out
}

/// Writes the value the way `EnvironmentFile` reads it back: unquoted when it only has safe
/// characters, in double quotes (with `\` and `"` escaped) otherwise.
fn encode_value(value: &str) -> Result<String, CoreError> {
    if value.len() > MAX_VALUE_LEN {
        return Err(CoreError::invalid(tr!(
            "value over {MAX_VALUE_LEN} bytes",
            "valor acima de {MAX_VALUE_LEN} bytes"
        )));
    }
    if value.chars().any(|c| matches!(c, '\n' | '\r' | '\0')) {
        return Err(CoreError::invalid(tr(
            "a value cannot have a line break or a null byte",
            "valor não pode ter quebra de linha nem byte nulo",
        )));
    }
    let safe = !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '/' | ':' | '@' | ',' | '+' | '=' | '%')
        });
    if safe {
        return Ok(value.to_string());
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{escaped}\""))
}

fn validate(change: &EnvChange) -> Result<(), CoreError> {
    if change.set.len() + change.unset.len() > MAX_CHANGES {
        return Err(CoreError::invalid(tr!(
            "at most {MAX_CHANGES} changes per request",
            "no máximo {MAX_CHANGES} alterações por pedido"
        )));
    }
    if change.set.is_empty() && change.unset.is_empty() {
        return Err(CoreError::invalid(tr(
            "nothing to change: pass set or unset",
            "nada para alterar: informe set ou unset",
        )));
    }
    for key in change.set.keys().chain(change.unset.iter()) {
        if !valid_key(key) {
            return Err(CoreError::invalid(tr!(
                "invalid variable name: use letters, digits and _, not starting with a digit, up \
                 to {MAX_KEY_LEN} characters",
                "nome de variável inválido: use letras, dígitos e _, sem começar por dígito, até \
                 {MAX_KEY_LEN} caracteres"
            )));
        }
    }
    if let Some(key) = change
        .unset
        .iter()
        .find(|key| change.set.contains_key(*key))
    {
        return Err(CoreError::invalid(tr!(
            "{key} appears in both set and unset",
            "{key} aparece em set e em unset"
        )));
    }
    Ok(())
}

/// Applies the change to the current lines. Pure: the disk stays at the edge.
fn apply(lines: Vec<Line>, change: &EnvChange) -> Result<Vec<Line>, CoreError> {
    validate(change)?;
    let mut pending: BTreeMap<&str, String> = BTreeMap::new();
    for (key, value) in &change.set {
        pending.insert(key, encode_value(value)?);
    }
    let mut written: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(lines.len() + pending.len());
    for line in lines {
        match &line {
            Line::Entry { key, .. } if change.unset.contains(key) => {}
            Line::Entry { key, .. } if pending.contains_key(key.as_str()) => {
                if let Some(encoded) = pending.remove(key.as_str()) {
                    out.push(Line::Entry {
                        key: key.clone(),
                        raw: format!("{key}={encoded}"),
                    });
                    written.insert(key.clone());
                }
            }
            // Duplicate of a key already rewritten: systemd takes the last one, so this one goes away.
            Line::Entry { key, .. } if written.contains(key) => {}
            _ => out.push(line),
        }
    }
    for (key, encoded) in pending {
        out.push(Line::Entry {
            key: key.to_string(),
            raw: format!("{key}={encoded}"),
        });
    }
    Ok(out)
}

fn view_of(lines: &[Line]) -> EnvView {
    let names: std::collections::BTreeSet<&str> = lines
        .iter()
        .filter_map(|line| match line {
            Line::Entry { key, .. } => Some(key.as_str()),
            Line::Other(_) => None,
        })
        .collect();
    EnvView {
        vars: names
            .into_iter()
            .map(|name| EnvVarView {
                name: name.to_string(),
                value: ENV_REDACTED.to_string(),
            })
            .collect(),
    }
}

/// Value of each name as systemd reads it: inside double quotes it decodes `\\` and `\"`, without
/// quotes the raw text counts; for a repeated name the last line wins.
pub(crate) fn entry_values(text: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for line in parse(text) {
        let Line::Entry { key, raw } = line else {
            continue;
        };
        let value = raw.split_once('=').map_or("", |(_, value)| value.trim());
        values.insert(key, decode_value(value));
    }
    values
}

fn decode_value(raw: &str) -> String {
    let Some(inner) = raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return raw.to_string();
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match (c, chars.clone().next()) {
            ('\\', Some(next @ ('\\' | '"'))) => {
                out.push(next);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

fn read_lines(path: &Path) -> Result<Vec<Line>, CoreError> {
    Ok(parse(&read_text(path)?))
}

/// The whole file; without a file, empty text.
pub(crate) fn read_text(path: &Path) -> Result<String, CoreError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error.into()),
    };
    if !meta.file_type().is_file() {
        return Err(CoreError::Internal(tr!(
            "{} is not a regular file",
            "{} não é um arquivo comum",
            path.display()
        )));
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(CoreError::Internal(tr!(
            "{} over {MAX_FILE_BYTES} bytes",
            "{} acima de {MAX_FILE_BYTES} bytes",
            path.display()
        )));
    }
    Ok(text)
}

/// Writes to a temporary 0600 file next to the target and swaps with `rename`: a reader sees the
/// whole old file or the whole new one, never a piece.
fn write_atomic(path: &Path, contents: &str) -> Result<(), CoreError> {
    if contents.len() as u64 > MAX_FILE_BYTES {
        return Err(CoreError::invalid(tr!(
            "the variables file would go over {MAX_FILE_BYTES} bytes",
            "o arquivo de variáveis passaria de {MAX_FILE_BYTES} bytes"
        )));
    }
    let dir = path.parent().ok_or_else(|| {
        CoreError::Internal(
            tr("env without a parent directory", "env sem diretório pai").to_string(),
        )
    })?;
    let temp = dir.join(format!(
        ".env.tmp-{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(ENV_FILE_MODE)
            .open(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        fs::File::open(dir)?.sync_all()
    })();
    if let Err(error) = written {
        if let Err(cleanup) = fs::remove_file(&temp)
            && cleanup.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %cleanup, "could not delete the temporary env file");
        }
        return Err(error.into());
    }
    Ok(())
}

impl Manager {
    /// Only the names of the app's variables, for the declarative config. Checking `app.env` is up
    /// to the caller.
    pub(crate) fn env_names(
        &self,
        name: &AppName,
    ) -> Result<std::collections::BTreeSet<String>, CoreError> {
        let layout = self.apps_root.layout(name)?;
        Ok(view_of(&read_lines(&layout.env_file)?)
            .vars
            .into_iter()
            .map(|var| var.name)
            .collect())
    }

    /// Names of the app's variables, with redacted values. Requires `app.env`.
    pub fn get_env(&self, caller: &Caller, name: &str) -> Result<EnvView, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_ENV)?;
        self.load_app(&name)?;
        let layout = self.apps_root.layout(&name)?;
        Ok(view_of(&read_lines(&layout.env_file)?))
    }

    /// Changes the variables. The audit carries only the key names, never the values.
    pub fn change_env(
        &self,
        caller: &Caller,
        name: &str,
        change: &EnvChange,
    ) -> Result<EnvView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_ENV)?;
        self.load_app(&name)?;
        let params = serde_json::json!({
            "app": name.as_str(),
            "set": change.set.keys().collect::<Vec<_>>(),
            "unset": change.unset,
            "restart": change.restart,
        });
        let layout = self.apps_root.layout(&name)?;
        self.run_mutation_staged(
            caller,
            &allowed.explanation,
            Operation::AppEnvSet,
            params,
            |stages| {
                // Before the file: a busy app refuses the whole change instead of leaving it half done.
                let lock = change.restart.then(|| self.lock_app(&name)).transpose()?;
                let view = {
                    let _guard = lock_writes()?;
                    let before = read_text(&layout.env_file)?;
                    let lines = apply(parse(&before), change)?;
                    let after = render(&lines);
                    self.write_with_history(
                        caller,
                        &name,
                        &layout.env_file,
                        &Versioning::new(change_origin(change), None),
                        &before,
                        &after,
                    )?;
                    view_of(&lines)
                };
                if let Some(lock) = &lock {
                    let app = self.load_app(&name)?;
                    self.apply_to_instances_staged(
                        caller,
                        lock,
                        &app,
                        ControlAction::Restart,
                        stages,
                    )?;
                }
                Ok(view)
            },
        )
    }

    /// Writes the file after recording the version; if the write fails, the version goes away.
    /// Without a configured history, or without a change in the text, it only writes.
    fn write_with_history(
        &self,
        caller: &Caller,
        name: &AppName,
        path: &Path,
        versioning: &Versioning,
        before: &str,
        after: &str,
    ) -> Result<(), CoreError> {
        let recorded = if before == after {
            None
        } else {
            self.record_env_version(caller, name, versioning, before, after)?
        };
        if let Err(error) = write_atomic(path, after) {
            if let (Some(history), Some(version)) = (&self.env_history, recorded)
                && let Err(cleanup) = history.discard(&self.db, name.as_str(), version)
            {
                tracing::warn!(error = %cleanup, "could not undo the env version");
            }
            return Err(error);
        }
        Ok(())
    }

    fn record_env_version(
        &self,
        caller: &Caller,
        name: &AppName,
        versioning: &Versioning,
        before: &str,
        after: &str,
    ) -> Result<Option<u32>, CoreError> {
        let Some(history) = &self.env_history else {
            return Ok(None);
        };
        let meta = VersionMeta {
            at_ms: now_ms(&self.clock)?,
            actor: caller.actor.to_string(),
            interface: caller.actor.interface().as_str().to_string(),
            origin: versioning.origin,
            restored_from: versioning.restored_from,
        };
        history
            .record(
                &self.db,
                name.as_str(),
                &meta,
                &EnvSnapshot::parse(before.to_string()),
                &EnvSnapshot::parse(after.to_string()),
            )
            .map(Some)
    }

    /// Runs `change` (which touches `env` from outside, like the database provisioning) and records
    /// a version if the file changed. The version comes after the fact; if recording fails, the
    /// warning goes to the log and the next record shows the difference, because it compares with
    /// the last stored version.
    pub(crate) fn track_env_change<T>(
        &self,
        caller: &Caller,
        name: &AppName,
        origin: EnvOrigin,
        change: impl FnOnce() -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let env_file = self.apps_root.layout(name)?.env_file;
        let _guard = lock_writes()?;
        let before = read_text(&env_file)?;
        let out = change()?;
        let after = read_text(&env_file)?;
        if before != after
            && let Err(error) = self.record_env_version(
                caller,
                name,
                &Versioning::new(origin, None),
                &before,
                &after,
            )
        {
            tracing::warn!(app = name.as_str(), %error, "could not record the env version");
        }
        Ok(out)
    }

    fn history(&self) -> Result<&Arc<EnvHistory>, CoreError> {
        self.env_history.as_ref().ok_or_else(|| {
            CoreError::Conflict(
                tr(
                    "the env history is not configured on this daemon",
                    "o histórico de env não está configurado neste daemon",
                )
                .to_string(),
            )
        })
    }

    /// Versions of the app's env, newest first. Names only.
    pub fn env_history(&self, caller: &Caller, name: &str) -> Result<EnvHistoryView, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_ENV)?;
        self.load_app(&name)?;
        let history = self.history()?;
        Ok(EnvHistoryView {
            versions: history.list(&self.db, name.as_str())?,
            retention: history.retention(),
        })
    }

    /// Names that changed between two versions; `to` omitted means the last one.
    pub fn env_diff(
        &self,
        caller: &Caller,
        name: &str,
        from: u32,
        to: Option<u32>,
    ) -> Result<EnvDiffView, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_ENV)?;
        self.load_app(&name)?;
        let history = self.history()?;
        let to = match to {
            Some(version) => version,
            None => history
                .latest_version(&self.db, name.as_str())?
                .ok_or(CoreError::NotFound)?,
        };
        history.diff(&self.db, name.as_str(), from, to)
    }

    /// Takes the env back to the requested version by writing a new version (the history is not
    /// rewritten). It replaces all the variables at once, so it requires the app's name in `confirm`.
    pub fn env_rollback(
        &self,
        caller: &Caller,
        name: &str,
        request: &EnvRollbackRequest,
    ) -> Result<EnvRollbackView, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_ENV)?;
        self.load_app(&name)?;
        let history = self.history()?;
        let current = history
            .latest_version(&self.db, name.as_str())?
            .ok_or(CoreError::NotFound)?;
        let plan = history.diff(&self.db, name.as_str(), current, request.version)?;
        let params = serde_json::json!({
            "app": name.as_str(),
            "to_version": request.version,
            "set": plan.added.iter().chain(&plan.changed).collect::<Vec<_>>(),
            "unset": plan.removed,
            "restart": request.restart,
        });
        let layout = self.apps_root.layout(&name)?;
        self.run_mutation_staged(
            caller,
            &allowed.explanation,
            Operation::AppEnvRollback,
            params,
            |stages| {
                if request.confirm != name.as_str() {
                    return Err(CoreError::invalid(tr(
                        "the confirmation does not match: pass the app name",
                        "confirmação não confere: informe o nome do app",
                    )));
                }
                let lock = request.restart.then(|| self.lock_app(&name)).transpose()?;
                let restored = history.open_text(&self.db, name.as_str(), request.version)?;
                let (before_version, version) = {
                    let _guard = lock_writes()?;
                    // The "before" version is read under the lock: a concurrent write does not
                    // shift the diff.
                    let before_version = history.latest_version(&self.db, name.as_str())?;
                    let before = read_text(&layout.env_file)?;
                    self.write_with_history(
                        caller,
                        &name,
                        &layout.env_file,
                        &Versioning::new(EnvOrigin::Rollback, Some(request.version)),
                        &before,
                        &restored,
                    )?;
                    (
                        before_version,
                        history.latest_version(&self.db, name.as_str())?,
                    )
                };
                if let Some(lock) = &lock {
                    let app = self.load_app(&name)?;
                    self.apply_to_instances_staged(
                        caller,
                        lock,
                        &app,
                        ControlAction::Restart,
                        stages,
                    )?;
                }
                // No version is created without a change in the text: the env already was that version's.
                let before_version = before_version.unwrap_or(current);
                let version = version.unwrap_or(before_version);
                let diff = history.diff(&self.db, name.as_str(), before_version, version)?;
                Ok(EnvRollbackView {
                    restored_from: request.version,
                    version,
                    added: diff.added,
                    removed: diff.removed,
                    changed: diff.changed,
                })
            },
        )
    }

    /// At startup: each app without history gets a baseline version with the current `env`.
    /// Repeating does not duplicate. Returns how many apps got the baseline.
    pub fn seed_env_history(&self) -> Result<usize, CoreError> {
        let Some(history) = &self.env_history else {
            return Ok(0);
        };
        let at_ms = now_ms(&self.clock)?;
        let mut seeded = 0;
        for app in self.db.list_apps()? {
            let layout = self.apps_root.layout(&app.name)?;
            let _guard = lock_writes()?;
            // An unreadable env (symbolic link, too large) must not take down the startup of the whole fleet.
            let text = match read_text(&layout.env_file) {
                Ok(text) => text,
                Err(error) => {
                    tracing::warn!(app = %app.name, error = %error, "env history: skipped the app");
                    continue;
                }
            };
            let current = EnvSnapshot::parse(text);
            if history.seed(&self.db, app.name.as_str(), at_ms, &current)? {
                seeded += 1;
            }
        }
        Ok(seeded)
    }
}

fn lock_writes() -> Result<std::sync::MutexGuard<'static, ()>, CoreError> {
    WRITE_LOCK.lock().map_err(|_| {
        CoreError::Internal(tr("poisoned env lock", "trava do env envenenada").to_string())
    })
}

fn change_origin(change: &EnvChange) -> EnvOrigin {
    if change.import {
        EnvOrigin::Import
    } else if change.set.is_empty() {
        EnvOrigin::Unset
    } else {
        EnvOrigin::Set
    }
}

/// Origin of a version and, on a rollback, the restored version.
struct Versioning {
    origin: EnvOrigin,
    restored_from: Option<u32>,
}

impl Versioning {
    const fn new(origin: EnvOrigin, restored_from: Option<u32>) -> Self {
        Self {
            origin,
            restored_from,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn change(set: &[(&str, &str)], unset: &[&str]) -> EnvChange {
        EnvChange {
            set: set
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            unset: unset.iter().map(|k| (*k).to_string()).collect(),
            restart: false,
            import: false,
        }
    }

    fn names(view: &EnvView) -> Vec<&str> {
        view.vars.iter().map(|v| v.name.as_str()).collect()
    }

    #[test]
    fn set_replaces_every_duplicate_of_the_key() {
        let lines = vec![
            Line::Entry {
                key: "FOO".into(),
                raw: "FOO=old".into(),
            },
            Line::Entry {
                key: "BAR".into(),
                raw: "BAR=1".into(),
            },
            Line::Entry {
                key: "FOO".into(),
                raw: "FOO=older".into(),
            },
        ];
        let out = apply(lines, &change(&[("FOO", "new")], &[])).unwrap();
        let raws: Vec<&str> = out
            .iter()
            .filter_map(|l| match l {
                Line::Entry { raw, .. } => Some(raw.as_str()),
                Line::Other(_) => None,
            })
            .collect();
        assert_eq!(raws, ["FOO=new", "BAR=1"]);
    }

    #[test]
    fn keys_follow_the_shell_identifier_shape() {
        for ok in ["A", "_x", "DATABASE_URL", "a1"] {
            assert!(valid_key(ok), "{ok}");
        }
        for bad in [
            "",
            "1A",
            "A-B",
            "A B",
            "A=B",
            "á",
            &"A".repeat(MAX_KEY_LEN + 1),
        ] {
            assert!(!valid_key(bad), "{bad}");
        }
        assert!(valid_key(&"A".repeat(MAX_KEY_LEN)));
    }

    #[test]
    fn view_lists_names_only_and_redacts_values() {
        let lines = parse("# nota\nB=segredo\nA=\"x y\"\n\nlixo sem igual\n");
        let view = view_of(&lines);
        assert_eq!(names(&view), ["A", "B"]);
        assert!(view.vars.iter().all(|v| v.value == ENV_REDACTED));
    }

    #[test]
    fn apply_keeps_untouched_lines_byte_for_byte() {
        let original =
            "# gerado pela unidade postgres\nDATABASE_URL=postgres://u:p@h/db?x=1\nPORT=8080\n";
        let lines = apply(parse(original), &change(&[("PORT", "9090")], &[])).unwrap();
        assert_eq!(
            render(&lines),
            "# gerado pela unidade postgres\nDATABASE_URL=postgres://u:p@h/db?x=1\nPORT=9090\n"
        );
    }

    #[test]
    fn apply_appends_new_keys_and_unsets_old_ones() {
        let lines = apply(parse("A=1\nB=2\n"), &change(&[("C", "3")], &["A"])).unwrap();
        assert_eq!(render(&lines), "B=2\nC=3\n");
    }

    #[test]
    fn unsetting_a_missing_key_is_a_noop() {
        let lines = apply(parse("A=1\n"), &change(&[], &["Z"])).unwrap();
        assert_eq!(render(&lines), "A=1\n");
    }

    #[test]
    fn invalid_names_and_conflicting_changes_are_refused() {
        for bad in [
            change(&[("1A", "x")], &[]),
            change(&[], &["A B"]),
            change(&[("A", "x")], &["A"]),
            change(&[], &[]),
        ] {
            assert!(matches!(
                apply(Vec::new(), &bad),
                Err(CoreError::Invalid(_))
            ));
        }
    }

    #[test]
    fn values_with_newlines_or_nul_or_too_long_are_refused() {
        for bad in ["a\nb", "a\rb", "a\0b", &"x".repeat(MAX_VALUE_LEN + 1)] {
            assert!(matches!(
                apply(Vec::new(), &change(&[("A", bad)], &[])),
                Err(CoreError::Invalid(_))
            ));
        }
    }

    #[test]
    fn values_that_need_quotes_are_quoted_and_escaped() {
        assert_eq!(encode_value("abc").unwrap(), "abc");
        assert_eq!(encode_value("").unwrap(), "\"\"");
        assert_eq!(encode_value("a b").unwrap(), "\"a b\"");
        assert_eq!(encode_value("a\"b\\c").unwrap(), "\"a\\\"b\\\\c\"");
        assert_eq!(encode_value("a#b$c").unwrap(), "\"a#b$c\"");
    }

    #[test]
    fn too_many_changes_are_refused() {
        let set: Vec<(String, String)> = (0..=MAX_CHANGES)
            .map(|i| (format!("K{i}"), "v".to_string()))
            .collect();
        let refs: Vec<(&str, &str)> = set.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert!(apply(Vec::new(), &change(&refs, &[])).is_err());
    }

    #[test]
    fn atomic_write_makes_a_0600_file_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("hph-env-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("env");
        fs::write(&path, "OLD=1\n").unwrap();
        write_atomic(&path, "NEW=2\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "NEW=2\n");
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, ENV_FILE_MODE);
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name() != "env")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn failed_write_keeps_the_old_file() {
        let dir = std::env::temp_dir().join(format!("hph-env-fail-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("env");
        fs::write(&path, "OLD=1\n").unwrap();
        let too_big = "A=1\n".repeat(MAX_FILE_BYTES as usize);
        assert!(write_atomic(&path, &too_big).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "OLD=1\n");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reading_a_missing_or_symlinked_env() {
        let dir = std::env::temp_dir().join(format!("hph-env-link-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert!(read_lines(&dir.join("env")).unwrap().is_empty());
        let target = dir.join("alvo");
        fs::write(&target, "A=1\n").unwrap();
        std::os::unix::fs::symlink(&target, dir.join("env")).unwrap();
        assert!(read_lines(&dir.join("env")).is_err());
        fs::remove_dir_all(&dir).ok();
    }
}
