#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod cursor;
mod error_log;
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
mod tray;

use app::App;
use crossbeam_channel::{unbounded, Receiver, Sender};
use hand_art::HandStyle;
use muda::MenuEvent;
use overlay_state::OverlayState;
use physics_render::CANVAS_SIZE;
use platform::{
    Effect, Event, Hotkey, HotkeyBinding, NotifyKind, Platform, HOTKEYS_REGISTRY, HOTKEY_IDS,
};
use render_loop::{spawn_render_thread, WM_APP_PAUSE_INPUT, WM_APP_RESUME_INPUT};
use settings::{format_hotkey_spec, HotkeyMap, Settings, SoundPreset, CLICK_SOUNDS};
use settings_dialog::{
    resize_combo_dropdown, settings_intent, settings_wnd_proc, slider_previews, CaptureKey,
    SettingsDialog, SettingsIntent, SettingsMessage, ID_CLOSE, ID_EFFECT_COMBO,
    ID_RESTORE_DEFAULTS, ID_SIZE_LABEL, ID_SOUND_COMBO, ID_STYLE_COMBO,
};
use status_window::StatusWindow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::thread::JoinHandle;
use tap_effect::{TapEffect, TAP_EFFECTS};
use tray::{create_tray_icon, hotkey_binding, hotkey_from_wparam, menu_action, TrayControls};
use windows::core::{s, w, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, POINT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    GetSysColor, COLOR_BTNFACE, COLOR_BTNTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenProcess, OpenProcessToken, SetEvent, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT, VK_ESCAPE,
    VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy)]
enum InputEvent {
    LeftDown,
    LeftUp,
    RightEvent,
    PreviewClickSound(SoundPreset),
}

/// Whether the Overlay must pause: input is going to a window more elevated
/// than this process, where Windows does not deliver low-level hook events.
fn pause_input(foreground_elevated: bool, self_elevated: bool) -> bool {
    foreground_elevated && !self_elevated
}

/// Caches the elevation of the current foreground window, re-querying its
/// token only when the foreground window changes.
struct ForegroundWatch {
    cached: Option<(isize, bool)>,
}

impl ForegroundWatch {
    fn new() -> Self {
        Self { cached: None }
    }

    fn should_pause(&mut self, self_elevated: bool) -> bool {
        pause_input(self.foreground_elevated(), self_elevated)
    }

    fn foreground_elevated(&mut self) -> bool {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_invalid() {
            return false;
        }
        let raw = hwnd.0 as isize;
        if let Some((cached, elevated)) = self.cached {
            if cached == raw {
                return elevated;
            }
        }
        let elevated = unsafe {
            let mut process_id = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut process_id));
            process_is_elevated(process_id).unwrap_or(true)
        };
        self.cached = Some((raw, elevated));
        elevated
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
    mouse_x: AtomicI32,
    mouse_y: AtomicI32,
    input_tx: Sender<InputEvent>,
    wake: WakeEvent,
}

static HOOK_STATE: OnceLock<Arc<HookContext>> = OnceLock::new();

// Win32/UI-thread facts stay statics here, not in the state modules.
static HOTKEY_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
static PRESENTATION_HOTKEY_REGISTERED: AtomicBool = AtomicBool::new(true);
static COMMON_CONTROLS: Once = Once::new();

/// A `WM_DPICHANGED` re-posted to the UI thread, where the dialog lives.
struct DpiMessage {
    dpi: f32,
    suggested: RECT,
}

impl HookContext {
    fn new(state: Arc<OverlayState>, input_tx: Sender<InputEvent>, initial_cursor: POINT) -> Self {
        Self {
            state,
            running: AtomicBool::new(true),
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

    fn wake(&self) {
        self.wake.signal();
    }

    fn wait_for_wake(&self, timeout_ms: u32) -> bool {
        self.wake.wait(timeout_ms)
    }
}

impl HotkeyBinding {
    fn display_label(&self, map: HotkeyMap) -> String {
        fill_hotkey_template(self.label, map, self.hotkey)
    }

    fn plain_label(&self) -> &str {
        self.label.trim_end_matches(" ({})")
    }

    fn display_menu_label(&self, map: HotkeyMap) -> String {
        fill_hotkey_template(self.menu_label, map, self.hotkey)
    }
}

fn fill_hotkey_template(template: &str, map: HotkeyMap, hotkey: Hotkey) -> String {
    template.replacen("{}", &format_hotkey_spec(map.spec(hotkey)), 1)
}

fn conflict_warning_text(map: HotkeyMap, other: Hotkey) -> String {
    let label = hotkey_binding(other).display_label(map);
    format!("Already assigned to {label}. Choose another combination.")
}

fn cursor_hiding_enabled() -> bool {
    !cfg!(debug_assertions) || std::env::var_os("TAPTAP_NO_HIDE_CURSOR").is_none()
}

fn colorref_to_rgb(color: u32) -> (u8, u8, u8) {
    (
        (color & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        ((color >> 16) & 0xFF) as u8,
    )
}

fn rgb_to_colorref(rgb: (u8, u8, u8)) -> COLORREF {
    COLORREF((rgb.0 as u32) | ((rgb.1 as u32) << 8) | ((rgb.2 as u32) << 16))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThemeMode {
    Light,
    Dark,
    HighContrast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ThemePalette {
    window_bg: (u8, u8, u8),
    text_fg: (u8, u8, u8),
    warning_fg: (u8, u8, u8),
    pill_bg: (u8, u8, u8, u8),
    pill_border: (u8, u8, u8, u8),
    pill_text: (u8, u8, u8),
}

fn palette_for_mode(
    mode: ThemeMode,
    sys_window: (u8, u8, u8),
    sys_window_text: (u8, u8, u8),
    sys_btn_face: (u8, u8, u8),
    sys_btn_text: (u8, u8, u8),
) -> ThemePalette {
    match mode {
        ThemeMode::Light => ThemePalette {
            window_bg: (243, 243, 243),
            text_fg: (27, 27, 27),
            warning_fg: (196, 43, 28),
            pill_bg: (249, 249, 249, 235),
            pill_border: (0, 0, 0, 28),
            pill_text: (27, 27, 27),
        },
        ThemeMode::Dark => ThemePalette {
            window_bg: (32, 32, 32),
            text_fg: (255, 255, 255),
            warning_fg: (255, 153, 164),
            pill_bg: (44, 44, 44, 230),
            pill_border: (255, 255, 255, 36),
            pill_text: (245, 245, 245),
        },
        ThemeMode::HighContrast => ThemePalette {
            window_bg: sys_window,
            text_fg: sys_window_text,
            warning_fg: sys_window_text,
            pill_bg: (sys_btn_face.0, sys_btn_face.1, sys_btn_face.2, 235),
            pill_border: (sys_btn_text.0, sys_btn_text.1, sys_btn_text.2, 255),
            pill_text: sys_btn_text,
        },
    }
}

fn active_palette(mode: ThemeMode) -> ThemePalette {
    unsafe {
        palette_for_mode(
            mode,
            colorref_to_rgb(GetSysColor(COLOR_WINDOW)),
            colorref_to_rgb(GetSysColor(COLOR_WINDOWTEXT)),
            colorref_to_rgb(GetSysColor(COLOR_BTNFACE)),
            colorref_to_rgb(GetSysColor(COLOR_BTNTEXT)),
        )
    }
}

type ShouldAppsUseDarkMode = unsafe extern "system" fn() -> i32;
type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
type AllowDarkModeForWindow = unsafe extern "system" fn(HWND, i32) -> i32;
type SetWindowThemeFn = unsafe extern "system" fn(HWND, PCWSTR, PCWSTR) -> i32;

fn uxtheme_proc<T>(ordinal: usize) -> Option<T> {
    uxtheme_proc_named(PCSTR(ordinal as *const u8))
}

fn uxtheme_proc_named<T>(name: PCSTR) -> Option<T> {
    unsafe {
        let library = LoadLibraryW(w!("uxtheme.dll")).ok()?;
        let address = GetProcAddress(library, name)?;
        Some(std::mem::transmute_copy::<
            unsafe extern "system" fn() -> isize,
            T,
        >(&address))
    }
}

fn init_preferred_app_mode() {
    static PREFERRED: OnceLock<Option<SetPreferredAppMode>> = OnceLock::new();
    static PREFERRED_SET: Once = Once::new();
    PREFERRED_SET.call_once(|| {
        if let Some(preferred) = PREFERRED.get_or_init(|| uxtheme_proc(135)) {
            unsafe {
                preferred(1);
            }
        }
    });
}

#[repr(C)]
struct HighContrastW {
    cb_size: u32,
    dw_flags: u32,
    lpsz_default_scheme: PWSTR,
}

fn is_high_contrast() -> bool {
    const HCF_HIGHCONTRASTON: u32 = 0x0000_0001;
    let mut hc = HighContrastW {
        cb_size: std::mem::size_of::<HighContrastW>() as u32,
        dw_flags: 0,
        lpsz_default_scheme: PWSTR::null(),
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cb_size,
            Some(&mut hc as *mut HighContrastW as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && (hc.dw_flags & HCF_HIGHCONTRASTON) != 0
    }
}

fn apps_use_dark_mode() -> bool {
    static QUERY: OnceLock<Option<ShouldAppsUseDarkMode>> = OnceLock::new();
    QUERY
        .get_or_init(|| uxtheme_proc(132))
        .map(|query| unsafe { query() != 0 })
        .unwrap_or(false)
}

fn resolve_theme_mode() -> ThemeMode {
    if is_high_contrast() {
        ThemeMode::HighContrast
    } else if apps_use_dark_mode() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

fn allow_dark_mode(hwnd: HWND, dark: bool) {
    static ALLOW: OnceLock<Option<AllowDarkModeForWindow>> = OnceLock::new();
    init_preferred_app_mode();
    if let Some(allow) = ALLOW.get_or_init(|| uxtheme_proc(133)) {
        unsafe {
            allow(hwnd, dark as i32);
        }
    }
}

fn set_window_theme(hwnd: HWND, subapp: &str, subid: Option<&str>) {
    static SET_THEME: OnceLock<Option<SetWindowThemeFn>> = OnceLock::new();
    let Some(set_theme) = SET_THEME.get_or_init(|| uxtheme_proc_named(s!("SetWindowTheme"))) else {
        return;
    };
    let wide_app = wide_text(subapp);
    let wide_id = subid.map(wide_text);
    let id_ptr = wide_id
        .as_ref()
        .map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr()));
    unsafe {
        let _ = set_theme(hwnd, PCWSTR(wide_app.as_ptr()), id_ptr);
    }
}

fn set_title_bar_theme(hwnd: HWND, dark: bool) {
    let value: i32 = dark as i32;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

fn notify_caption(kind: NotifyKind) -> &'static str {
    match kind {
        NotifyKind::Failure => "TapTap - Error",
        NotifyKind::Info => "TapTap",
    }
}

fn notify_user(kind: NotifyKind, text: &str) {
    if cfg!(debug_assertions) && kind == NotifyKind::Failure {
        eprintln!("TapTap: {text}");
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let caption: Vec<u16> = notify_caption(kind)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let style = match kind {
        NotifyKind::Failure => MB_OK | MB_ICONERROR,
        NotifyKind::Info => MB_OK | MB_ICONINFORMATION,
    };
    unsafe {
        let _ = MessageBoxW(None, PCWSTR(wide.as_ptr()), PCWSTR(caption.as_ptr()), style);
    }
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
    if let Err(error) = error_log::append(&error_log::path(), &entry, error_log::MAX_LOG_BYTES) {
        if cfg!(debug_assertions) {
            eprintln!("TapTap: could not write the error log: {error}");
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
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

        if let Some(animation) = animation {
            if ctx.state.active() {
                let _ = ctx.input_tx.try_send(animation);
            }
        }

        // Publish everything first, then wake: an auto-reset wait can consume
        // the wake before the event is queued if the order were reversed.
        ctx.wake();

        if animation.is_some()
            && ctx.state.suppresses_clicks()
            && PRESENTATION_HOTKEY_REGISTERED.load(Ordering::SeqCst)
        {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn wide_text(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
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
                "Could not register the shortcut: {}.",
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
    error_rx: Receiver<String>,
    error_tx: Sender<String>,
    startup_failures: Vec<String>,
    started: bool,
    input_paused: bool,
    status: Option<StatusWindow>,
    window_class: Option<(PCWSTR, HINSTANCE)>,
    settings_dialog: Option<SettingsDialog>,
    hook: Option<HookGuard>,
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
        let (error_tx, error_rx) = unbounded::<String>();
        let hook_ctx = Arc::new(HookContext::new(state.clone(), input_tx, initial_cursor));
        let _ = HOOK_STATE.set(hook_ctx.clone());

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
            input_paused: false,
            status,
            window_class,
            settings_dialog: None,
            hook: None,
            render_thread: None,
        }
    }

    fn handle_settings_message(&mut self) -> SettingsMessage {
        let Some(dialog) = self.settings_dialog.as_mut() else {
            return SettingsMessage::Ignored;
        };
        let raw = self.msg;
        let msg = if raw.message > WM_APP && raw.message < WM_APP + 0x1000 {
            MSG {
                message: raw.message - WM_APP,
                ..raw
            }
        } else {
            raw
        };

        if msg.message == WM_COMMAND && msg.hwnd == dialog.hwnd {
            let id = msg.wParam.0 & 0xFFFF;
            let notification = (msg.wParam.0 >> 16) & 0xFFFF;
            match settings_intent(id, notification) {
                SettingsIntent::Close => {
                    return SettingsMessage::Event(dialog.commit_and_close());
                }
                SettingsIntent::RestoreDefaults => {
                    return SettingsMessage::Event(dialog.restore_defaults())
                }
                SettingsIntent::ResizeDropdown(id) => {
                    let combo = match id {
                        ID_STYLE_COMBO => dialog.style_combo,
                        ID_SOUND_COMBO => dialog.sound_combo,
                        ID_EFFECT_COMBO => dialog.effect_combo,
                        _ => unreachable!("ResizeDropdown only targets combo boxes"),
                    };
                    resize_combo_dropdown(combo);
                    return SettingsMessage::Handled;
                }
                SettingsIntent::ReadControls => {
                    return SettingsMessage::Event(dialog.read_controls())
                }
                SettingsIntent::CommitEdit(id) => {
                    let target = if id == ID_SIZE_LABEL {
                        dialog.size_label
                    } else {
                        dialog.volume_label
                    };
                    return match dialog.commit_percentage_edit(target) {
                        Some(event) => SettingsMessage::Event(event),
                        None => SettingsMessage::Handled,
                    };
                }
                SettingsIntent::StartCapture(id) => {
                    dialog.start_capture(id);
                    return SettingsMessage::Handled;
                }
                SettingsIntent::CancelCapture => {
                    if dialog.capturing.is_some() {
                        dialog.cancel_capture();
                    }
                    return SettingsMessage::Handled;
                }
                SettingsIntent::Ignore => {}
            }
        }

        if msg.message == WM_HSCROLL && msg.hwnd == dialog.hwnd {
            // Trackbars send one WM_HSCROLL per position while a thumb moves:
            // preview while dragging, persist on release or a discrete step.
            let event = dialog.read_controls();
            return if slider_previews(msg.wParam.0) {
                match event {
                    Event::SettingsChanged(settings) => {
                        SettingsMessage::Event(Event::SettingsPreview(settings))
                    }
                    other => SettingsMessage::Event(other),
                }
            } else {
                SettingsMessage::Event(event)
            };
        }

        if msg.message == WM_ACTIVATE
            && msg.hwnd == dialog.hwnd
            && (msg.wParam.0 & 0xFFFF) == 0
            && dialog.capturing.is_some()
        {
            dialog.cancel_capture();
            return SettingsMessage::Handled;
        }

        if msg.message == WM_CLOSE && msg.hwnd == dialog.hwnd {
            return SettingsMessage::Event(dialog.commit_and_close());
        }

        if msg.message == WM_DPICHANGED && msg.hwnd == dialog.hwnd {
            // wparam: new DPI in both words; lparam: the suggested window rect.
            let suggested = unsafe { *(msg.lParam.0 as *const RECT) };
            let dpi_message = Box::new(DpiMessage {
                dpi: settings_dialog::dpi_from_wparam(msg.wParam),
                suggested,
            });
            let pointer = Box::into_raw(dpi_message);
            unsafe {
                let _ = PostMessageW(
                    msg.hwnd,
                    WM_APP + WM_DPICHANGED,
                    WPARAM(pointer as usize),
                    LPARAM(0),
                );
            }
            return SettingsMessage::Handled;
        }

        if msg.message == WM_APP + WM_DPICHANGED && msg.hwnd == dialog.hwnd {
            let dpi_message = unsafe { Box::from_raw(msg.wParam.0 as *mut DpiMessage) };
            dialog.relayout(dpi_message.dpi, dpi_message.suggested);
            return SettingsMessage::Handled;
        }

        if msg.message == WM_KEYDOWN
            && (msg.hwnd == dialog.size_label || msg.hwnd == dialog.volume_label)
        {
            let vk = msg.wParam.0 as u32;
            if vk == VK_RETURN.0 as u32 {
                return match dialog.commit_percentage_edit(msg.hwnd) {
                    Some(event) => SettingsMessage::Event(event),
                    None => SettingsMessage::Handled,
                };
            }
            if vk == VK_ESCAPE.0 as u32 {
                dialog.sync_controls();
                return SettingsMessage::Handled;
            }
        }

        if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
            && dialog.capturing.is_some()
            && dialog
                .hotkey_items
                .iter()
                .any(|(_, hwnd)| *hwnd == msg.hwnd)
        {
            let vk = msg.wParam.0 as u32;
            if vk == VK_ESCAPE.0 as u32 || vk == VK_TAB.0 as u32 {
                let is_tab = vk == VK_TAB.0 as u32;
                dialog.cancel_capture();
                return if is_tab {
                    SettingsMessage::Ignored
                } else {
                    SettingsMessage::Handled
                };
            }
            if dialog.track_capture_key(CaptureKey::Down(vk)) {
                return SettingsMessage::Handled;
            }
            return match dialog.finish_capture(vk) {
                Some(event) => SettingsMessage::Event(event),
                None => SettingsMessage::Handled,
            };
        }

        if matches!(msg.message, WM_KEYUP | WM_SYSKEYUP)
            && dialog.capturing.is_some()
            && dialog
                .hotkey_items
                .iter()
                .any(|(_, hwnd)| *hwnd == msg.hwnd)
            && dialog.track_capture_key(CaptureKey::Up(msg.wParam.0 as u32))
        {
            return SettingsMessage::Handled;
        }

        SettingsMessage::Ignored
    }

    /// Pauses or resumes the Overlay while a more elevated foreground window
    /// is in front: the hook cannot see its input, so the pointer is given
    /// back instead of freezing the Hand with the cursors hidden.
    fn set_input_paused(&mut self, paused: bool) {
        if self.input_paused == paused {
            return;
        }
        self.input_paused = paused;
        let snapshot = self.state.snapshot();
        unsafe {
            if paused {
                cursor::restore_system_cursors();
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                if let Some(status) = &mut self.status {
                    status.hide();
                }
            } else if snapshot.active {
                if cursor_hiding_enabled() {
                    cursor::hide_system_cursors();
                }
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
        while let Ok(error) = self.error_rx.try_recv() {
            log_failure("The hand renderer stopped unexpectedly.", &error);
            self.pending.push_back(Event::RenderFailed(error));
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
                log_failure("The message loop failed.", &format!("{error:?}"));
                return Some(Event::MessageLoopFailed);
            }
            if status.0 == 0 {
                return None;
            }

            if matches!(
                self.msg.message,
                WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED
            ) {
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

            if self.msg.message == WM_HOTKEY && !HOTKEY_CAPTURE_ACTIVE.load(Ordering::SeqCst) {
                if let Some(hotkey) = hotkey_from_wparam(self.msg.wParam) {
                    self.collect_pending();
                    return Some(Event::Hotkey(hotkey));
                }
            }

            match self.handle_settings_message() {
                SettingsMessage::Event(event) => {
                    self.collect_pending();
                    return Some(event);
                }
                SettingsMessage::Handled => continue,
                SettingsMessage::Ignored => {}
            }

            if self.msg.message == WM_KEYDOWN {
                if let Some(dialog) = &self.settings_dialog {
                    if dialog.tab_order.contains(&self.msg.hwnd) {
                        let vk = self.msg.wParam.0 as u32;
                        if vk == VK_TAB.0 as u32 {
                            let reverse = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
                            dialog.advance_focus(reverse);
                            continue;
                        }
                        if vk == 0x0D {
                            let id = unsafe { GetDlgCtrlID(self.msg.hwnd) } as usize;
                            if id == ID_CLOSE
                                || id == ID_RESTORE_DEFAULTS
                                || dialog.hotkey_control(id).is_some()
                            {
                                unsafe {
                                    SendMessageW(self.msg.hwnd, BM_CLICK, WPARAM(0), LPARAM(0));
                                }
                            } else {
                                dialog.close();
                            }
                            continue;
                        }
                    }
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
                        log_failure("Could not install the mouse hook.", &format!("{error:?}"));
                        if cfg!(debug_assertions) {
                            eprintln!("TapTap: mouse hook error: {error:?}");
                        }
                        self.startup_failures
                            .push("Could not install the mouse hook.".to_string());
                    }
                }
            },
            Effect::RemoveMouseHook => self.hook = None,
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
            Effect::HideSystemCursors => {
                if cursor_hiding_enabled() {
                    cursor::hide_system_cursors();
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
                if !self.input_paused {
                    unsafe {
                        if snapshot.active {
                            if cursor_hiding_enabled() {
                                cursor::hide_system_cursors();
                            }
                            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                        } else {
                            cursor::restore_system_cursors();
                            let _ = ShowWindow(self.hwnd, SW_HIDE);
                        }
                    }
                }
                if let Some(status) = &mut self.status {
                    status.set_hotkeys(snapshot.hotkeys);
                    if self.input_paused {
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
            Effect::OpenSettings => {
                let Some((class_name, instance)) = self.window_class else {
                    return;
                };
                if self.settings_dialog.is_none() {
                    match SettingsDialog::new(class_name, instance, self.state.settings()) {
                        Ok(dialog) => self.settings_dialog = Some(dialog),
                        Err(error) => {
                            log_failure("Could not open Settings.", &error);
                            if cfg!(debug_assertions) {
                                eprintln!("TapTap: {error}");
                            }
                            self.pending.push_back(Event::StartupFailed(vec![
                                "Could not open Settings.".to_string(),
                            ]));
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
                    log_failure("Could not read the settings file.", &error);
                    if cfg!(debug_assertions) {
                        eprintln!("TapTap: settings load error: {error}");
                    }
                    self.pending.push_back(Event::SettingsLoadFailed(
                        "Could not read the settings file.".to_string(),
                    ));
                }
            },
            Effect::SaveSettings(settings) => {
                if let Err(error) = settings.save() {
                    log_failure("Could not save the settings file.", &error);
                    if cfg!(debug_assertions) {
                        eprintln!("TapTap: settings save error: {error}");
                    }
                    self.pending.push_back(Event::SettingsSaveFailed(
                        "Could not save the settings file.".to_string(),
                    ));
                }
            }
        }
    }
}

pub(crate) const SINGLE_INSTANCE_MUTEX: &str = "Local\\TapTap_SingleInstance_Mutex";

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
            notify_user(NotifyKind::Info, duplicate_launch_message());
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
        let class_name: PCWSTR = w!("TapTapOverlayWindowClass");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let settings_class: PCWSTR = w!("TapTapSettingsWindowClass");
        let settings_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: instance,
            lpszClassName: settings_class,
            ..Default::default()
        };
        RegisterClassExW(&settings_wc);

        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;

        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            w!("TapTapOverlay"),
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
                log_failure("Could not create the Presentation status window.", &error);
                if cfg!(debug_assertions) {
                    eprintln!("TapTap: {error}");
                }
                initial_failures
                    .push("Could not create the Presentation status window.".to_string());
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
    fn error_log_timestamps_are_fixed_width() {
        assert_eq!(
            format_timestamp(2026, 12, 13, 10, 4, 5),
            "2026-12-13 10:04:05"
        );
        assert_eq!(format_timestamp(1, 1, 1, 0, 0, 0), "0001-01-01 00:00:00");
    }

    #[test]
    fn colorref_to_rgb_reads_bgr_order() {
        assert_eq!(colorref_to_rgb(0x00804020), (0x20, 0x40, 0x80));
        assert_eq!(colorref_to_rgb(0x00FFFFFF), (255, 255, 255));
        assert_eq!(rgb_to_colorref((0x20, 0x40, 0x80)), COLORREF(0x00804020));
    }

    #[test]
    fn theme_palettes_distinguish_light_dark_and_high_contrast() {
        let sys_win = (0, 0, 0);
        let sys_win_text = (255, 255, 0);
        let sys_btn_face = (16, 16, 16);
        let sys_btn_text = (0, 255, 255);

        let light = palette_for_mode(
            ThemeMode::Light,
            sys_win,
            sys_win_text,
            sys_btn_face,
            sys_btn_text,
        );
        let dark = palette_for_mode(
            ThemeMode::Dark,
            sys_win,
            sys_win_text,
            sys_btn_face,
            sys_btn_text,
        );
        let hc = palette_for_mode(
            ThemeMode::HighContrast,
            sys_win,
            sys_win_text,
            sys_btn_face,
            sys_btn_text,
        );

        assert!(light.window_bg.0 > 200 && light.text_fg.0 < 50);
        assert!(dark.window_bg.0 < 50 && dark.text_fg.0 > 200);
        assert_eq!(hc.window_bg, sys_win);
        assert_eq!(hc.text_fg, sys_win_text);
        assert_eq!(hc.pill_text, sys_btn_text);
        assert_eq!(
            hc.pill_bg,
            (sys_btn_face.0, sys_btn_face.1, sys_btn_face.2, 235)
        );
    }

    #[test]
    fn hotkey_tables_stay_parallel() {
        let defaults = HotkeyMap::default();
        assert_eq!(HOTKEYS.len(), HOTKEYS_REGISTRY.len());
        assert_eq!(HOTKEYS.len(), HOTKEY_IDS.len());
        assert_eq!(HOTKEYS.len(), defaults.specs.len());

        for (index, binding) in HOTKEYS_REGISTRY.iter().enumerate() {
            assert_eq!(binding.hotkey, HOTKEYS[index]);
            assert_eq!(HOTKEY_IDS[index], index as i32 + 1);
            assert_eq!(binding.label.matches("{}").count(), 1);
            assert!(!binding.plain_label().contains("{}"));
            assert_eq!(binding.menu_label.matches("{}").count(), 1);
            let label = binding.display_label(defaults);
            assert!(!label.contains("{}"));
            assert!(label.contains("+"));
        }

        assert_eq!(
            defaults.specs.map(|spec| spec.vk),
            [0x50, 0x4D, 0x51, 0xBB, 0xBD]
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
    fn duplicate_launch_message_names_the_running_instance() {
        assert!(duplicate_launch_message().contains("already running"));
    }

    #[test]
    fn conflict_warning_uses_the_derived_hotkey_label() {
        let map = HotkeyMap::default();
        let text = conflict_warning_text(map, Hotkey::ToggleActive);
        let label = hotkey_binding(Hotkey::ToggleActive).display_label(map);
        assert_eq!(
            text,
            format!("Already assigned to {label}. Choose another combination.")
        );
        assert!(!text.contains("{}"));
        assert!(text.contains(&format_hotkey_spec(map.spec(Hotkey::ToggleActive))));
    }
    #[test]
    fn info_notification_uses_a_plain_caption() {
        assert_eq!(notify_caption(NotifyKind::Info), "TapTap");
        assert_eq!(notify_caption(NotifyKind::Failure), "TapTap - Error");
    }

    #[test]
    fn a_more_elevated_foreground_pauses_the_overlay() {
        assert!(pause_input(true, false));
        assert!(!pause_input(true, true), "we are elevated too");
        assert!(!pause_input(false, false));
        assert!(!pause_input(false, true));
    }

    #[test]
    fn the_system_idle_process_counts_as_not_elevated() {
        assert_eq!(process_is_elevated(0), Some(false));
    }
}
