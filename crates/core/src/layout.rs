//! Layout on disk: `<root>/<app>/releases/<version>/`, `current` symlink and `env` (0600). Every
//! path is built from validated values and checked to be inside the root.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use crate::app::{AppName, Version};
use crate::error::CoreError;
use hephaestus_api::tr;

pub const ENV_FILE_MODE: u32 = 0o600;
const DIR_MODE: u32 = 0o755;
/// App data: only the owner (`hph-<app>`) and the group get in.
const DATA_DIR_MODE: u32 = 0o750;
/// Name of the data directory inside the app's directory; it stays outside `releases/`, so a deploy
/// or rollback does not touch it.
pub const DATA_DIR_NAME: &str = "data";
/// Subdirectories of `data/` for apps with `workdir_data` (relative paths `./files`, `./logs`).
pub const FILES_DIR_NAME: &str = "files";
pub const LOGS_DIR_NAME: &str = "logs";

/// Root of the apps, already absolute and canonical.
#[derive(Debug, Clone)]
pub struct AppsRoot(PathBuf);

impl AppsRoot {
    /// Creates the root if it does not exist and resolves it. Fails early if the path is not absolute.
    pub fn open(path: &Path) -> Result<Self, CoreError> {
        if !path.is_absolute() {
            return Err(CoreError::invalid(tr(
                "the apps root must be an absolute path",
                "a raiz dos apps deve ser um caminho absoluto",
            )));
        }
        fs::create_dir_all(path)?;
        Ok(Self(path.canonicalize()?))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn layout(&self, app: &AppName) -> Result<AppLayout, CoreError> {
        let app_dir = contain(&self.0, &self.0.join(app.as_str()))?;
        Ok(AppLayout {
            root: self.0.clone(),
            releases_dir: app_dir.join("releases"),
            current: app_dir.join("current"),
            env_file: app_dir.join("env"),
            data_dir: app_dir.join(DATA_DIR_NAME),
            app_dir,
        })
    }
}

#[derive(Debug, Clone)]
pub struct AppLayout {
    root: PathBuf,
    pub app_dir: PathBuf,
    pub releases_dir: PathBuf,
    pub current: PathBuf,
    pub env_file: PathBuf,
    /// Persistent directory of the app, writable by it and kept between deploys.
    pub data_dir: PathBuf,
}

impl AppLayout {
    pub fn release_dir(&self, version: &Version) -> Result<PathBuf, CoreError> {
        contain(&self.root, &self.releases_dir.join(version.as_str()))
    }

    /// Creates `releases/`, `data/` (0750) and the `env` file (0600, empty) if they do not exist yet.
    pub fn create(&self) -> Result<(), CoreError> {
        fs::create_dir_all(&self.releases_dir)?;
        fs::create_dir_all(&self.data_dir)?;
        fs::set_permissions(&self.data_dir, fs::Permissions::from_mode(DATA_DIR_MODE))?;
        for dir in [&self.app_dir, &self.releases_dir] {
            fs::set_permissions(dir, fs::Permissions::from_mode(DIR_MODE))?;
        }
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(ENV_FILE_MODE)
            .open(&self.env_file)
        {
            Ok(mut file) => file.flush()?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    /// Version `current` points to, if it is a release of this app.
    pub fn current_release(&self) -> Option<Version> {
        let target = fs::read_link(&self.current).ok()?;
        let resolved = if target.is_absolute() {
            target
        } else {
            self.app_dir.join(target)
        };
        if resolved.parent()? != self.releases_dir {
            return None;
        }
        Version::parse(resolved.file_name()?.to_str()?).ok()
    }
}

/// Checks that `candidate` stays inside `root`: no `..`, with the right prefix and, in the part
/// that already exists, without escaping through a symlink. `root` must be canonical.
pub fn contain(root: &Path, candidate: &Path) -> Result<PathBuf, CoreError> {
    let escapes = || {
        CoreError::invalid(tr(
            "path outside the configured root",
            "caminho fora da raiz configurada",
        ))
    };
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(escapes());
    }
    if !candidate.starts_with(root) {
        return Err(escapes());
    }
    let existing = candidate
        .ancestors()
        .find(|ancestor| ancestor.symlink_metadata().is_ok())
        .ok_or_else(escapes)?;
    if !existing.canonicalize()?.starts_with(root) {
        return Err(escapes());
    }
    Ok(candidate.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hephaestus-layout-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn create_makes_env_file_0600_and_is_repeatable() {
        let root = AppsRoot::open(&temp_root("create")).unwrap();
        let layout = root.layout(&AppName::parse("api").unwrap()).unwrap();
        layout.create().unwrap();
        layout.create().unwrap();
        let mode = fs::metadata(&layout.env_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, ENV_FILE_MODE);
        assert!(layout.releases_dir.is_dir());
    }

    #[test]
    fn create_makes_a_private_data_dir_outside_releases_and_keeps_its_content() {
        let root = AppsRoot::open(&temp_root("data")).unwrap();
        let layout = root.layout(&AppName::parse("api").unwrap()).unwrap();
        layout.create().unwrap();
        let mode = fs::metadata(&layout.data_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, DATA_DIR_MODE);
        assert!(!layout.data_dir.starts_with(&layout.releases_dir));
        fs::write(layout.data_dir.join("keep"), "x").unwrap();
        layout.create().unwrap();
        assert!(layout.data_dir.join("keep").is_file());
    }

    #[test]
    fn contain_rejects_dotdot_and_foreign_prefix() {
        let root = AppsRoot::open(&temp_root("contain")).unwrap();
        let inside = root.path().join("a/../../etc");
        assert!(contain(root.path(), &inside).is_err());
        assert!(contain(root.path(), Path::new("/etc/passwd")).is_err());
        assert!(contain(root.path(), &root.path().join("a/b")).is_ok());
    }

    #[test]
    fn contain_rejects_symlink_escape() {
        let root = AppsRoot::open(&temp_root("symlink")).unwrap();
        symlink("/etc", root.path().join("evil")).unwrap();
        assert!(contain(root.path(), &root.path().join("evil/passwd")).is_err());
    }

    #[test]
    fn current_release_reads_the_symlink_target() {
        let root = AppsRoot::open(&temp_root("current")).unwrap();
        let layout = root.layout(&AppName::parse("api").unwrap()).unwrap();
        layout.create().unwrap();
        assert_eq!(layout.current_release(), None);
        let version = Version::parse("1.0.0").unwrap();
        let dir = layout.release_dir(&version).unwrap();
        fs::create_dir_all(&dir).unwrap();
        symlink(&dir, &layout.current).unwrap();
        assert_eq!(layout.current_release(), Some(version));
    }

    #[test]
    fn current_release_ignores_a_link_outside_releases() {
        let root = AppsRoot::open(&temp_root("outside")).unwrap();
        let layout = root.layout(&AppName::parse("api").unwrap()).unwrap();
        layout.create().unwrap();
        symlink("/tmp", &layout.current).unwrap();
        assert_eq!(layout.current_release(), None);
    }

    #[test]
    fn relative_root_is_refused() {
        assert!(AppsRoot::open(Path::new("relative/dir")).is_err());
    }
}
