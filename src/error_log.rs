//! The error log: failures in release builds leave a record here, since a
//! release build has no console for `eprintln!` output.

use std::fs;
use std::path::{Path, PathBuf};

/// Entries are dropped, oldest first, once the log would pass this size.
pub const MAX_LOG_BYTES: u64 = 64 * 1024;

/// One log line: a timestamp, the failure text, and the details the message
/// box leaves out (paths, OS errors). The text is kept on one line.
pub fn format_entry(timestamp: &str, text: &str, detail: Option<&str>) -> String {
    let text = one_line(text);
    match detail.map(one_line).filter(|detail| !detail.is_empty()) {
        Some(detail) => format!("[{timestamp}] {text}: {detail}"),
        None => format!("[{timestamp}] {text}"),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `%APPDATA%\taptap\taptap.log`, next to the settings file; in the current
/// directory when `APPDATA` is unset.
pub fn path() -> PathBuf {
    match std::env::var_os("APPDATA") {
        Some(appdata) if !appdata.is_empty() => {
            PathBuf::from(appdata).join("taptap").join("taptap.log")
        }
        _ => PathBuf::from("taptap.log"),
    }
}

/// Append `entry` to the log at `path`, creating the directory if needed and
/// dropping the oldest entries when the log would pass `max_bytes`.
pub fn append(path: &Path, entry: &str, max_bytes: u64) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }

    let mut content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    content.push_str(entry);
    content.push('\n');

    let mut start = 0;
    while content.len() - start > max_bytes as usize {
        match content[start..].find('\n') {
            Some(end) => start += end + 1,
            None => {
                start = content.len();
                break;
            }
        }
    }
    let kept = &content[start..];

    let temporary = path.with_extension("log.tmp");
    let result = fs::write(&temporary, kept).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{append, format_entry, MAX_LOG_BYTES};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "taptap-error-log-test-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::SeqCst)
            ));
            Self { path }
        }

        fn log(&self) -> PathBuf {
            self.path.join("nested").join("taptap.log")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn an_entry_is_a_timestamped_line_with_its_detail() {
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
        let dir = TempDir::new();
        let log = dir.log();
        append(
            &log,
            &format_entry("t1", "First failure.", None),
            MAX_LOG_BYTES,
        )
        .unwrap();
        append(
            &log,
            &format_entry("t2", "Second failure.", None),
            MAX_LOG_BYTES,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "[t1] First failure.\n[t2] Second failure.\n"
        );
    }

    #[test]
    fn the_oldest_entries_are_dropped_past_the_size_cap() {
        let dir = TempDir::new();
        let log = dir.log();
        let entry = format_entry("t", "x", None);
        let max_bytes = (entry.len() + 1) as u64 * 2;
        for _ in 0..5 {
            append(&log, &entry, max_bytes).unwrap();
        }
        let content = fs::read_to_string(&log).unwrap();
        assert_eq!(content, format!("{entry}\n{entry}\n"));
        assert!(content.len() as u64 <= max_bytes);

        // A single entry larger than the cap still leaves its newest lines.
        append(&log, "a much longer line than the cap", 5).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "");
    }
}
