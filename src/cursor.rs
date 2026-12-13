use std::os::windows::process::CommandExt;
use std::sync::Mutex;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE};
use windows::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_CLOSE_EVENT, CTRL_C_EVENT};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, WaitForSingleObject, CREATE_NO_WINDOW, INFINITE,
    SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CopyIcon, CreateCursor, DestroyCursor, LoadCursorW, SetCursor, SetSystemCursor,
    SystemParametersInfoW, HCURSOR, HICON, IDC_APPSTARTING, IDC_ARROW, IDC_CROSS, IDC_HAND,
    IDC_HELP, IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE,
    IDC_WAIT, OCR_APPSTARTING, OCR_CROSS, OCR_HAND, OCR_HELP, OCR_IBEAM, OCR_NO, OCR_NORMAL,
    OCR_SIZEALL, OCR_SIZENESW, OCR_SIZENS, OCR_SIZENWSE, OCR_SIZEWE, OCR_WAIT, SPIF_SENDCHANGE,
    SPI_SETCURSORS, SYSTEM_CURSOR_ID,
};

static CURSOR_HIDDEN: Mutex<bool> = Mutex::new(false);

const WATCHDOG_FLAG: &str = "--restore-cursors";

const CURSOR_IDS: [SYSTEM_CURSOR_ID; 13] = [
    OCR_NORMAL,
    OCR_IBEAM,
    OCR_WAIT,
    OCR_CROSS,
    OCR_SIZENWSE,
    OCR_SIZENESW,
    OCR_SIZEWE,
    OCR_SIZENS,
    OCR_SIZEALL,
    OCR_NO,
    OCR_HAND,
    OCR_APPSTARTING,
    OCR_HELP,
];

/// The standard cursor each hidden System Cursor is restored from, paired with
/// the System Cursor it replaces. Same order as [`CURSOR_IDS`].
const CURSOR_SOURCES: [(PCWSTR, SYSTEM_CURSOR_ID); 13] = [
    (IDC_ARROW, OCR_NORMAL),
    (IDC_IBEAM, OCR_IBEAM),
    (IDC_WAIT, OCR_WAIT),
    (IDC_CROSS, OCR_CROSS),
    (IDC_SIZENWSE, OCR_SIZENWSE),
    (IDC_SIZENESW, OCR_SIZENESW),
    (IDC_SIZEWE, OCR_SIZEWE),
    (IDC_SIZENS, OCR_SIZENS),
    (IDC_SIZEALL, OCR_SIZEALL),
    (IDC_NO, OCR_NO),
    (IDC_HAND, OCR_HAND),
    (IDC_APPSTARTING, OCR_APPSTARTING),
    (IDC_HELP, OCR_HELP),
];

pub fn install_failsafes() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_system_cursors();
        default_hook(info);
    }));

    unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> BOOL {
        if ctrl_type == CTRL_C_EVENT || ctrl_type == CTRL_CLOSE_EVENT {
            restore_system_cursors();
        }
        BOOL(0)
    }

    unsafe {
        let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
    }
}

pub fn hide_system_cursors() {
    let mut hidden = CURSOR_HIDDEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *hidden {
        return;
    }

    unsafe {
        // 32x32 monochrome mask: AND mask all 1s (0xFF = transparent), XOR mask all 0s
        let and_mask = [0xFFu8; 128];
        let xor_mask = [0x00u8; 128];

        if let Ok(blank_cursor) = CreateCursor(
            None,
            0,
            0,
            32,
            32,
            and_mask.as_ptr() as *const _,
            xor_mask.as_ptr() as *const _,
        ) {
            for id in CURSOR_IDS {
                if let Ok(copied_icon) = CopyIcon(HICON(blank_cursor.0)) {
                    let cursor = HCURSOR(copied_icon.0);
                    if SetSystemCursor(cursor, id).is_err() {
                        let _ = DestroyCursor(cursor);
                    }
                }
            }
            let _ = DestroyCursor(blank_cursor);
            *hidden = true;
        }
    }
}

pub fn restore_system_cursors() {
    let mut hidden = CURSOR_HIDDEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !*hidden {
        return;
    }
    restore_system_cursors_now();
    *hidden = false;
}

fn restore_system_cursors_now() {
    unsafe {
        // The system-wide reset is cheapest when it works, but it can fail
        // (ERROR_INVALID_HANDLE has been seen), so fall back to reinstalling
        // each System Cursor rather than leaving them hidden.
        if SystemParametersInfoW(SPI_SETCURSORS, 0, None, SPIF_SENDCHANGE).is_err() {
            if cfg!(debug_assertions) {
                eprintln!("TapTap: SPI_SETCURSORS failed; restoring each System Cursor.");
            }
            let restored = reinstall_standard_cursors();
            if cfg!(debug_assertions) && restored < CURSOR_SOURCES.len() {
                eprintln!(
                    "TapTap: restored {restored} of {} System Cursors.",
                    CURSOR_SOURCES.len()
                );
            }
        }
        // Restoring the table does not refresh the cursor already displayed:
        // it can keep the hidden handle until something re-sets it.
        if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
            SetCursor(arrow);
        }
    }
}

/// Reinstalls the standard cursor for every hidden System Cursor and returns
/// how many were restored. `SetSystemCursor` takes ownership of a successful
/// copy, so only failed copies are destroyed.
fn reinstall_standard_cursors() -> usize {
    let mut restored = 0;
    unsafe {
        for (source, id) in CURSOR_SOURCES {
            let Ok(original) = LoadCursorW(None, source) else {
                continue;
            };
            let Ok(copy) = CopyIcon(HICON(original.0)) else {
                continue;
            };
            let cursor = HCURSOR(copy.0);
            if SetSystemCursor(cursor, id).is_ok() {
                restored += 1;
            } else {
                let _ = DestroyCursor(cursor);
            }
        }
    }
    restored
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Keeps the hidden watchdog process attached for as long as this process runs.
pub struct CursorWatchdog(HANDLE);

impl Drop for CursorWatchdog {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Starts a hidden copy of this executable that restores the System Cursors when
/// this process dies without running its cleanup (for example from Task Manager).
pub fn spawn_watchdog() -> Option<CursorWatchdog> {
    let executable = std::env::current_exe().ok()?;
    let name = format!("Local\\TapTap_CursorWatchdog_{}", std::process::id());
    let name_wide = wide(&name);
    let mutex = unsafe { CreateMutexW(None, true, PCWSTR(name_wide.as_ptr())) }.ok()?;
    let mut command = std::process::Command::new(executable);
    command
        .arg(WATCHDOG_FLAG)
        .arg(&name)
        .creation_flags(CREATE_NO_WINDOW.0);
    match command.spawn() {
        Ok(_child) => Some(CursorWatchdog(mutex)),
        Err(_) => {
            unsafe {
                let _ = CloseHandle(mutex);
            }
            None
        }
    }
}

pub fn watchdog_name_from_args() -> Option<String> {
    parse_watchdog_name(std::env::args_os())
}

fn parse_watchdog_name(mut args: impl Iterator<Item = std::ffi::OsString>) -> Option<String> {
    let _executable = args.next()?;
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WATCHDOG_FLAG)) {
        return None;
    }
    args.next()
        .and_then(|name| name.to_str().map(str::to_owned))
}

/// Waits for the parent process to end, then restores the System Cursors.
pub fn run_watchdog(name: &str) {
    let name_wide = wide(name);
    unsafe {
        for _ in 0..100 {
            if let Ok(mutex) = OpenMutexW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR(name_wide.as_ptr()),
            ) {
                let _ = WaitForSingleObject(mutex, INFINITE);
                let _ = CloseHandle(mutex);
                restore_cursors_unless_replaced();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    restore_cursors_unless_replaced();
}

/// The dead instance may still be closing its handles, so give it a moment
/// before concluding that a new instance owns the cursors.
fn restore_cursors_unless_replaced() {
    if clear_of_instances(another_instance_is_running, 20, Duration::from_millis(50)) {
        restore_system_cursors_now();
    }
}

fn clear_of_instances(mut running: impl FnMut() -> bool, attempts: u32, delay: Duration) -> bool {
    for _ in 0..attempts {
        if !running() {
            return true;
        }
        std::thread::sleep(delay);
    }
    false
}

fn another_instance_is_running() -> bool {
    let name_wide = wide(crate::SINGLE_INSTANCE_MUTEX);
    unsafe {
        match OpenMutexW(
            SYNCHRONIZATION_SYNCHRONIZE,
            false,
            PCWSTR(name_wide.as_ptr()),
        ) {
            Ok(mutex) => {
                let _ = CloseHandle(mutex);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_watchdog_name;
    use std::ffi::OsString;

    fn args(items: &[&str]) -> std::vec::IntoIter<OsString> {
        items
            .iter()
            .map(OsString::from)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn every_hidden_cursor_has_a_standard_source_and_matching_id() {
        assert_eq!(super::CURSOR_SOURCES.len(), super::CURSOR_IDS.len());
        for (index, (source, id)) in super::CURSOR_SOURCES.iter().enumerate() {
            assert!(!source.is_null(), "cursor {index} has no standard source");
            assert_eq!(
                id.0,
                super::CURSOR_IDS[index].0,
                "cursor {index} is mismatched"
            );
        }
    }

    #[test]
    #[ignore = "replaces the real System Cursors; run in a desktop session"]
    fn the_fallback_restores_every_system_cursor() {
        let restored = super::reinstall_standard_cursors();
        assert_eq!(restored, super::CURSOR_SOURCES.len());
    }

    #[test]
    fn watchdog_name_is_read_only_from_its_own_flag() {
        assert_eq!(
            parse_watchdog_name(args(&["taptap.exe", "--restore-cursors", "Local\\x"])),
            Some("Local\\x".to_string())
        );
        assert_eq!(parse_watchdog_name(args(&["taptap.exe"])), None);
        assert_eq!(parse_watchdog_name(args(&["taptap.exe", "--other"])), None);
        assert_eq!(
            parse_watchdog_name(args(&["taptap.exe", "--restore-cursors"])),
            None
        );
    }

    #[test]
    fn a_dying_instance_gets_a_retry_before_restoring() {
        let mut checks = 0;
        let cleared = super::clear_of_instances(
            || {
                checks += 1;
                checks < 3
            },
            5,
            std::time::Duration::ZERO,
        );
        assert!(cleared);
        assert_eq!(checks, 3);
        assert!(!super::clear_of_instances(
            || true,
            3,
            std::time::Duration::ZERO
        ));
    }
}
