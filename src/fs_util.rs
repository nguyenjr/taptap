//! Shared file-system helpers: where taptap keeps its files and how it
//! replaces one atomically.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The directory taptap keeps its files in: `%APPDATA%\taptap`, or `None` when
/// `APPDATA` is unset or empty (callers then use the current directory).
pub(crate) fn app_data_dir() -> Option<PathBuf> {
    match std::env::var_os("APPDATA") {
        Some(appdata) if !appdata.is_empty() => Some(PathBuf::from(appdata).join("taptap")),
        _ => None,
    }
}

/// Which step of [`atomic_write`] failed, kept so logs distinguish directory,
/// temporary-file and rename errors.
#[derive(Debug)]
pub(crate) enum WriteStage {
    CreateDir,
    WriteTemp,
    Replace,
}

#[derive(Debug)]
pub(crate) struct AtomicWriteError {
    pub(crate) stage: WriteStage,
    pub(crate) path: PathBuf,
    pub(crate) source: io::Error,
}

impl fmt::Display for AtomicWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let action = match self.stage {
            WriteStage::CreateDir => "create directory",
            WriteStage::WriteTemp => "write temporary file",
            WriteStage::Replace => "replace",
        };
        write!(
            f,
            "Failed to {action} {}: {}",
            self.path.display(),
            self.source
        )
    }
}

impl From<AtomicWriteError> for io::Error {
    fn from(error: AtomicWriteError) -> Self {
        let kind = error.source.kind();
        io::Error::new(kind, error.to_string())
    }
}

/// Replaces `path` with `contents` in one step: write a temporary file next to
/// it, then rename it over the target, so a reader never sees a half-written
/// file. The temporary file is removed when anything fails.
pub(crate) fn atomic_write(path: &Path, contents: &str) -> Result<(), AtomicWriteError> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory).map_err(|source| AtomicWriteError {
        stage: WriteStage::CreateDir,
        path: directory.to_path_buf(),
        source,
    })?;

    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    if let Err(source) = fs::write(&temporary, contents) {
        let _ = fs::remove_file(&temporary);
        return Err(AtomicWriteError {
            stage: WriteStage::WriteTemp,
            path: temporary,
            source,
        });
    }
    if let Err(source) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(AtomicWriteError {
            stage: WriteStage::Replace,
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::atomic_write;
    use crate::test_support::TempDir;

    #[test]
    fn atomic_write_replaces_the_file_and_leaves_no_temporary() {
        let dir = TempDir::new("taptap-fs-util-test");
        let file = dir.path().join("nested").join("data.txt");

        atomic_write(&file, "first").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "first");

        atomic_write(&file, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "second");
        assert!(!dir.path().join("nested").join("data.txt.tmp").exists());
    }

    #[test]
    fn atomic_write_errors_name_the_failing_stage() {
        use super::{AtomicWriteError, WriteStage};
        use std::io;
        use std::path::PathBuf;

        let make = |stage| {
            AtomicWriteError {
                stage,
                path: PathBuf::from("settings.txt"),
                source: io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
            }
            .to_string()
        };
        assert!(make(WriteStage::CreateDir).contains("create directory"));
        assert!(make(WriteStage::WriteTemp).contains("write temporary file"));
        assert!(make(WriteStage::Replace).contains("replace"));
    }
}
