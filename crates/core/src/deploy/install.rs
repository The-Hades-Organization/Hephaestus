//! Installation of a release on disk and atomic switch of the `current` and `previous` links. Everything that
//! touches the disk is here; `ops` decides when to switch and go back.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use crate::app::{AppName, Version};
use crate::error::CoreError;
use crate::layout::AppLayout;
use crate::store::Db;
use hephaestus_api::tr;

/// Link to the release that was live before the current one; it is the target of a rollback without a
/// version.
pub const PREVIOUS_LINK: &str = "previous";
/// Where the upload body is written before it becomes a release.
pub const INCOMING_DIR: &str = ".incoming";
/// Release data that the table does not keep.
pub const RELEASE_META_FILE: &str = "release.json";
const DIR_MODE: u32 = 0o755;
const BINARY_MODE: u32 = 0o755;
const INCOMING_MODE: u32 = 0o700;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseMeta {
    pub size_bytes: u64,
    pub published_by: Option<String>,
}

impl ReleaseMeta {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "size_bytes": self.size_bytes, "published_by": self.published_by })
    }

    fn from_json(value: &serde_json::Value) -> Option<Self> {
        Some(Self {
            size_bytes: value.get("size_bytes")?.as_u64()?,
            published_by: value
                .get("published_by")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
        })
    }
}

/// State of the links before the switch, to undo it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchUndo {
    pub old_current: Option<Version>,
    pub old_previous: Option<Version>,
}

pub fn previous_link(layout: &AppLayout) -> PathBuf {
    layout.app_dir.join(PREVIOUS_LINK)
}

/// Directory of uploads in progress, created with 0700.
pub fn ensure_incoming_dir(layout: &AppLayout) -> Result<PathBuf, CoreError> {
    let dir = layout.app_dir.join(INCOMING_DIR);
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(INCOMING_MODE))?;
    Ok(dir)
}

/// Moves the received binary to `releases/<version>/<app>` (0755) and writes `release.json`. The directory
/// never exists half done: if something fails, it is removed.
pub fn install_release(
    layout: &AppLayout,
    app: &AppName,
    version: &Version,
    received: &Path,
    meta: &ReleaseMeta,
) -> Result<PathBuf, CoreError> {
    let dir = layout.release_dir(version)?;
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(CoreError::Conflict(
                tr("version already published", "versão já publicada").to_string(),
            ));
        }
        Err(error) => return Err(error.into()),
    }
    let populate = || -> Result<(), CoreError> {
        let binary = dir.join(app.as_str());
        fs::rename(received, &binary)?;
        fs::set_permissions(&binary, fs::Permissions::from_mode(BINARY_MODE))?;
        fs::write(dir.join(RELEASE_META_FILE), meta.to_json().to_string())?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(DIR_MODE))?;
        Ok(())
    };
    if let Err(error) = populate() {
        if let Err(cleanup) = fs::remove_dir_all(&dir) {
            tracing::warn!(error = %cleanup, "could not clean up the incomplete release");
        }
        return Err(error);
    }
    Ok(dir)
}

/// Metadata written at installation; releases without the file show the size of the binary.
pub fn read_meta(layout: &AppLayout, app: &AppName, version: &Version) -> ReleaseMeta {
    let fallback = || ReleaseMeta {
        size_bytes: layout
            .release_dir(version)
            .ok()
            .and_then(|dir| fs::metadata(dir.join(app.as_str())).ok())
            .map_or(0, |m| m.len()),
        published_by: None,
    };
    let Ok(dir) = layout.release_dir(version) else {
        return fallback();
    };
    fs::read_to_string(dir.join(RELEASE_META_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| ReleaseMeta::from_json(&value))
        .unwrap_or_else(fallback)
}

/// Points `link` to `target` atomically: creates a temporary link and renames it over the old one.
pub fn swap_link(link: &Path, target: &Path) -> Result<(), CoreError> {
    let parent = link.parent().ok_or_else(|| {
        CoreError::Internal(
            tr("link without a parent directory", "link sem diretório pai").to_string(),
        )
    })?;
    let name = link.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        CoreError::Internal(tr("link without a name", "link sem nome").to_string())
    })?;
    let temp = parent.join(format!(".{name}.tmp"));
    match fs::remove_file(&temp) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    symlink(target, &temp)?;
    if let Err(error) = fs::rename(&temp, link) {
        if let Err(cleanup) = fs::remove_file(&temp) {
            tracing::warn!(error = %cleanup, "could not delete the temporary link");
        }
        return Err(error.into());
    }
    Ok(())
}

/// Version that `link` points to, if it is a release of this app.
pub fn read_release_link(layout: &AppLayout, link: &Path) -> Option<Version> {
    let target = fs::read_link(link).ok()?;
    let resolved = if target.is_absolute() {
        target
    } else {
        layout.app_dir.join(target)
    };
    if resolved.parent()? != layout.releases_dir {
        return None;
    }
    Version::parse(resolved.file_name()?.to_str()?).ok()
}

pub fn read_undo(layout: &AppLayout) -> SwitchUndo {
    SwitchUndo {
        old_current: read_release_link(layout, &layout.current),
        old_previous: read_release_link(layout, &previous_link(layout)),
    }
}

/// Points `current` (and `previous`, when there is one) to the given releases.
pub fn point_links(
    layout: &AppLayout,
    current: &Version,
    previous: Option<&Version>,
) -> Result<(), CoreError> {
    if let Some(previous) = previous {
        swap_link(&previous_link(layout), &layout.release_dir(previous)?)?;
    }
    swap_link(&layout.current, &layout.release_dir(current)?)
}

/// Returns the links to the state in `undo`. Without `old_current`, `current` is removed.
pub fn restore_links(layout: &AppLayout, undo: &SwitchUndo) -> Result<(), CoreError> {
    restore_one(layout, &previous_link(layout), undo.old_previous.as_ref())?;
    restore_one(layout, &layout.current, undo.old_current.as_ref())
}

fn restore_one(
    layout: &AppLayout,
    link: &Path,
    version: Option<&Version>,
) -> Result<(), CoreError> {
    match version {
        Some(version) => swap_link(link, &layout.release_dir(version)?),
        None => match fs::remove_file(link) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        },
    }
}

/// Releases to delete: everything beyond the `keep` newest, except the protected ones. `newest_first` is
/// sorted from newest to oldest.
pub fn retention_victims(
    newest_first: &[Version],
    keep: usize,
    protected: &[&Version],
) -> Vec<Version> {
    newest_first
        .iter()
        .skip(keep)
        .filter(|version| !protected.contains(version))
        .cloned()
        .collect()
}

/// Deletes the directory and the table row.
pub fn remove_release(
    layout: &AppLayout,
    db: &Db,
    app: &AppName,
    version: &Version,
) -> Result<(), CoreError> {
    let dir = layout.release_dir(version)?;
    match fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    db.with(|conn| {
        conn.execute(
            "DELETE FROM releases WHERE app = ?1 AND version = ?2",
            rusqlite::params![app.as_str(), version.as_str()],
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::AppsRoot;

    fn setup(tag: &str) -> (AppName, AppLayout) {
        let dir = std::env::temp_dir().join(format!("hph-install-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = AppsRoot::open(&dir).unwrap();
        let app = AppName::parse("api").unwrap();
        let layout = root.layout(&app).unwrap();
        layout.create().unwrap();
        (app, layout)
    }

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn install(layout: &AppLayout, app: &AppName, version: &str) -> PathBuf {
        let incoming = ensure_incoming_dir(layout).unwrap();
        let part = incoming.join(format!("{version}.part"));
        fs::write(&part, b"bin").unwrap();
        let meta = ReleaseMeta {
            size_bytes: 3,
            published_by: Some("cli:ana".into()),
        };
        install_release(layout, app, &v(version), &part, &meta).unwrap()
    }

    #[test]
    fn install_places_an_executable_binary_and_metadata() {
        let (app, layout) = setup("place");
        let dir = install(&layout, &app, "1.0.0");
        let mode = fs::metadata(dir.join("api")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, BINARY_MODE);
        let meta = read_meta(&layout, &app, &v("1.0.0"));
        assert_eq!(meta.size_bytes, 3);
        assert_eq!(meta.published_by.as_deref(), Some("cli:ana"));
    }

    #[test]
    fn installing_the_same_version_twice_is_a_conflict() {
        let (app, layout) = setup("twice");
        install(&layout, &app, "1.0.0");
        let part = ensure_incoming_dir(&layout).unwrap().join("x.part");
        fs::write(&part, b"bin").unwrap();
        let meta = ReleaseMeta {
            size_bytes: 3,
            published_by: None,
        };
        let result = install_release(&layout, &app, &v("1.0.0"), &part, &meta);
        assert!(matches!(result, Err(CoreError::Conflict(_))));
    }

    #[test]
    fn a_failed_install_leaves_no_release_directory() {
        let (app, layout) = setup("fail");
        let meta = ReleaseMeta {
            size_bytes: 3,
            published_by: None,
        };
        let missing = layout.app_dir.join("nao-existe.part");
        assert!(install_release(&layout, &app, &v("2.0.0"), &missing, &meta).is_err());
        assert!(!layout.release_dir(&v("2.0.0")).unwrap().exists());
    }

    #[test]
    fn swap_replaces_the_link_and_leaves_no_temp_behind() {
        let (app, layout) = setup("swap");
        install(&layout, &app, "1.0.0");
        install(&layout, &app, "2.0.0");
        point_links(&layout, &v("1.0.0"), None).unwrap();
        assert_eq!(layout.current_release(), Some(v("1.0.0")));
        point_links(&layout, &v("2.0.0"), Some(&v("1.0.0"))).unwrap();
        assert_eq!(layout.current_release(), Some(v("2.0.0")));
        assert_eq!(
            read_release_link(&layout, &previous_link(&layout)),
            Some(v("1.0.0"))
        );
        assert!(!layout.app_dir.join(".current.tmp").exists());
    }

    #[test]
    fn restore_returns_to_the_previous_state_or_removes_current() {
        let (app, layout) = setup("restore");
        install(&layout, &app, "1.0.0");
        install(&layout, &app, "2.0.0");
        let empty = read_undo(&layout);
        point_links(&layout, &v("1.0.0"), None).unwrap();
        let undo = read_undo(&layout);
        point_links(&layout, &v("2.0.0"), Some(&v("1.0.0"))).unwrap();
        restore_links(&layout, &undo).unwrap();
        assert_eq!(layout.current_release(), Some(v("1.0.0")));
        restore_links(&layout, &empty).unwrap();
        assert_eq!(layout.current_release(), None);
    }

    #[test]
    fn retention_keeps_the_newest_and_never_the_protected_ones_out() {
        let all = [v("5"), v("4"), v("3"), v("2"), v("1")];
        assert_eq!(retention_victims(&all, 5, &[]), Vec::<Version>::new());
        assert_eq!(
            retention_victims(&all, 2, &[]),
            vec![v("3"), v("2"), v("1")]
        );
        assert_eq!(
            retention_victims(&all, 2, &[&v("1"), &v("3")]),
            vec![v("2")]
        );
        assert_eq!(retention_victims(&all, 0, &[&v("5")]).len(), 4);
    }
}
