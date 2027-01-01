#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod cursor;
mod error_log;
mod fs_util;
mod hand_art;
mod overlay_state;
mod physics_render;
mod platform;
mod render_loop;
mod settings;
mod settings_dialog;
mod spring;
mod status_window;
mod tap_effect;
#[cfg(test)]
mod test_support;
mod theme;
mod tray;

use app::{App, MESSAGE_LOOP_FAILED_MESSAGE};
use crossbeam_channel::{unbounded, Receiver, Sender};
use muda::MenuEvent;
use overlay_state::OverlayState;
use physics_render::CANVAS_SIZE;
use platform::{
    hotkey_from_id, Effect, Event, Hotkey, NotifyKind, Platform, HOTKEYS_REGISTRY, HOTKEY_IDS,
};
use render_loop::{
    reassert_topmost, spawn_render_thread, RenderFailure, WM_APP_OPEN_SETTINGS, WM_APP_PAUSE_INPUT,
    WM_APP_POINTER_MONITOR_CHANGED, WM_APP_RESUME_INPUT,
};
use settings::{format_hotkey_spec, HotkeyMap, Settings, SoundPreset};
use settings_dialog::{settings_wnd_proc, SettingsDialog, SettingsMessage};
use status_window::StatusWindow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::thread::JoinHandle;
use theme::{init_preferred_app_mode, notify_user, resolve_theme_mode, wide_text};
use tray::{create_tray_icon, menu_action, tray_icon_opens_settings, TrayControls};
use tray_icon::TrayIconEvent;
use windows::core::{s, w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, POINT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenProcess, OpenProcessToken, SetEvent, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy)]
enum InputEvent {
    LeftDown,
    LeftUp,
    RightEvent,
    PreviewClickSound(SoundPreset),
    PreviewImpact(tap_effect::TapEffect, tap_effect::ImpactIntensity),
}

struct ForegroundPauseInput {
    foreground_elevated: bool,
    self_elevated: bool,
    foreground_above_overlay: bool,
}

/// Whether the Overlay must pause: either input is going to a window more
/// elevated than this process (where Windows does not deliver low-level hook
/// events), or the foreground window sits in a higher Windows Z-order band
/// above the Overlay (such as Start Menu, Search, or Quick Settings) that DWM
/// always composites on top of normal `HWND_TOPMOST` windows.
fn pause_input(input: ForegroundPauseInput) -> bool {
    (input.foreground_elevated && !input.self_elevated) || input.foreground_above_overlay
}

/// Desktop Z-order band (`ZBID_DESKTOP`); normal `HWND_TOPMOST` windows live
/// here, while Windows Shell surfaces (Start Menu, Search, Quick Settings,
/// Notification Center, Jump Lists) live in higher bands (`> 1`).
const ZBID_DESKTOP: u32 = 1;

/// Whether a resolved Z-order band sits above normal desktop windows.
fn is_higher_zorder_band(band: Option<u32>) -> bool {
    band.is_some_and(|b| b > ZBID_DESKTOP)
}

/// Queries the Windows Z-order band (`GetWindowBand` from `user32.dll`).
/// `GetWindow(..., GW_HWNDPREV)` skips `CoreWindow` immersive bands for
/// non-uiAccess processes, whereas `GetWindowBand` reports them directly.
fn window_band(hwnd: HWND) -> Option<u32> {
    type GetWindowBandFn = unsafe extern "system" fn(HWND, *mut u32) -> BOOL;
    static GET_WINDOW_BAND: OnceLock<Option<GetWindowBandFn>> = OnceLock::new();
    let func = (*GET_WINDOW_BAND.get_or_init(|| unsafe {
        let module = GetModuleHandleW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(module, s!("GetWindowBand"))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            GetWindowBandFn,
        >(proc))
    }))?;
    let mut band = 0u32;
    unsafe { (func)(hwnd, &mut band).as_bool().then_some(band) }
}

/// Caches whether the current foreground window requires pausing the Overlay,
/// re-querying elevation and Z-order band only when the foreground window changes.
struct ForegroundWatch {
    cached: Option<(isize, bool)>,
}

impl ForegroundWatch {
    fn new() -> Self {
        Self { cached: None }
    }

    fn should_pause(&mut self, self_elevated: bool, overlay_active: bool) -> bool {
        if !overlay_active {
            self.cached = None;
            return false;
        }
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_invalid() {
            self.cached = None;
            return false;
        }
        let raw = hwnd.0 as isize;
        if let Some((cached, paused)) = self.cached {
            if cached == raw {
                return paused;
            }
        }
        let elevated = unsafe {
            let mut process_id = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut process_id));
            process_is_elevated(process_id).unwrap_or(true)
        };
        let above_overlay = is_higher_zorder_band(window_band(hwnd));
        let paused = pause_input(ForegroundPauseInput {
            foreground_elevated: elevated,
            self_elevated,
            foreground_above_overlay: above_overlay,
        });
        self.cached = Some((raw, paused));
        paused
    }
}

/// Whether a process runs with an elevated token. `None` when the process
/// cannot be queried; callers treat that as elevated.
fn process_is_elevated(process_id: u32) -> Option<bool> {
    if process_id == 0 {
        return Some(false);
    }
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?;
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok();
        let _ = CloseHandle(process);
        if !opened {
            return None;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let queried = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok();
        let _ = CloseHandle(token);
        queried.then_some(elevation.TokenIsElevated != 0)
    }
}

/// Auto-reset Win32 event that wakes the render thread: every path that can
/// change what the Overlay draws signals it after publishing its change.
struct WakeEvent(HANDLE);

// A kernel event handle is usable from any thread.
unsafe impl Send for WakeEvent {}
unsafe impl Sync for WakeEvent {}

impl WakeEvent {
    fn create() -> Self {
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .expect("Failed to create the render wake event");
        Self(handle)
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }

    /// Blocks until signaled or `timeout_ms` elapses; true when signaled, so
    /// a caller can tell a wake from a timed-out wait.
    fn wait(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.0, timeout_ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for WakeEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct HookContext {
    state: Arc<OverlayState>,
    running: AtomicBool,
    dpi_dirty: AtomicBool,
    mouse_x: AtomicI32,
    mouse_y: AtomicI32,
    input_tx: Sender<InputEvent>,
    wake: WakeEvent,
}

static HOOK_STATE: OnceLock<Arc<HookContext>> = OnceLock::new();

// Win32/UI-thread facts stay statics here, not in the state modules.
static HOTKEY_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
static PRESENTATION_HOTKEY_REGISTERED: AtomicBool = AtomicBool::new(true);
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static INPUT_PAUSED: AtomicBool = AtomicBool::new(false);
static COMMON_CONTROLS: Once = Once::new();

impl HookContext {
    fn new(state: Arc<OverlayState>, input_tx: Sender<InputEvent>, initial_cursor: POINT) -> Self {
        Self {
            state,
            running: AtomicBool::new(true),
            dpi_dirty: AtomicBool::new(false),
            mouse_x: AtomicI32::new(initial_cursor.x),
            mouse_y: AtomicI32::new(initial_cursor.y),
            input_tx,
            wake: WakeEvent::create(),
        }
    }

    fn mouse_position(&self) -> (i32, i32) {
        (
            self.mouse_x.load(Ordering::Relaxed),
            self.mouse_y.load(Ordering::Relaxed),
        )
    }

    fn invalidate_dpi(&self) {
        self.dpi_dirty.store(true, Ordering::Release);
        self.wake();
    }

    fn take_dpi_dirty(&self) -> bool {
        self.dpi_dirty.swap(false, Ordering::AcqRel)
    }

    fn wake(&self) {
        self.wake.signal();
    }

    fn wait_for_wake(&self, timeout_ms: u32) -> bool {
        self.wake.wait(timeout_ms)
    }
}

fn sync_system_cursor(show_hand: bool) {
    if show_hand && cursor_hiding_enabled() {
        cursor::hide_system_cursors();
    } else {
        cursor::restore_system_cursors();
    }
}

fn cursor_hiding_enabled() -> bool {
    !cfg!(debug_assertions) || std::env::var_os("TAPTAP_NO_HIDE_CURSOR").is_none()
}

fn duplicate_launch_message() -> &'static str {
    "TapTap is already running."
}

/// A local timestamp for an error-log entry, e.g. `2026-12-13 10:04:05`.
fn log_timestamp() -> String {
    let time = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format_timestamp(
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
    )
}

fn format_timestamp(
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
) -> String {
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// Keep a record of a failure that the message box only summarizes.
fn log_failure(text: &str, detail: &str) {
    let entry = error_log::format_entry(&log_timestamp(), text, Some(detail));
    if let Err(error) = error_log::ErrorLog::default_log().append(&entry) {
        if cfg!(debug_assertions) {
            eprintln!("TapTap: could not write the error log: {error}");
        }
    }
}

/// Log a failure with its detail, echo it in debug builds, and return the
/// user-visible summary string.
fn record_failure(message: &str, detail: &str) -> String {
    log_failure(message, detail);
    if cfg!(debug_assertions) {
        eprintln!("TapTap: {message} ({detail})");
    }
    message.to_string()
}

const WM_APP_SETTINGCHANGE: u32 = WM_APP + WM_SETTINGCHANGE;
const WM_APP_THEMECHANGED: u32 = WM_APP + WM_THEMECHANGED;
const WM_APP_DWMCOLORIZATIONCOLORCHANGED: u32 = WM_APP + WM_DWMCOLORIZATIONCOLORCHANGED;

/// Whether a queued message should trigger a live Windows Theme and system
/// accent reload. Top-level window procedures receive these broadcasts via
/// `SendMessage` rather than the thread queue, so `settings_wnd_proc` forwards
/// them as `WM_APP + msg`.
fn is_theme_change_message(message: u32) -> bool {
    matches!(
        message,
        WM_SETTINGCHANGE
            | WM_THEMECHANGED
            | WM_DWMCOLORIZATIONCOLORCHANGED
            | WM_APP_SETTINGCHANGE
            | WM_APP_THEMECHANGED
            | WM_APP_DWMCOLORIZATIONCOLORCHANGED
    )
}

fn should_forward_overlay_theme_change(hwnd_raw: isize, overlay_raw: isize, msg: u32) -> bool {
    overlay_raw != 0
        && hwnd_raw == overlay_raw
        && matches!(
            msg,
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED
        )
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DPICHANGED {
        let _ = PostMessageW(hwnd, WM_APP + WM_DPICHANGED, wparam, LPARAM(0));
        return LRESULT(0);
    }
    if should_forward_overlay_theme_change(
        hwnd.0 as isize,
        OVERLAY_HWND.load(Ordering::Acquire),
        msg,
    ) {
        let _ = PostMessageW(hwnd, WM_APP + msg, WPARAM(0), LPARAM(0));
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn should_deliver_mouse_hook_event(overlay_active: bool, input_paused: bool) -> bool {
    overlay_active && !input_paused
}

fn should_suppress_mouse_click(
    has_click: bool,
    suppresses_clicks: bool,
    presentation_hotkey_registered: bool,
    input_paused: bool,
) -> bool {
    has_click && suppresses_clicks && presentation_hotkey_registered && !input_paused
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let Some(ctx) = HOOK_STATE.get() else {
            return CallNextHookEx(None, code, wparam, lparam);
        };
        let hook_struct = *(lparam.0 as *const MSLLHOOKSTRUCT);
        ctx.mouse_x.store(hook_struct.pt.x, Ordering::Relaxed);
        ctx.mouse_y.store(hook_struct.pt.y, Ordering::Relaxed);

        let msg = wparam.0 as u32;
        let animation = if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK {
            Some(InputEvent::LeftDown)
        } else if msg == WM_LBUTTONUP {
            Some(InputEvent::LeftUp)
        } else if msg == WM_RBUTTONDOWN || msg == WM_RBUTTONUP || msg == WM_RBUTTONDBLCLK {
            Some(InputEvent::RightEvent)
        } else {
            None
        };

        let active = ctx.state.active();
        let paused = INPUT_PAUSED.load(Ordering::Relaxed);
        if should_deliver_mouse_hook_event(active, paused) {
            if let Some(animation) = animation {
                let _ = ctx.input_tx.try_send(animation);
            }
            // Publish everything first, then wake: an auto-reset wait can consume
            // the wake before the event is queued if the order were reversed.
            ctx.wake();
        }

        if should_suppress_mouse_click(
            animation.is_some(),
            ctx.state.suppresses_clicks(),
            PRESENTATION_HOTKEY_REGISTERED.load(Ordering::SeqCst),
            paused,
        ) {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn register_hotkeys(map: HotkeyMap) -> Vec<String> {
    let mut failures = Vec::new();
    unsafe {
        for binding in HOTKEYS_REGISTRY {
            let id = HOTKEY_IDS[binding.hotkey.index()];
            let _ = UnregisterHotKey(None, id);
            let spec = map.spec(binding.hotkey);
            let mods = HOT_KEY_MODIFIERS(spec.mods.bits() | MOD_NOREPEAT.0);
            let failure = format!(
                "Could not register the Global Hotkey: {}.",
                binding.display_label(map)
            );
            match RegisterHotKey(None, id, mods, spec.vk) {
                Ok(()) => {
                    if binding.hotkey == Hotkey::TogglePresentation {
                        PRESENTATION_HOTKEY_REGISTERED.store(true, Ordering::SeqCst);
                    }
                }
                Err(error) => {
                    log_failure(&failure, &format!("{} {error:?}", format_hotkey_spec(spec)));
                    if binding.hotkey == Hotkey::TogglePresentation {
                        PRESENTATION_HOTKEY_REGISTERED.store(false, Ordering::SeqCst);
                    }
                    failures.push(failure);
                }
            }
        }
    }
    failures
}

const SYSTEM_WIN_EVENTS: [u32; 2] = [EVENT_SYSTEM_MENUPOPUPSTART, EVENT_SYSTEM_FOREGROUND];

/// Whether a system WinEvent should immediately re-assert topmost z-order
/// for the Overlay on the UI thread. Only low-frequency system menu-popup and
/// foreground events are handled — never `EVENT_OBJECT_*`.
fn should_reassert_topmost_on_win_event(
    event: u32,
    overlay_active: bool,
    input_paused: bool,
) -> bool {
    overlay_active && !input_paused && SYSTEM_WIN_EVENTS.contains(&event)
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    let Some(ctx) = HOOK_STATE.get() else {
        return;
    };
    let active = ctx.state.active();
    // Wake the render thread on foreground switches even while paused so
    // `ForegroundWatch` pauses/resumes immediately for keyboard-opened shell
    // windows (Start Menu, Task Manager) without waiting for the idle timeout.
    if event == EVENT_SYSTEM_FOREGROUND && active {
        ctx.wake();
    }
    let paused = INPUT_PAUSED.load(Ordering::Relaxed);
    if !should_reassert_topmost_on_win_event(event, active, paused) {
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND && is_higher_zorder_band(window_band(hwnd)) {
        return;
    }
    let raw = OVERLAY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        reassert_topmost(HWND(raw as *mut _));
    }
}

struct WinEventHookGuard(HWINEVENTHOOK);

impl Drop for WinEventHookGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWinEvent(self.0);
        }
    }
}

fn install_system_win_event_hooks() -> Vec<WinEventHookGuard> {
    let mut guards = Vec::with_capacity(SYSTEM_WIN_EVENTS.len());
    for event in SYSTEM_WIN_EVENTS {
        let hook = unsafe {
            SetWinEventHook(
                event,
                event,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            let _ = record_failure(
                "Could not install a system event hook.",
                &format!("SetWinEventHook(0x{event:04x}) returned null"),
            );
        } else {
            guards.push(WinEventHookGuard(hook));
        }
    }
    guards
}

struct HookGuard(HHOOK);

impl Drop for HookGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
    }
}

struct Win32Platform {
    hwnd: HWND,
    controls: TrayControls,
    msg: MSG,
    pending: VecDeque<Event>,
    state: Arc<OverlayState>,
    hook_ctx: Arc<HookContext>,
    input_rx: Receiver<InputEvent>,
    error_rx: Receiver<RenderFailure>,
    error_tx: Sender<RenderFailure>,
    startup_failures: Vec<String>,
    started: bool,
    status: Option<StatusWindow>,
    window_class: Option<(PCWSTR, HINSTANCE)>,
    settings_dialog: Option<SettingsDialog>,
    hook: Option<HookGuard>,
    win_event_hooks: Vec<WinEventHookGuard>,
    render_thread: Option<JoinHandle<()>>,
}

impl Win32Platform {
    fn new(
        hwnd: HWND,
        controls: TrayControls,
        initial_cursor: POINT,
        state: Arc<OverlayState>,
        status: Option<StatusWindow>,
        initial_failures: Vec<String>,
        window_class: Option<(PCWSTR, HINSTANCE)>,
    ) -> Self {
        let (input_tx, input_rx) = unbounded();
        let (error_tx, error_rx) = unbounded::<RenderFailure>();
        let hook_ctx = Arc::new(HookContext::new(state.clone(), input_tx, initial_cursor));
        let _ = HOOK_STATE.set(hook_ctx.clone());
        OVERLAY_HWND.store(hwnd.0 as isize, Ordering::Release);
        INPUT_PAUSED.store(false, Ordering::Relaxed);

        let pending = VecDeque::new();

        Self {
            hwnd,
            controls,
            msg: MSG::default(),
            pending,
            state,
            hook_ctx,
            input_rx,
            error_rx,
            error_tx,
            startup_failures: initial_failures,
            started: false,
            status,
            window_class,
            settings_dialog: None,
            hook: None,
            win_event_hooks: Vec::new(),
            render_thread: None,
        }
    }

    /// Pauses or resumes the Overlay while a more elevated foreground window
    /// is in front: the hook cannot see its input, so the pointer is given
    /// back instead of freezing the Hand with the cursors hidden.
    fn set_input_paused(&mut self, paused: bool) {
        if INPUT_PAUSED.swap(paused, Ordering::Relaxed) == paused {
            return;
        }
        let snapshot = self.state.snapshot();
        unsafe {
            if paused {
                cursor::restore_system_cursors();
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                if let Some(status) = &mut self.status {
                    status.hide();
                }
            } else if snapshot.active {
                sync_system_cursor(snapshot.show_hand);
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                if snapshot.presentation && PRESENTATION_HOTKEY_REGISTERED.load(Ordering::SeqCst) {
                    if let Some(status) = &mut self.status {
                        status.show();
                    }
                }
            }
        }
    }

    fn apply_theme(&mut self) {
        let mode = resolve_theme_mode();
        if let Some(dialog) = &self.settings_dialog {
            dialog.set_theme(mode);
        }
        if let Some(status) = &mut self.status {
            status.set_theme(mode);
        }
    }

    fn collect_pending(&mut self) {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if let Some(action) = menu_action(&event) {
                self.pending.push_back(Event::Menu(action));
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if tray_icon_opens_settings(&event) {
                self.pending.push_back(Event::OpenSettings);
            }
        }
        while let Ok(failure) = self.error_rx.try_recv() {
            log_failure(
                &failure.message,
                failure.detail.as_deref().unwrap_or(&failure.message),
            );
            self.pending.push_back(Event::RenderFailed(failure.message));
        }
    }
}

impl Platform for Win32Platform {
    fn next_event(&mut self) -> Option<Event> {
        if let Some(event) = self.pending.pop_front() {
            return Some(event);
        }

        loop {
            let status = unsafe { GetMessageW(&mut self.msg, None, 0, 0) };
            if status.0 == -1 {
                let error = unsafe { GetLastError() };
                log_failure(MESSAGE_LOOP_FAILED_MESSAGE, &format!("{error:?}"));
                return Some(Event::MessageLoopFailed);
            }
            if status.0 == 0 {
                return None;
            }

            if is_theme_change_message(self.msg.message) {
                self.apply_theme();
                continue;
            }

            if self.msg.message == WM_APP_PAUSE_INPUT {
                self.set_input_paused(true);
                continue;
            }

            if self.msg.message == WM_APP_RESUME_INPUT {
                self.set_input_paused(false);
                continue;
            }

            if self.msg.message == WM_APP_POINTER_MONITOR_CHANGED {
                if let Some(status) = &mut self.status {
                    if status.is_visible() {
                        status.dpi_changed();
                    }
                }
                continue;
            }

            if self.msg.message == WM_APP_OPEN_SETTINGS {
                self.collect_pending();
                return Some(Event::OpenSettings);
            }

            // A DPI change forwarded from `settings_wnd_proc` or `wnd_proc`:
            // Windows sends `WM_DPICHANGED` directly to the window procedure
            // rather than queuing it, so the wnd_proc stashes the rect (for
            // Settings) and posts `WM_APP + WM_DPICHANGED` to reach this loop.
            if self.msg.message == WM_APP + WM_DPICHANGED {
                let hwnd = self.msg.hwnd;
                if hwnd == self.hwnd {
                    self.hook_ctx.invalidate_dpi();
                    continue;
                }
                if let Some(dialog) = self.settings_dialog.as_mut() {
                    if hwnd == dialog.hwnd() {
                        if let Some((dpi, suggested)) = dialog.take_pending_dpi() {
                            dialog.relayout(dpi, suggested);
                            self.apply_theme();
                        }
                        continue;
                    }
                }
                if let Some(status) = &mut self.status {
                    if hwnd == status.hwnd() {
                        status.dpi_changed();
                        continue;
                    }
                }
            }

            if self.msg.message == WM_HOTKEY && !HOTKEY_CAPTURE_ACTIVE.load(Ordering::SeqCst) {
                if let Some(hotkey) = hotkey_from_id(self.msg.wParam.0 as i32) {
                    self.collect_pending();
                    return Some(Event::Hotkey(hotkey));
                }
            }

            if let Some(dialog) = self.settings_dialog.as_mut() {
                match dialog.handle_message(self.msg) {
                    SettingsMessage::Event(event) => {
                        self.collect_pending();
                        return Some(event);
                    }
                    SettingsMessage::Handled => continue,
                    SettingsMessage::Ignored => {}
                }
            }

            unsafe {
                let _ = TranslateMessage(&self.msg);
                DispatchMessageW(&self.msg);
            }

            self.collect_pending();
            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }
        }
    }

    fn emit(&mut self, effect: Effect) {
        match effect {
            Effect::RegisterHotkeys(map) => {
                let failures = register_hotkeys(map);
                if cfg!(debug_assertions) {
                    for failure in &failures {
                        eprintln!("TapTap: {failure}");
                    }
                }
                if self.started && !failures.is_empty() {
                    self.pending.push_back(Event::StartupFailed(failures));
                } else {
                    self.startup_failures.extend(failures);
                }
            }
            Effect::InstallMouseHook => unsafe {
                let instance = GetModuleHandleW(None).expect("Failed to get module handle");
                match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), instance, 0) {
                    Ok(hook) => self.hook = Some(HookGuard(hook)),
                    Err(error) => {
                        self.startup_failures.push(record_failure(
                            "Could not install the mouse hook.",
                            &format!("{error:?}"),
                        ));
                    }
                }
                self.win_event_hooks = install_system_win_event_hooks();
            },
            Effect::RemoveMouseHook => {
                self.hook = None;
                self.win_event_hooks.clear();
            }
            Effect::StartRenderThread => {
                let handle = spawn_render_thread(
                    self.hwnd.0 as isize,
                    self.input_rx.clone(),
                    self.error_tx.clone(),
                    self.hook_ctx.clone(),
                );
                self.render_thread = Some(handle);
                if !self.startup_failures.is_empty() {
                    let messages = std::mem::take(&mut self.startup_failures);
                    self.pending.push_back(Event::StartupFailed(messages));
                }
                self.started = true;
            }
            Effect::StopRenderThread => {
                self.hook_ctx.running.store(false, Ordering::SeqCst);
                // The render thread may be blocked on the wake event.
                self.hook_ctx.wake();
                if let Some(handle) = self.render_thread.take() {
                    let _ = handle.join();
                }
            }
            Effect::RestoreSystemCursors => cursor::restore_system_cursors(),
            Effect::PreviewChanged => {
                // A control is previewing a value; the final commit emits
                // StateChanged and syncs the tray and dialog.
                self.hook_ctx.wake();
            }
            Effect::StateChanged => {
                // Overlay State changed; let the render thread re-read it.
                self.hook_ctx.wake();
                let snapshot = self.state.snapshot();
                if snapshot.presentation && !PRESENTATION_HOTKEY_REGISTERED.load(Ordering::SeqCst) {
                    self.pending.push_back(Event::PresentationUnavailable);
                }
                self.controls.sync_all(snapshot);
                let input_paused = INPUT_PAUSED.load(Ordering::Relaxed);
                if !input_paused {
                    unsafe {
                        if snapshot.active {
                            sync_system_cursor(snapshot.show_hand);
                            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                        } else {
                            cursor::restore_system_cursors();
                            let _ = ShowWindow(self.hwnd, SW_HIDE);
                        }
                    }
                }
                if let Some(status) = &mut self.status {
                    status.set_hotkeys(snapshot.hotkeys);
                    if input_paused {
                        status.hide();
                    } else if snapshot.active
                        && snapshot.presentation
                        && PRESENTATION_HOTKEY_REGISTERED.load(Ordering::SeqCst)
                    {
                        status.show();
                    } else {
                        status.hide();
                    }
                }
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.refresh(self.state.settings());
                }
            }
            Effect::PostQuit => unsafe {
                PostQuitMessage(0);
            },
            Effect::Notify { kind, text } => notify_user(kind, &text),
            Effect::PreviewClickSound(preset) => {
                let _ = self
                    .hook_ctx
                    .input_tx
                    .send(InputEvent::PreviewClickSound(preset));
                self.hook_ctx.wake();
            }
            Effect::PreviewImpact(effect, intensity) => {
                let _ = self
                    .hook_ctx
                    .input_tx
                    .send(InputEvent::PreviewImpact(effect, intensity));
                self.hook_ctx.wake();
            }
            Effect::OpenSettings => {
                let Some((class_name, instance)) = self.window_class else {
                    return;
                };
                if self.settings_dialog.is_none() {
                    match SettingsDialog::new(class_name, instance, self.state.settings()) {
                        Ok(dialog) => self.settings_dialog = Some(dialog),
                        Err(error) => {
                            self.pending
                                .push_back(Event::StartupFailed(vec![record_failure(
                                    "Could not open Settings.",
                                    &error,
                                )]));
                            return;
                        }
                    }
                }
                self.apply_theme();
                let settings = self.state.settings();
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.reset(settings);
                    dialog.show();
                }
            }
            Effect::LoadSettings => match Settings::load() {
                Ok(settings) => self.pending.push_back(Event::SettingsLoaded(settings)),
                Err(error) => {
                    self.pending
                        .push_back(Event::SettingsLoadFailed(record_failure(
                            "Could not read the settings file.",
                            &error,
                        )));
                }
            },
            Effect::SaveSettings(settings) => {
                if let Err(error) = settings.save() {
                    self.pending
                        .push_back(Event::SettingsSaveFailed(record_failure(
                            "Could not save the settings file.",
                            &error,
                        )));
                }
            }
        }
    }
}

pub(crate) const SINGLE_INSTANCE_MUTEX: &str = "Local\\TapTap_SingleInstance_Mutex";
const OVERLAY_WINDOW_CLASS: PCWSTR = w!("TapTapOverlayWindowClass");
const OVERLAY_WINDOW_TITLE: PCWSTR = w!("TapTapOverlay");

/// Signals the already-running TapTap instance to open and focus Settings.
/// Returns `false` only if the existing overlay window cannot be found yet.
fn signal_existing_instance_to_open_settings() -> bool {
    unsafe {
        let Ok(existing) = FindWindowW(OVERLAY_WINDOW_CLASS, OVERLAY_WINDOW_TITLE) else {
            return false;
        };
        if existing.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(existing, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        PostMessageW(existing, WM_APP_OPEN_SETTINGS, WPARAM(0), LPARAM(0)).is_ok()
    }
}

fn main() {
    if let Some(name) = cursor::watchdog_name_from_args() {
        cursor::run_watchdog(&name);
        return;
    }

    let _instance_mutex = unsafe {
        let name = wide_text(SINGLE_INSTANCE_MUTEX);
        let mutex = CreateMutexW(None, true, PCWSTR(name.as_ptr()))
            .expect("Failed to create single-instance mutex");

        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(mutex);
            if !signal_existing_instance_to_open_settings() {
                notify_user(NotifyKind::Info, duplicate_launch_message());
            }
            return;
        }
        mutex
    };

    let _cursor_watchdog = cursor::spawn_watchdog();

    cursor::install_failsafes();

    let mut init_pt = POINT { x: 500, y: 500 };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_ok() {
            init_pt = cursor;
        }
    }

    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let class_name: PCWSTR = OVERLAY_WINDOW_CLASS;

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let settings_class: PCWSTR = w!("TapTapSettingsWindowClass");
        let load_app_icon = |cx_metric, cy_metric| {
            LoadImageW(
                instance,
                PCWSTR(std::ptr::without_provenance(1)),
                IMAGE_ICON,
                GetSystemMetrics(cx_metric),
                GetSystemMetrics(cy_metric),
                LR_SHARED,
            )
            .ok()
            .map(|handle| HICON(handle.0))
            .unwrap_or_default()
        };
        let settings_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: instance,
            hIcon: load_app_icon(SM_CXICON, SM_CYICON),
            hIconSm: load_app_icon(SM_CXSMICON, SM_CYSMICON),
            lpszClassName: settings_class,
            ..Default::default()
        };
        RegisterClassExW(&settings_wc);

        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;

        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            OVERLAY_WINDOW_TITLE,
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            CANVAS_SIZE as i32,
            CANVAS_SIZE as i32,
            None,
            None,
            instance,
            None,
        )
        .expect("Failed to create overlay window");

        init_preferred_app_mode();
        let controls = create_tray_icon();
        let state = Arc::new(OverlayState::new());
        let mut initial_failures = Vec::new();
        let status = match StatusWindow::new(class_name, instance, state.settings().hotkeys) {
            Ok(status) => Some(status),
            Err(error) => {
                initial_failures.push(record_failure(
                    "Could not create the Presentation status window.",
                    &error,
                ));
                None
            }
        };
        let mut platform = Win32Platform::new(
            hwnd,
            controls,
            init_pt,
            state.clone(),
            status,
            initial_failures,
            Some((settings_class, instance)),
        );
        let mut app = App::new(state);
        platform.apply_theme();

        app.handle(Event::Start, &mut platform);
        app.run(&mut platform);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::HOTKEYS;
    use crate::settings::{hotkey_fields, HotkeySpec, MOD_ALT, MOD_CONTROL};

    #[test]
    fn higher_zorder_band_distinguishes_shell_bands_from_desktop() {
        assert!(!is_higher_zorder_band(None));
        assert!(!is_higher_zorder_band(Some(0)));
        assert!(!is_higher_zorder_band(Some(ZBID_DESKTOP)));
        for shell_band in [3, 4, 6, 12, 16] {
            assert!(
                is_higher_zorder_band(Some(shell_band)),
                "band {shell_band} sits above ZBID_DESKTOP"
            );
        }
    }

    #[test]
    fn a_more_elevated_or_higher_band_foreground_pauses_the_overlay() {
        assert!(pause_input(ForegroundPauseInput {
            foreground_elevated: true,
            self_elevated: false,
            foreground_above_overlay: false,
        }));
        assert!(
            !pause_input(ForegroundPauseInput {
                foreground_elevated: true,
                self_elevated: true,
                foreground_above_overlay: false,
            }),
            "we are elevated too"
        );
        assert!(!pause_input(ForegroundPauseInput {
            foreground_elevated: false,
            self_elevated: false,
            foreground_above_overlay: false,
        }));
        assert!(!pause_input(ForegroundPauseInput {
            foreground_elevated: false,
            self_elevated: true,
            foreground_above_overlay: false,
        }));
        assert!(
            pause_input(ForegroundPauseInput {
                foreground_elevated: false,
                self_elevated: false,
                foreground_above_overlay: true,
            }),
            "higher Z-order band (e.g. Start Menu) hides the Overlay"
        );
        assert!(
            pause_input(ForegroundPauseInput {
                foreground_elevated: false,
                self_elevated: true,
                foreground_above_overlay: true,
            }),
            "higher Z-order band still sits above an elevated non-uiAccess Overlay"
        );
    }

    #[test]
    fn the_system_idle_process_counts_as_not_elevated() {
        assert_eq!(process_is_elevated(0), Some(false));
    }

    #[test]
    fn duplicate_launch_message_names_the_running_instance() {
        assert!(duplicate_launch_message().contains("already running"));
    }

    #[test]
    fn win_event_topmost_reassert_fires_only_for_menu_and_foreground_when_active() {
        assert!(should_reassert_topmost_on_win_event(
            EVENT_SYSTEM_MENUPOPUPSTART,
            true,
            false
        ));
        assert!(should_reassert_topmost_on_win_event(
            EVENT_SYSTEM_FOREGROUND,
            true,
            false
        ));
        assert!(!should_reassert_topmost_on_win_event(
            EVENT_OBJECT_SHOW,
            true,
            false
        ));
        assert!(!should_reassert_topmost_on_win_event(
            EVENT_SYSTEM_MENUPOPUPEND,
            true,
            false
        ));
        assert!(!should_reassert_topmost_on_win_event(
            EVENT_SYSTEM_MENUPOPUPSTART,
            false,
            false
        ));
        assert!(!should_reassert_topmost_on_win_event(
            EVENT_SYSTEM_MENUPOPUPSTART,
            true,
            true
        ));
        assert!(!should_reassert_topmost_on_win_event(
            EVENT_SYSTEM_FOREGROUND,
            true,
            true
        ));
    }

    #[test]
    fn theme_change_messages_include_forwarded_window_proc_messages() {
        for msg in [
            WM_SETTINGCHANGE,
            WM_THEMECHANGED,
            WM_DWMCOLORIZATIONCOLORCHANGED,
        ] {
            assert!(is_theme_change_message(msg), "raw msg {msg} should match");
            assert!(
                is_theme_change_message(WM_APP + msg),
                "forwarded WM_APP+{msg} should match"
            );
        }
        assert!(!is_theme_change_message(WM_APP_PAUSE_INPUT));
        assert!(!is_theme_change_message(WM_APP + WM_DPICHANGED));
        assert!(!is_theme_change_message(WM_COMMAND));

        // Only the overlay window forwards top-level theme broadcasts in wnd_proc.
        assert!(should_forward_overlay_theme_change(
            100,
            100,
            WM_SETTINGCHANGE
        ));
        assert!(should_forward_overlay_theme_change(
            100,
            100,
            WM_THEMECHANGED
        ));
        assert!(should_forward_overlay_theme_change(
            100,
            100,
            WM_DWMCOLORIZATIONCOLORCHANGED
        ));
        assert!(!should_forward_overlay_theme_change(
            200,
            100,
            WM_SETTINGCHANGE
        ));
        assert!(!should_forward_overlay_theme_change(0, 0, WM_SETTINGCHANGE));
        assert!(!should_forward_overlay_theme_change(
            100,
            100,
            WM_DPICHANGED
        ));
    }

    #[test]
    fn mouse_hook_skips_delivery_and_suppression_when_inactive_or_paused() {
        assert!(should_deliver_mouse_hook_event(true, false));
        assert!(!should_deliver_mouse_hook_event(false, false));
        assert!(!should_deliver_mouse_hook_event(true, true));
        assert!(!should_deliver_mouse_hook_event(false, true));

        assert!(should_suppress_mouse_click(true, true, true, false));
        assert!(!should_suppress_mouse_click(true, true, true, true));
        assert!(!should_suppress_mouse_click(true, true, false, false));
        assert!(!should_suppress_mouse_click(true, false, true, false));
        assert!(!should_suppress_mouse_click(false, true, true, false));
    }

    #[test]
    fn error_log_timestamps_are_fixed_width() {
        assert_eq!(
            format_timestamp(2026, 12, 13, 10, 4, 5),
            "2026-12-13 10:04:05"
        );
        assert_eq!(format_timestamp(1, 1, 1, 0, 0, 0), "0001-01-01 00:00:00");
    }

    #[test]
    fn hotkey_tables_stay_parallel() {
        let defaults = HotkeyMap::default();
        assert_eq!(HOTKEYS.len(), HOTKEYS_REGISTRY.len());
        assert_eq!(HOTKEYS.len(), HOTKEY_IDS.len());
        assert_eq!(HOTKEYS.len(), defaults.specs.len());

        for (index, binding) in HOTKEYS_REGISTRY.iter().enumerate() {
            assert_eq!(binding.hotkey, HOTKEYS[index]);
            assert!(binding.id > 0);
            assert!(
                HOTKEY_IDS.iter().filter(|&&id| id == binding.id).count() == 1,
                "duplicate hotkey id {}",
                binding.id
            );
            assert_eq!(binding.label.matches("{}").count(), 1);
            assert!(!binding.plain_label().contains("{}"));
            assert_eq!(binding.menu_label.matches("{}").count(), 1);
            let label = binding.display_label(defaults);
            assert!(!label.contains("{}"));
            assert!(label.contains("+"));
        }

        assert_eq!(
            defaults.specs.map(|spec| spec.vk),
            [0x4D, 0x50, 0x48, 0x51, 0xBB, 0xBD]
        );
        assert!(defaults.specs.iter().all(|spec| spec.mods.bits() == 6));

        // Every registry row reaches the settings file: its key is written and
        // its value reads back for that action.
        let mut keys: Vec<&str> = hotkey_fields().map(|(key, _)| key).collect();
        assert_eq!(keys.len(), HOTKEYS.len());
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), HOTKEYS.len(), "duplicate hotkey field key");
        for (index, binding) in HOTKEYS_REGISTRY.iter().enumerate() {
            let spec = HotkeySpec::new(MOD_CONTROL | MOD_ALT, 0x41);
            let mut hotkeys = HotkeyMap::default();
            hotkeys.replace(binding.hotkey, spec);
            let text = Settings {
                hotkeys,
                ..Default::default()
            }
            .serialize();
            assert_eq!(hotkeys.spec(binding.hotkey), spec);
            assert_eq!(defaults.specs[index], binding.default);
            assert!(
                text.lines()
                    .any(|line| line == format!("{}=3:65", binding.file_key)),
                "{} is not written for {:?}",
                binding.file_key,
                binding.hotkey
            );
            assert_eq!(
                Settings::parse(&text).hotkeys.spec(binding.hotkey),
                spec,
                "{} does not read back for {:?}",
                binding.file_key,
                binding.hotkey
            );
        }
    }

    #[test]
    fn user_visible_strings_follow_glossary_terminology() {
        const AVOIDED: &[&str] = &[
            "poke",
            "shortcut",
            "keybinding",
            "glove",
            "avatar",
            "native cursor",
            "os cursor",
            "real cursor",
            "click-blocking",
            "pointing mode",
            "combo meter",
            "streak",
            "audio preset",
            "sound effect",
            "cookie hand",
            "holiday hand",
            "chime",
            "sleigh bell",
            "skin",
            "costume",
            "zoom",
        ];

        let mut strings: Vec<(&str, String)> = Vec::new();
        for section in settings_dialog::CARD_SECTIONS {
            strings.push(("CARD_SECTIONS", section.title.to_string()));
        }
        for spec in settings_dialog::settings_control_specs() {
            if !spec.text.is_empty() {
                strings.push(("settings_control_specs", spec.text));
            }
            if let Some(tip) = settings_dialog::control_tooltip_text(spec.id) {
                strings.push(("control_tooltip_text", tip.to_string()));
            }
        }
        for label in tray::menu_labels() {
            strings.push(("tray::menu_labels", label));
        }
        for state in [
            overlay_state::OverlayStateSnapshot::default(),
            overlay_state::OverlayStateSnapshot {
                active: false,
                ..Default::default()
            },
            overlay_state::OverlayStateSnapshot {
                presentation: true,
                ..Default::default()
            },
            overlay_state::OverlayStateSnapshot {
                show_hand: false,
                volume: 0,
                ..Default::default()
            },
        ] {
            strings.push((
                "tray::format_tray_tooltip",
                tray::format_tray_tooltip(state),
            ));
        }
        for style in hand_art::HAND_STYLES {
            strings.push(("HAND_STYLES", style.label.to_string()));
        }
        for effect in tap_effect::TAP_EFFECTS {
            strings.push(("TAP_EFFECTS", effect.label.to_string()));
        }
        for sound in settings::CLICK_SOUNDS {
            strings.push(("CLICK_SOUNDS", sound.label.to_string()));
        }

        for (source, text) in &strings {
            let lower = text.to_ascii_lowercase();
            for term in AVOIDED {
                assert!(
                    !lower.contains(term),
                    "{source} string '{text}' contains GLOSSARY.md avoided term '{term}'"
                );
            }
            if lower.contains("hotkey") {
                assert!(
                    lower.contains("global hotkey"),
                    "{source} string '{text}' mentions 'hotkey' without 'Global Hotkey'"
                );
            }
        }
    }
}
