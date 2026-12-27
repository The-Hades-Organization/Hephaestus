//! Writes a key to the app's `env` file without erasing the others: reads, replaces only the key's
//! line and swaps the file by renaming. The result is always 0600.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::error::CoreError;
use crate::layout::ENV_FILE_MODE;
use hephaestus_api::tr;

const ENV_READ_CAP: u64 = 1024 * 1024;
const TEMP_SUFFIX: &str = ".hephaestus-tmp";

fn read_capped(path: &Path) -> Result<String, CoreError> {
    use std::io::Read;
    let mut text = String::new();
    match fs::File::open(path) {
        Ok(file) => {
            file.take(ENV_READ_CAP + 1).read_to_string(&mut text)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(text),
        Err(error) => return Err(error.into()),
    }
    if u64::try_from(text.len()).unwrap_or(u64::MAX) > ENV_READ_CAP {
        return Err(CoreError::Internal(
            tr("env file too large", "arquivo env grande demais").to_string(),
        ));
    }
    Ok(text)
}

fn is_assignment_of(line: &str, key: &str) -> bool {
    line.strip_prefix(key)
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

/// Current value of the key, if any. The last line wins, as in systemd's `EnvironmentFile`.
pub fn read_key(path: &Path, key: &str) -> Result<Option<String>, CoreError> {
    let content = read_capped(path)?;
    Ok(content
        .lines()
        .rfind(|line| is_assignment_of(line, key))
        .and_then(|line| line.split_once('='))
        .map(|(_, value)| value.trim().to_string()))
}

/// New text of the file: the key's first line becomes `key=value`, the repeated ones go away and
/// everything else stays as it is.
pub fn merge_key(content: &str, key: &str, value: &str) -> String {
    let mut out = String::with_capacity(content.len() + key.len() + value.len() + 2);
    let mut written = false;
    for line in content.lines() {
        if is_assignment_of(line, key) {
            if !written {
                out.push_str(&format!("{key}={value}\n"));
                written = true;
            }
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !written {
        out.push_str(&format!("{key}={value}\n"));
    }
    out
}

/// Writes `key=value` to the file, preserving the other keys.
pub fn upsert_key(path: &Path, key: &str, value: &str) -> Result<(), CoreError> {
    let merged = merge_key(&read_capped(path)?, key, value);
    let mut temp = path.as_os_str().to_owned();
    temp.push(TEMP_SUFFIX);
    let temp = std::path::PathBuf::from(temp);
    match fs::remove_file(&temp) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let written = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(ENV_FILE_MODE)
            .open(&temp)?;
        file.write_all(merged.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if let Err(error) = written {
        if let Err(cleanup) = fs::remove_file(&temp) {
            tracing::debug!(error = %cleanup, "temporary env file already removed");
        }
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    fn temp_file(content: Option<&str>) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "hph-env-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("env");
        if let Some(content) = content {
            fs::write(&path, content).unwrap();
        }
        path
    }

    #[test]
    fn other_keys_comments_and_order_are_preserved() {
        let path = temp_file(Some("# produção\nPORT=8080\nSECRET=abc\n"));
        upsert_key(&path, "DATABASE_URL", "postgresql://x").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# produção\nPORT=8080\nSECRET=abc\nDATABASE_URL=postgresql://x\n"
        );
    }

    #[test]
    fn existing_key_is_replaced_in_place_and_duplicates_collapse() {
        let path = temp_file(Some("A=1\nDATABASE_URL=velho\nB=2\nDATABASE_URL=outro\n"));
        upsert_key(&path, "DATABASE_URL", "novo").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "A=1\nDATABASE_URL=novo\nB=2\n"
        );
    }

    #[test]
    fn key_that_only_shares_a_prefix_is_not_touched() {
        let path = temp_file(Some("DATABASE_URL_RO=ro\n"));
        upsert_key(&path, "DATABASE_URL", "rw").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "DATABASE_URL_RO=ro\nDATABASE_URL=rw\n"
        );
    }

    #[test]
    fn result_is_0600_even_if_the_old_file_was_open_and_no_temp_file_stays() {
        let path = temp_file(Some("A=1\n"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        upsert_key(&path, "K", "v").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let leftovers = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1);
    }

    #[test]
    fn missing_file_is_created() {
        let path = temp_file(None);
        upsert_key(&path, "K", "v").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "K=v\n");
    }

    #[test]
    fn read_key_returns_the_last_assignment_or_none() {
        let path = temp_file(Some("K=1\nOUTRA=x\nK=2\n"));
        assert_eq!(read_key(&path, "K").unwrap().as_deref(), Some("2"));
        assert_eq!(read_key(&path, "Z").unwrap(), None);
    }
}
