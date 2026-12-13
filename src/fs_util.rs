//! Shared file-system helpers: where taptap keeps its files and how it
//! replaces one atomically.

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

/// Replaces `path` with `contents` in one step: write a temporary file next to
/// it, then rename it over the target, so a reader never sees a half-written
/// file. The temporary file is removed when anything fails.
pub(crate) fn atomic_write(path: &Path, contents: &str) -> io::Result<()> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory)?;

    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    let result = fs::write(&temporary, contents).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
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
}
