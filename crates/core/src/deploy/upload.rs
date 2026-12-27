//! Receiving the artifact on disk: writes in chunks, counts the size, computes the sha256 and stops at the
//! cap. Nothing of the binary stays in memory; the partial file goes away if the session does not finish.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::CoreError;

const PART_MODE: u32 = 0o600;

#[derive(Debug)]
pub enum UploadError {
    /// The body went over the configured cap.
    TooLarge,
    /// The connection dropped before the end of the body.
    Incomplete,
    Core(CoreError),
}

impl From<std::io::Error> for UploadError {
    fn from(error: std::io::Error) -> Self {
        Self::Core(error.into())
    }
}

/// What was written: size and sha256 in lowercase hexadecimal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub size_bytes: u64,
    pub sha256: String,
}

pub struct UploadSession {
    file: Option<File>,
    path: PathBuf,
    hasher: Sha256,
    received: u64,
    max_bytes: u64,
    finished: bool,
}

impl UploadSession {
    /// Creates (or truncates) the partial file, 0600. The parent directory already exists.
    pub fn create(path: &Path, max_bytes: u64) -> Result<Self, UploadError> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(PART_MODE)
            .open(path)?;
        Ok(Self {
            file: Some(file),
            path: path.to_path_buf(),
            hasher: Sha256::new(),
            received: 0,
            max_bytes,
            finished: false,
        })
    }

    pub fn write(&mut self, chunk: &[u8]) -> Result<(), UploadError> {
        let total = self
            .received
            .saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
        if total > self.max_bytes {
            self.discard();
            return Err(UploadError::TooLarge);
        }
        let Some(file) = self.file.as_mut() else {
            return Err(UploadError::Incomplete);
        };
        file.write_all(chunk)?;
        self.hasher.update(chunk);
        self.received = total;
        Ok(())
    }

    /// Closes the file (with `fsync`) and returns what it received.
    pub fn finish(mut self) -> Result<Received, UploadError> {
        let file = self.file.take().ok_or(UploadError::Incomplete)?;
        file.sync_all()?;
        self.finished = true;
        Ok(Received {
            size_bytes: self.received,
            sha256: hex(&self.hasher.clone().finalize()),
        })
    }

    fn discard(&mut self) {
        self.file = None;
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %error, "could not delete the partial upload");
        }
    }
}

impl Drop for UploadSession {
    /// Abandoned session (error, crash): the partial file does not stay on disk.
    fn drop(&mut self) {
        if !self.finished {
            self.discard();
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            // Writing to a `String` does not fail.
            let _ = write!(out, "{byte:02x}");
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("hph-upload-{tag}-{}", std::process::id()))
    }

    #[test]
    fn writes_counts_and_hashes() {
        let path = temp_file("ok");
        let mut session = UploadSession::create(&path, 100).unwrap();
        session.write(b"abc").unwrap();
        session.write(b"def").unwrap();
        let received = session.finish().unwrap();
        assert_eq!(received.size_bytes, 6);
        assert_eq!(
            received.sha256,
            "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"abcdef");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn the_cap_is_inclusive_and_exceeding_it_removes_the_file() {
        let path = temp_file("cap");
        let mut session = UploadSession::create(&path, 4).unwrap();
        session.write(b"abcd").unwrap();
        assert!(matches!(session.write(b"e"), Err(UploadError::TooLarge)));
        assert!(!path.exists());
    }

    #[test]
    fn empty_upload_has_the_empty_digest() {
        let path = temp_file("empty");
        let received = UploadSession::create(&path, 4).unwrap().finish().unwrap();
        assert_eq!(received.size_bytes, 0);
        assert_eq!(
            received.sha256,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        std::fs::remove_file(&path).ok();
    }
}
