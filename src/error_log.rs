//! The error log: failures in release builds leave a record here, since a
//! release build has no console for `eprintln!` output.

use crate::fs_util::{app_data_dir, atomic_write};
use std::fs;

/// Entries are dropped, oldest first, once the log would pass this size.
pub(crate) const MAX_LOG_BYTES: u64 = 64 * 1024;

/// One log line: a timestamp, the failure text, and the details the message
/// box leaves out (paths, OS errors). The text is kept on one line.
pub(crate) fn format_entry(timestamp: &str, text: &str, detail: Option<&str>) -> String {
    let text = one_line(text);
    match detail.map(one_line).filter(|detail| !detail.is_empty()) {
        Some(detail) => format!("[{timestamp}] {text}: {detail}"),
        None => format!("[{timestamp}] {text}"),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The log file and its size cap, carried together so every call site writes
/// to the same place with the same limit.
pub(crate) struct ErrorLog {
    path: std::path::PathBuf,
    cap: u64,
}

impl ErrorLog {
    /// The default log: `%APPDATA%\taptap\taptap.log` (or `taptap.log` in the
    /// current directory when `APPDATA` is unset), capped at [`MAX_LOG_BYTES`].
    pub(crate) fn default_log() -> Self {
        Self::new(app_data_dir().unwrap_or_default().join("taptap.log"))
    }

    pub(crate) fn new(path: std::path::PathBuf) -> Self {
        Self {
            path,
            cap: MAX_LOG_BYTES,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_cap(path: std::path::PathBuf, cap: u64) -> Self {
        Self { path, cap }
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    #[cfg(test)]
    pub(crate) fn cap(&self) -> u64 {
        self.cap
    }

    /// Append `entry`, creating the directory if needed and dropping the oldest
    /// entries when the log would pass the cap.
    pub(crate) fn append(&self, entry: &str) -> std::io::Result<()> {
        let mut content = match fs::read_to_string(&self.path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error),
        };
        content.push_str(entry);
        content.push('\n');

        let mut start = 0;
        while content.len() - start > self.cap as usize {
            match content[start..].find('\n') {
                Some(end) => start += end + 1,
                None => {
                    start = content.len();
                    break;
                }
            }
        }
        atomic_write(&self.path, &content[start..]).map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::ErrorLog;
    use crate::test_support::TempDir;

    struct TempLog {
        dir: TempDir,
    }

    impl TempLog {
        fn new() -> Self {
            Self {
                dir: TempDir::new("taptap-error-log-test"),
            }
        }

        fn log(&self) -> ErrorLog {
            ErrorLog::new(self.dir.path().join("nested").join("taptap.log"))
        }
    }

    #[test]
    fn an_entry_is_a_timestamped_line_with_its_detail() {
        use super::format_entry;
        assert_eq!(
            format_entry(
                "2026-12-13 10:04:05",
                "Could not save the settings file.",
                Some("Failed to write settings to C:\\Users\\a\\settings.txt.tmp: access denied")
            ),
            "[2026-12-13 10:04:05] Could not save the settings file.: Failed to write settings to C:\\Users\\a\\settings.txt.tmp: access denied"
        );
        assert_eq!(
            format_entry("2026-12-13 10:04:05", "The message loop failed.", None),
            "[2026-12-13 10:04:05] The message loop failed."
        );
        assert_eq!(
            format_entry("t", "Multi\nline   text", Some("")),
            "[t] Multi line text"
        );
    }

    #[test]
    fn entries_append_in_order_across_calls() {
        use super::format_entry;
        let dir = TempLog::new();
        let log = dir.log();
        log.append(&format_entry("t1", "First failure.", None))
            .unwrap();
        log.append(&format_entry("t2", "Second failure.", None))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(log.path()).unwrap(),
            "[t1] First failure.\n[t2] Second failure.\n"
        );
    }

    #[test]
    fn the_oldest_entries_are_dropped_past_the_size_cap() {
        use super::format_entry;
        let dir = TempLog::new();
        let entry = format_entry("t", "x", None);
        let log = ErrorLog::with_cap(dir.log().path().to_path_buf(), (entry.len() + 1) as u64 * 2);
        for _ in 0..5 {
            log.append(&entry).unwrap();
        }
        let content = std::fs::read_to_string(log.path()).unwrap();
        assert_eq!(content, format!("{entry}\n{entry}\n"));
        assert!(content.len() as u64 <= log.cap());

        // A single entry larger than the cap is dropped so the log never exceeds the cap.
        log.append("a much longer line than the cap").unwrap();
        assert_eq!(std::fs::read_to_string(log.path()).unwrap(), "");
    }
}
