#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod cursor;
mod error_log;
mod hand_art;
mod overlay_state;
mod physics_render;
mod platform;
mod settings;
mod spring;
mod tap_effect;

use app::App;
use audio::AudioEngine;
use crossbeam_channel::{unbounded, Receiver, Sender};
use hand_art::{glove_markup, HandArtParams, HandStyle, HAND_STYLES};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use overlay_state::{OverlayState, OverlayStateSnapshot, SnapshotCache};
use physics_render::{PokeAnimator, CANVAS_SIZE, HOTSPOT_X, HOTSPOT_Y};
use platform::{
    Effect, Event, Hotkey, HotkeyBinding, MenuAction, NotifyKind, Platform, HOTKEYS,
    HOTKEYS_REGISTRY, HOTKEY_IDS,
};
use resvg::usvg::{Options, Tree};
use settings::{
    format_hotkey_spec, format_modifiers, modifier_flag_for_key, HotkeyMap, HotkeySpec, Modifiers,
    Settings, SoundPreset, CLICK_SOUNDS, MODIFIER_KEYS,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tap_effect::{TapEffect, TAP_EFFECTS};
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};
use tray_icon::{Icon, TrayIconBuilder};
use windows::core::{s, w, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, POINT, RECT, SIZE, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, GetMonitorInfoW, GetSysColor,
    GetTextMetricsW, InvalidateRect, MonitorFromPoint, MonitorFromWindow, RedrawWindow, ReleaseDC,
    SelectObject, SetBkColor, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, COLOR_BTNFACE, COLOR_BTNTEXT,
    COLOR_WINDOW, COLOR_WINDOWTEXT, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY,
    DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD, HBITMAP, HBRUSH,
    HDC, HFONT, HGDIOBJ, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, TEXTMETRICW,
    TRANSPARENT,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcessId, OpenProcess, OpenProcessToken, SetEvent,
    WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Controls::{
    GetComboBoxInfo, InitCommonControlsEx, COMBOBOXINFO, EM_SETRECT, ICC_BAR_CLASSES,
    INITCOMMONCONTROLSEX, TBM_SETPOS, TBM_SETRANGE, TBM_SETTICFREQ, TBS_AUTOTICKS, TB_THUMBTRACK,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, RegisterHotKey, SetFocus, UnregisterHotKey, HOT_KEY_MODIFIERS,
    MOD_NOREPEAT, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::*;

fn resize_combo_dropdown(combo: HWND) {
    unsafe {
        let count = SendMessageW(combo, CB_GETCOUNT, WPARAM(0), LPARAM(0))
            .0
            .max(0) as usize;
        let item_height = SendMessageW(combo, CB_GETITEMHEIGHT, WPARAM(0), LPARAM(0))
            .0
            .max(16) as i32;
        let Ok(list) = (|| -> Result<HWND, windows::core::Error> {
            let mut info = COMBOBOXINFO {
                cbSize: std::mem::size_of::<COMBOBOXINFO>() as u32,
                ..Default::default()
            };
            GetComboBoxInfo(combo, &mut info)?;
            Ok(info.hwndList)
        })() else {
            return;
        };
        let mut combo_rect = RECT::default();
        if GetWindowRect(combo, &mut combo_rect).is_err() {
            return;
        }
        let width = combo_rect.right - combo_rect.left;
        SendMessageW(combo, CB_SETDROPPEDWIDTH, WPARAM(width as usize), LPARAM(0));

        let visible_rows = count.clamp(1, 8);
        let height = item_height * visible_rows as i32 - 2;
        let _ = SetWindowPos(
            list,
            None,
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let _ = InvalidateRect(list, None, true);
        let _ = InvalidateRect(combo, None, true);
    }
}

#[derive(Clone, Copy)]
enum InputEvent {
    LeftDown,
    LeftUp,
    RightEvent,
    PreviewClickSound(SoundPreset),
}

/// How often `HWND_TOPMOST` is re-asserted while the Overlay is active, at most.
const TOPMOST_PERIOD: Duration = Duration::from_secs(1);

/// Safety timeout on the otherwise infinite idle wait: even a missed wake
/// self-heals within about a second instead of freezing the Overlay.
const IDLE_BACKSTOP: Duration = Duration::from_secs(1);

/// Posted by the render thread when the foreground window becomes more
/// elevated than this process: Windows stops delivering input to our
/// low-level hook (UIPI), so the Overlay pauses and the pointer is restored.
const WM_APP_PAUSE_INPUT: u32 = WM_APP + 1;
/// Posted when the foreground window is no longer more elevated.
const WM_APP_RESUME_INPUT: u32 = WM_APP + 2;

/// How long the render thread may block before it must wake again: the time
/// left until the next topmost re-assert while the Overlay is active (so the
/// re-assert also happens while blocked), never longer than the idle backstop.
fn blocking_timeout(active: bool, since_topmost: Option<Duration>) -> Duration {
    if !active {
        return IDLE_BACKSTOP;
    }
    let remaining =
        since_topmost.map_or(Duration::ZERO, |since| TOPMOST_PERIOD.saturating_sub(since));
    remaining.min(IDLE_BACKSTOP)
}

/// Keeps the Overlay window above everything else.
fn reassert_topmost(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING,
        );
    }
}

/// Re-asserts topmost and records when it happened, so the next re-assert is
/// due one `TOPMOST_PERIOD` later.
fn assert_topmost(hwnd: HWND, last_topmost: &mut Option<Instant>, now: Instant) {
    *last_topmost = Some(now);
    reassert_topmost(hwnd);
}

/// What the render loop should do next.
#[derive(Debug, PartialEq, Eq)]
enum FrameDecision {
    /// Nothing can change what is drawn; block until the wake event signals.
    WaitForWake,
    /// Paint a frame now.
    Paint,
}

/// Decides between painting and blocking until the next wake.
fn frame_decision(active: bool, animating: bool, changed: bool, painted: bool) -> FrameDecision {
    if !active {
        return FrameDecision::WaitForWake;
    }
    if painted && !(animating || changed) {
        return FrameDecision::WaitForWake;
    }
    FrameDecision::Paint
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

fn parse_percentage(text: &str, min: i32, max: i32) -> Option<i32> {
    let trimmed = text.trim().trim_end_matches('%').trim();
    let value = trimmed.parse::<i32>().ok()?;
    Some(value.clamp(min, max))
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

fn status_text(hotkeys: HotkeyMap) -> String {
    format!(
        "Presentation Mode — clicks suppressed · {} to exit",
        format_hotkey_spec(hotkeys.spec(Hotkey::TogglePresentation))
    )
}

fn hotkey_binding(hotkey: Hotkey) -> &'static HotkeyBinding {
    HOTKEYS_REGISTRY
        .iter()
        .find(|binding| binding.hotkey == hotkey)
        .expect("every hotkey has a binding")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuGroup {
    Root,
    HandSize,
    HandStyle,
    TapEffect,
    ClickSound,
    Volume,
}

struct MenuBinding {
    id: &'static str,
    label: Option<&'static str>,
    hotkey: Option<Hotkey>,
    action: MenuAction,
    group: MenuGroup,
}

impl MenuBinding {
    fn label(&self) -> String {
        if let Some(hotkey) = self.hotkey {
            return hotkey_binding(hotkey).display_menu_label(HotkeyMap::default());
        }
        match self.action {
            MenuAction::SetHand(style) => style.binding().label.to_string(),
            MenuAction::SetTapEffect(effect) => effect.binding().label.to_string(),
            MenuAction::SetSound(preset) => preset.binding().label.to_string(),
            _ => self.label.expect("menu item has a label").to_string(),
        }
    }
}

fn menu_bindings() -> Vec<MenuBinding> {
    let mut bindings = vec![
        MenuBinding {
            id: "active",
            label: None,
            hotkey: Some(Hotkey::ToggleActive),
            action: MenuAction::ToggleActive,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "presentation",
            label: None,
            hotkey: Some(Hotkey::TogglePresentation),
            action: MenuAction::TogglePresentation,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "size-up",
            label: None,
            hotkey: Some(Hotkey::ScaleUp),
            action: MenuAction::ScaleUp,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "size-down",
            label: None,
            hotkey: Some(Hotkey::ScaleDown),
            action: MenuAction::ScaleDown,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "settings",
            label: Some("Settings…"),
            hotkey: None,
            action: MenuAction::OpenSettings,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "quit",
            label: None,
            hotkey: Some(Hotkey::Quit),
            action: MenuAction::Quit,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "scale-75",
            label: Some("Small (75%)"),
            hotkey: None,
            action: MenuAction::SetScale(75),
            group: MenuGroup::HandSize,
        },
        MenuBinding {
            id: "scale-100",
            label: Some("Medium (100% - Default)"),
            hotkey: None,
            action: MenuAction::SetScale(100),
            group: MenuGroup::HandSize,
        },
        MenuBinding {
            id: "scale-135",
            label: Some("Large (135%)"),
            hotkey: None,
            action: MenuAction::SetScale(135),
            group: MenuGroup::HandSize,
        },
        MenuBinding {
            id: "scale-175",
            label: Some("Extra Large (175%)"),
            hotkey: None,
            action: MenuAction::SetScale(175),
            group: MenuGroup::HandSize,
        },
        MenuBinding {
            id: "volume-0",
            label: Some("Off"),
            hotkey: None,
            action: MenuAction::SetVolume(0),
            group: MenuGroup::Volume,
        },
        MenuBinding {
            id: "volume-25",
            label: Some("Quiet (25%)"),
            hotkey: None,
            action: MenuAction::SetVolume(25),
            group: MenuGroup::Volume,
        },
        MenuBinding {
            id: "volume-50",
            label: Some("50%"),
            hotkey: None,
            action: MenuAction::SetVolume(50),
            group: MenuGroup::Volume,
        },
        MenuBinding {
            id: "volume-75",
            label: Some("75%"),
            hotkey: None,
            action: MenuAction::SetVolume(75),
            group: MenuGroup::Volume,
        },
        MenuBinding {
            id: "volume-100",
            label: Some("100% (Default)"),
            hotkey: None,
            action: MenuAction::SetVolume(100),
            group: MenuGroup::Volume,
        },
    ];

    for (index, style) in HAND_STYLES.iter().enumerate() {
        let hand = HandStyle::from_index(index as u8);
        bindings.push(MenuBinding {
            id: style.menu_id,
            label: None,
            hotkey: None,
            action: MenuAction::SetHand(hand),
            group: MenuGroup::HandStyle,
        });
    }

    for (index, effect) in TAP_EFFECTS.iter().enumerate() {
        let tap_effect = TapEffect::from_index(index as u8);
        bindings.push(MenuBinding {
            id: effect.menu_id,
            label: None,
            hotkey: None,
            action: MenuAction::SetTapEffect(tap_effect),
            group: MenuGroup::TapEffect,
        });
    }

    for (index, sound) in CLICK_SOUNDS.iter().enumerate() {
        let preset = SoundPreset::from_index(index).expect("menu row comes from the registry");
        bindings.push(MenuBinding {
            id: sound.menu_id,
            label: None,
            hotkey: None,
            action: MenuAction::SetSound(preset),
            group: MenuGroup::ClickSound,
        });
    }
    bindings
}

/// Whether a menu row starts checked, given the Overlay State it is built from.
/// Active and Presentation are Overlay State flags, not Settings fields.
fn initially_checked(action: MenuAction, state: OverlayStateSnapshot) -> bool {
    match action {
        MenuAction::ToggleActive => state.active,
        MenuAction::TogglePresentation => state.presentation,
        MenuAction::SetScale(pct) => pct == state.scale_pct,
        MenuAction::SetHand(style) => style == state.hand_style,
        MenuAction::SetTapEffect(effect) => effect == state.tap_effect,
        MenuAction::SetSound(preset) => preset == state.sound,
        MenuAction::SetVolume(volume) => volume == state.volume,
        MenuAction::ScaleUp
        | MenuAction::ScaleDown
        | MenuAction::OpenSettings
        | MenuAction::Quit => false,
    }
}

fn menu_binding(action: MenuAction) -> MenuBinding {
    menu_bindings()
        .into_iter()
        .find(|binding| binding.action == action)
        .expect("every menu action has a binding")
}

fn check_item(action: MenuAction) -> CheckMenuItem {
    let binding = menu_binding(action);
    CheckMenuItem::with_id(
        MenuId::new(binding.id),
        binding.label(),
        true,
        initially_checked(action, OverlayStateSnapshot::default()),
        None,
    )
}

fn plain_item(action: MenuAction) -> MenuItem {
    let binding = menu_binding(action);
    MenuItem::with_id(MenuId::new(binding.id), binding.label(), true, None)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SettingsThemeState;
        if !ptr.is_null() {
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            let _ = FillRect(HDC(wparam.0 as *mut _), &rect, (*ptr).bg_brush);
            return LRESULT(1);
        }
    }
    if msg == WM_PAINT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SettingsThemeState;
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if !ptr.is_null() {
            let _ = FillRect(hdc, &ps.rcPaint, (*ptr).bg_brush);
        }
        let _ = EndPaint(hwnd, &ps);
        return LRESULT(0);
    }
    if matches!(
        msg,
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORDLG
    ) {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SettingsThemeState;
        if !ptr.is_null() {
            let state = &*ptr;
            let hdc = HDC(wparam.0 as *mut _);
            let child = HWND(lparam.0 as *mut _);
            let fg = if GetDlgCtrlID(child) == ID_WARNING as i32 {
                state.palette.warning_fg
            } else {
                state.palette.text_fg
            };
            SetTextColor(hdc, rgb_to_colorref(fg));
            SetBkColor(hdc, rgb_to_colorref(state.palette.window_bg));
            if msg == WM_CTLCOLORSTATIC {
                SetBkMode(hdc, TRANSPARENT);
            }
            return LRESULT(state.bg_brush.0 as isize);
        }
    }
    if msg == WM_DPICHANGED {
        // Scale the font and layout on the UI thread, where the dialog lives.
        let _ = PostMessageW(hwnd, WM_APP + msg, wparam, lparam);
        return LRESULT(0);
    }
    if matches!(msg, WM_COMMAND | WM_HSCROLL | WM_CLOSE)
        || (msg == WM_ACTIVATE && (wparam.0 & 0xFFFF) == 0)
    {
        let _ = PostMessageW(hwnd, WM_APP + msg, wparam, lparam);
        return LRESULT(0);
    }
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

fn query_monitor_dpi_scale(x: i32, y: i32) -> f32 {
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    monitor_dpi_scale(monitor)
}

fn monitor_dpi_scale(monitor: HMONITOR) -> f32 {
    unsafe {
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() {
            (dpi_x as f32 / 96.0).clamp(1.0, 2.25)
        } else {
            1.0
        }
    }
}

/// Design size of the Presentation Mode status pill, in 96-DPI units.
const STATUS_PILL_WIDTH: f32 = 640.0;
const STATUS_PILL_HEIGHT: f32 = 46.0;
const STATUS_PILL_MARGIN: f32 = 18.0;

/// The pill rectangle (top-left position and far edges) for a monitor's work
/// area at a DPI scale: bottom-right corner, scaled and clear of the taskbar.
fn status_pill_rect(work: RECT, dpi: f32) -> RECT {
    let width = (STATUS_PILL_WIDTH * dpi) as i32;
    let height = (STATUS_PILL_HEIGHT * dpi) as i32;
    let margin = (STATUS_PILL_MARGIN * dpi) as i32;
    let left = work.right - width - margin;
    let top = work.bottom - height - margin;
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

/// The DPI scale a `WM_DPICHANGED` carries: `wparam`'s low word is the new DPI
/// in dots per inch, and 96 DPI is 100%.
fn dpi_from_wparam(wparam: WPARAM) -> f32 {
    (wparam.0 & 0xFFFF) as f32 / 96.0
}

/// A Settings control's rectangle from its 96-DPI design units: the layout is
/// authored at 100% and scaled as a whole when the window's DPI changes.
fn scaled_rect(x: i32, y: i32, width: i32, height: i32, dpi: f32) -> RECT {
    let scale = |value: i32| (value as f32 * dpi) as i32;
    let left = scale(x);
    let top = scale(y);
    RECT {
        left,
        top,
        right: left + scale(width),
        bottom: top + scale(height),
    }
}

/// The work area of the display containing `pointer`, nearest one if it is
/// outside every display, with that display's DPI scale.
fn pointer_monitor_placement(pointer: POINT) -> Option<(RECT, f32)> {
    unsafe {
        let monitor = MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        Some((info.rcWork, monitor_dpi_scale(monitor)))
    }
}

/// Creates the 32-bit DIB section for the status pill and returns it with its
/// pixel pointer.
fn create_status_dib(mem_dc: HDC, width: i32, height: i32) -> Result<(HBITMAP, *mut u8), String> {
    let bitmap_info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    unsafe {
        CreateDIBSection(
            mem_dc,
            &bitmap_info,
            DIB_RGB_COLORS,
            &mut bits,
            HANDLE::default(),
            0,
        )
    }
    .map(|hbitmap| (hbitmap, bits as *mut u8))
    .map_err(|error| format!("Could not allocate the status surface: {error:?}"))
}

fn create_status_font(dpi: f32) -> HFONT {
    unsafe {
        CreateFontW(
            (16.0 * dpi) as i32,
            0,
            0,
            0,
            FW_BOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            DEFAULT_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        )
    }
}

struct RenderResources {
    screen_dc: HDC,
    mem_dc: HDC,
    hbitmap: HBITMAP,
    old_obj: HGDIOBJ,
}

impl Drop for RenderResources {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.hbitmap);
            let _ = DeleteDC(self.mem_dc);
            let _ = ReleaseDC(None, self.screen_dc);
        }
    }
}

fn composite_status_text(panel: &mut [u8], coverage: &[u8], text_rgb: (u8, u8, u8)) {
    let target = [
        text_rgb.0 as f32 / 255.0,
        text_rgb.1 as f32 / 255.0,
        text_rgb.2 as f32 / 255.0,
    ];
    for (pixel, &cover) in panel.as_chunks_mut::<4>().0.iter_mut().zip(coverage.iter()) {
        let alpha = cover as f32 / 255.0;
        if alpha == 0.0 {
            continue;
        }
        let keep = 1.0 - alpha;
        let panel_alpha = pixel[3] as f32 / 255.0;
        for (channel, fg) in pixel.iter_mut().take(3).zip(target.iter()) {
            let premultiplied = *channel as f32 / 255.0;
            *channel = ((fg * alpha + premultiplied * keep) * 255.0).round() as u8;
        }
        pixel[3] = ((alpha + panel_alpha * keep) * 255.0).round() as u8;
    }
}

fn rounded_rect_path(width: f32, height: f32, radius: f32) -> Option<Path> {
    rounded_rect_path_inset(width, height, radius, 0.0)
}

fn rounded_rect_path_inset(width: f32, height: f32, radius: f32, inset: f32) -> Option<Path> {
    let left = inset;
    let top = inset;
    let right = (width - inset).max(left);
    let bottom = (height - inset).max(top);
    let r = (radius - inset).max(0.0);
    let mut builder = PathBuilder::new();
    builder.move_to(left + r, top);
    builder.line_to(right - r, top);
    builder.quad_to(right, top, right, top + r);
    builder.line_to(right, bottom - r);
    builder.quad_to(right, bottom, right - r, bottom);
    builder.line_to(left + r, bottom);
    builder.quad_to(left, bottom, left, bottom - r);
    builder.line_to(left, top + r);
    builder.quad_to(left, top, left + r, top);
    builder.close();
    builder.finish()
}

struct StatusWindow {
    hwnd: HWND,
    screen_dc: HDC,
    mem_dc: HDC,
    hbitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    font: HFONT,
    old_font: HGDIOBJ,
    bits_ptr: *mut u8,
    width: usize,
    height: usize,
    dpi: f32,
    dst_pt: POINT,
    size: SIZE,
    blend: BLENDFUNCTION,
    hotkeys: HotkeyMap,
    theme: ThemeMode,
}

impl StatusWindow {
    fn new(class_name: PCWSTR, instance: HINSTANCE, hotkeys: HotkeyMap) -> Result<Self, String> {
        unsafe {
            let mut pointer = POINT::default();
            let _ = GetCursorPos(&mut pointer);
            let (work, dpi) = pointer_monitor_placement(pointer)
                .ok_or_else(|| "Could not locate the pointer's display.".to_string())?;
            let pill = status_pill_rect(work, dpi);
            let width = pill.right - pill.left;
            let height = pill.bottom - pill.top;
            let dst_pt = POINT {
                x: pill.left,
                y: pill.top,
            };
            let size = SIZE {
                cx: width,
                cy: height,
            };

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                class_name,
                w!("TapTapStatus"),
                WS_POPUP,
                dst_pt.x,
                dst_pt.y,
                width,
                height,
                None,
                None,
                instance,
                None,
            )
            .map_err(|error| format!("Could not create the status window: {error:?}"))?;

            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let (hbitmap, bits_ptr) = match create_status_dib(mem_dc, width, height) {
                Ok(surface) => surface,
                Err(error) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    let _ = DestroyWindow(hwnd);
                    return Err(error);
                }
            };
            let old_bitmap = SelectObject(mem_dc, hbitmap);

            let font = create_status_font(dpi);
            if font.0.is_null() {
                let _ = SelectObject(mem_dc, old_bitmap);
                let _ = DeleteObject(hbitmap);
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                let _ = DestroyWindow(hwnd);
                return Err("Could not create the status font.".to_string());
            }
            let old_font = SelectObject(mem_dc, font);

            Ok(Self {
                hwnd,
                screen_dc,
                mem_dc,
                hbitmap,
                old_bitmap,
                font,
                old_font,
                bits_ptr,
                width: width as usize,
                height: height as usize,
                dpi,
                dst_pt,
                size,
                blend: BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
                hotkeys,
                theme: resolve_theme_mode(),
            })
        }
    }

    fn set_hotkeys(&mut self, hotkeys: HotkeyMap) {
        self.hotkeys = hotkeys;
    }

    fn set_theme(&mut self, theme: ThemeMode) {
        self.theme = theme;
        allow_dark_mode(self.hwnd, theme == ThemeMode::Dark);
        self.render();
    }

    /// Follows the pointer to its display: repositions the pill and, when that
    /// display's DPI differs from the current one, recreates the font and the
    /// drawing surface at the new scale.
    fn place_on_pointer_monitor(&mut self) {
        let mut pointer = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pointer);
        }
        let Some((work, dpi)) = pointer_monitor_placement(pointer) else {
            return;
        };
        let pill = status_pill_rect(work, dpi);
        let width = pill.right - pill.left;
        let height = pill.bottom - pill.top;

        if dpi != self.dpi {
            unsafe {
                let font = create_status_font(dpi);
                match create_status_dib(self.mem_dc, width, height) {
                    Ok((hbitmap, bits_ptr)) if !font.0.is_null() => {
                        let _ = SelectObject(self.mem_dc, self.old_font);
                        let _ = DeleteObject(self.font);
                        self.font = font;
                        let _ = SelectObject(self.mem_dc, font);
                        let _ = SelectObject(self.mem_dc, self.old_bitmap);
                        let _ = DeleteObject(self.hbitmap);
                        self.hbitmap = hbitmap;
                        self.bits_ptr = bits_ptr;
                        let _ = SelectObject(self.mem_dc, hbitmap);
                        self.width = width as usize;
                        self.height = height as usize;
                        self.dpi = dpi;
                    }
                    Ok((hbitmap, _)) => {
                        let _ = DeleteObject(hbitmap);
                        let _ = DeleteObject(font);
                    }
                    Err(_) => {
                        let _ = DeleteObject(font);
                    }
                }
            }
        }

        self.dst_pt = POINT {
            x: pill.left,
            y: pill.top,
        };
        self.size = SIZE {
            cx: width,
            cy: height,
        };
    }

    fn render(&mut self) {
        let palette = active_palette(self.theme);
        let pixel_count = self.width * self.height;
        let byte_count = pixel_count * 4;
        unsafe {
            std::ptr::write_bytes(self.bits_ptr, 0, byte_count);
            let mut text: Vec<u16> = status_text(self.hotkeys).encode_utf16().collect();
            let padding = (self.height / 5) as i32;
            let mut text_rect = RECT {
                left: padding,
                top: 0,
                right: self.width as i32 - padding,
                bottom: self.height as i32,
            };
            SetTextColor(self.mem_dc, COLORREF(0x00FF_FFFF));
            SetBkMode(self.mem_dc, TRANSPARENT);
            DrawTextW(
                self.mem_dc,
                &mut text,
                &mut text_rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            let mask = std::slice::from_raw_parts(self.bits_ptr, byte_count).to_vec();

            let mut pixmap = Pixmap::new(self.width as u32, self.height as u32)
                .expect("Failed to allocate status pixmap");
            pixmap.fill(Color::TRANSPARENT);
            let radius = (self.height as f32) * 0.28;
            if let Some(path) = rounded_rect_path(self.width as f32, self.height as f32, radius) {
                let mut paint = Paint::default();
                let (r, g, b, a) = palette.pill_bg;
                paint.set_color_rgba8(r, g, b, a);
                paint.anti_alias = true;
                pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::default(), None);
            }
            if let Some(border_path) =
                rounded_rect_path_inset(self.width as f32, self.height as f32, radius, 0.5)
            {
                let mut paint = Paint::default();
                let (r, g, b, a) = palette.pill_border;
                paint.set_color_rgba8(r, g, b, a);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: 1.0,
                    ..Default::default()
                };
                pixmap.stroke_path(&border_path, &paint, &stroke, Transform::default(), None);
            }

            let coverage: Vec<u8> = mask
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[2])
                .collect();
            composite_status_text(pixmap.data_mut(), &coverage, palette.pill_text);

            std::ptr::copy_nonoverlapping(pixmap.data().as_ptr(), self.bits_ptr, byte_count);
            for pixel in std::slice::from_raw_parts_mut(self.bits_ptr, byte_count)
                .as_chunks_mut::<4>()
                .0
            {
                pixel.swap(0, 2);
            }

            let source_point = POINT { x: 0, y: 0 };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                self.screen_dc,
                Some(&self.dst_pt),
                Some(&self.size),
                self.mem_dc,
                Some(&source_point),
                COLORREF(0),
                Some(&self.blend),
                ULW_ALPHA,
            );
        }
    }

    fn show(&mut self) {
        self.place_on_pointer_monitor();
        self.render();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    fn hide(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for StatusWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_font);
            let _ = SelectObject(self.mem_dc, self.old_bitmap);
            let _ = DeleteObject(self.font);
            let _ = DeleteObject(self.hbitmap);
            let _ = DeleteDC(self.mem_dc);
            let _ = ReleaseDC(None, self.screen_dc);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

static HOTKEY_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
static PRESENTATION_HOTKEY_REGISTERED: AtomicBool = AtomicBool::new(true);
static COMMON_CONTROLS: Once = Once::new();

const ID_CLOSE: usize = 2001;
const ID_RESTORE_DEFAULTS: usize = 2004;
const ID_STYLE_COMBO: usize = 2100;
const ID_SOUND_COMBO: usize = 2101;
const ID_EFFECT_COMBO: usize = 2102;
const ID_HOTKEY_BASE: usize = 2300;
const ID_SIZE_SLIDER: usize = 2401;
const ID_VOLUME_SLIDER: usize = 2402;
const ID_SIZE_LABEL: usize = 2501;
const ID_VOLUME_LABEL: usize = 2502;
const ID_WARNING: usize = 2503;

fn wide_text(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

enum SettingsMessage {
    Ignored,
    Handled,
    Event(Event),
}

/// A key event seen while a Global Hotkey capture is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureKey {
    Down(u32),
    Up(u32),
}

/// Folds one key event into the capture's held-modifier set.
///
/// Returns the new button label when the event was a modifier press or
/// release, or `None` when the key is the capture's final key.
fn fold_capture_modifier(mods: &mut Modifiers, key: CaptureKey) -> Option<String> {
    let (vk, down) = match key {
        CaptureKey::Down(vk) => (vk, true),
        CaptureKey::Up(vk) => (vk, false),
    };
    let flag = modifier_flag_for_key(vk)?;
    if down {
        mods.insert(flag);
    } else {
        mods.remove(flag);
    }
    let prefix = format_modifiers(*mods);
    Some(if prefix.is_empty() {
        "Press a key…".to_string()
    } else {
        format!("{prefix}…")
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsIntent {
    Close,
    RestoreDefaults,
    ResizeDropdown(usize),
    ReadControls,
    CommitEdit(usize),
    StartCapture(usize),
    CancelCapture,
    Ignore,
}

fn hotkey_index(id: usize) -> Option<usize> {
    id.checked_sub(ID_HOTKEY_BASE)
        .filter(|index| *index < HOTKEYS_REGISTRY.len())
}

/// True while a trackbar thumb moves: these notifications only preview.
/// Release (`TB_THUMBPOSITION`/`TB_ENDTRACK`) and discrete steps persist.
fn slider_previews(wparam: usize) -> bool {
    // The low word is the notification; for TB_THUMBTRACK the high word is
    // the thumb position.
    (wparam & 0xFFFF) as u32 == TB_THUMBTRACK
}

fn settings_intent(id: usize, notification: usize) -> SettingsIntent {
    match id {
        ID_CLOSE if notification == BN_CLICKED as usize => SettingsIntent::Close,
        ID_RESTORE_DEFAULTS if notification == BN_CLICKED as usize => {
            SettingsIntent::RestoreDefaults
        }
        ID_STYLE_COMBO | ID_SOUND_COMBO | ID_EFFECT_COMBO
            if notification == CBN_DROPDOWN as usize =>
        {
            SettingsIntent::ResizeDropdown(id)
        }
        ID_STYLE_COMBO | ID_SOUND_COMBO | ID_EFFECT_COMBO => SettingsIntent::ReadControls,
        ID_SIZE_LABEL | ID_VOLUME_LABEL if notification == EN_KILLFOCUS as usize => {
            SettingsIntent::CommitEdit(id)
        }
        ID_SIZE_LABEL | ID_VOLUME_LABEL => SettingsIntent::Ignore,
        _ if hotkey_index(id).is_some() && notification == BN_CLICKED as usize => {
            SettingsIntent::StartCapture(id)
        }
        _ if hotkey_index(id).is_some() && notification == BN_KILLFOCUS as usize => {
            SettingsIntent::CancelCapture
        }
        _ => SettingsIntent::Ignore,
    }
}

struct SettingsThemeState {
    palette: ThemePalette,
    bg_brush: HBRUSH,
}

/// One Settings child control and its 96-DPI design rectangle, kept so the
/// layout can be re-scaled when the window moves to a different-DPI monitor.
struct SettingsControl {
    hwnd: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

struct SettingsDialog {
    hwnd: HWND,
    draft: Settings,
    style_combo: HWND,
    sound_combo: HWND,
    effect_combo: HWND,
    hotkey_items: Vec<(Hotkey, HWND)>,
    controls: Vec<SettingsControl>,
    child_hwnds: Vec<HWND>,
    groupbox_hwnds: Vec<HWND>,
    tab_order: Vec<HWND>,
    size_slider: HWND,
    volume_slider: HWND,
    size_label: HWND,
    volume_label: HWND,
    warning: HWND,
    font: HFONT,
    capturing: Option<Hotkey>,
    capture_mods: Modifiers,
}

impl SettingsDialog {
    fn new(class_name: PCWSTR, instance: HINSTANCE, original: Settings) -> Result<Self, String> {
        COMMON_CONTROLS.call_once(|| unsafe {
            let info = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES,
            };
            let _ = InitCommonControlsEx(&info);
        });

        unsafe {
            let monitor = MonitorFromWindow(None, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err("Could not locate the primary display.".to_string());
            }
            let work = info.rcWork;
            let dpi =
                query_monitor_dpi_scale((work.left + work.right) / 2, (work.top + work.bottom) / 2);
            let scale = |value: i32| (value as f32 * dpi) as i32;
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
            let ex_style = WINDOW_EX_STYLE::default();
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: scale(600),
                bottom: scale(600),
            };
            AdjustWindowRectEx(&mut rect, style, false, ex_style)
                .map_err(|error| format!("Could not size Settings window: {error:?}"))?;
            let outer_width = rect.right - rect.left;
            let outer_height = rect.bottom - rect.top;
            let x = work.left + (work.right - work.left - outer_width) / 2;
            let y = work.top + (work.bottom - work.top - outer_height) / 2;

            let hwnd = CreateWindowExW(
                ex_style,
                class_name,
                w!("TapTap Settings"),
                style,
                x,
                y,
                outer_width,
                outer_height,
                None,
                None,
                instance,
                None,
            )
            .map_err(|error| format!("Could not create Settings window: {error:?}"))?;

            let font = CreateFontW(
                (14.0 * dpi) as i32,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                DEFAULT_QUALITY.0 as u32,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                w!("Segoe UI"),
            );

            let creation_error = RefCell::new(None::<String>);
            let mut controls = Vec::new();
            let mut child_hwnds = Vec::new();
            let mut groupbox_hwnds = Vec::new();
            let mut tab_order = Vec::new();
            let mut child = |class: PCWSTR,
                             text: &str,
                             style: WINDOW_STYLE,
                             x: i32,
                             y: i32,
                             w: i32,
                             h: i32,
                             id: usize| {
                let label = wide_text(text);
                let is_tab_stop = id != 0 && id != ID_WARNING;
                let tab_stop = if is_tab_stop {
                    WS_TABSTOP
                } else {
                    WINDOW_STYLE::default()
                };
                let control = match CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    PCWSTR(label.as_ptr()),
                    WS_CHILD | WS_VISIBLE | tab_stop | style,
                    scale(x),
                    scale(y),
                    scale(w),
                    scale(h),
                    hwnd,
                    HMENU(id as *mut _),
                    instance,
                    None,
                ) {
                    Ok(control) => {
                        SendMessageW(control, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
                        control
                    }
                    Err(error) => {
                        *creation_error.borrow_mut() =
                            Some(format!("Could not create Settings control: {error:?}"));
                        HWND::default()
                    }
                };
                controls.push(SettingsControl {
                    hwnd: control,
                    x,
                    y,
                    width: w,
                    height: h,
                });
                child_hwnds.push(control);
                if class.as_wide() == w!("Button").as_wide() && style.0 == BS_GROUPBOX as u32 {
                    groupbox_hwnds.push(control);
                }
                if is_tab_stop {
                    tab_order.push(control);
                }
                control
            };

            child(
                w!("Button"),
                "Hand",
                WINDOW_STYLE(BS_GROUPBOX as u32),
                16,
                16,
                568,
                152,
                0,
            );
            child(
                w!("Static"),
                "Hand Style",
                WINDOW_STYLE::default(),
                32,
                44,
                110,
                20,
                0,
            );
            let style_combo = child(
                w!("ComboBox"),
                "",
                WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                152,
                38,
                300,
                24,
                ID_STYLE_COMBO,
            );
            for style in HAND_STYLES {
                let label = wide_text(style.label);
                SendMessageW(
                    style_combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(label.as_ptr() as isize),
                );
            }
            child(
                w!("Static"),
                "Hand Size",
                WINDOW_STYLE::default(),
                32,
                84,
                110,
                20,
                0,
            );
            let size_slider = child(
                w!("msctls_trackbar32"),
                "",
                WINDOW_STYLE(TBS_AUTOTICKS),
                152,
                78,
                300,
                24,
                ID_SIZE_SLIDER,
            );
            let edit_style =
                WS_BORDER | WINDOW_STYLE((ES_MULTILINE | ES_CENTER | ES_AUTOHSCROLL) as u32);
            let size_label = child(
                w!("Edit"),
                "100%",
                edit_style,
                464,
                78,
                104,
                24,
                ID_SIZE_LABEL,
            );
            child(
                w!("Static"),
                "Tap Effect",
                WINDOW_STYLE::default(),
                32,
                124,
                110,
                20,
                0,
            );
            let effect_combo = child(
                w!("ComboBox"),
                "",
                WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                152,
                118,
                300,
                24,
                ID_EFFECT_COMBO,
            );
            for effect in TAP_EFFECTS {
                let label = wide_text(effect.label);
                SendMessageW(
                    effect_combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(label.as_ptr() as isize),
                );
            }

            child(
                w!("Button"),
                "Sound",
                WINDOW_STYLE(BS_GROUPBOX as u32),
                16,
                180,
                568,
                112,
                0,
            );
            child(
                w!("Static"),
                "Click Sound",
                WINDOW_STYLE::default(),
                32,
                208,
                110,
                20,
                0,
            );
            let sound_combo = child(
                w!("ComboBox"),
                "",
                WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                152,
                202,
                300,
                24,
                ID_SOUND_COMBO,
            );
            for sound in CLICK_SOUNDS {
                let label = wide_text(sound.label);
                SendMessageW(
                    sound_combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(label.as_ptr() as isize),
                );
            }
            child(
                w!("Static"),
                "Volume",
                WINDOW_STYLE::default(),
                32,
                248,
                110,
                20,
                0,
            );
            let volume_slider = child(
                w!("msctls_trackbar32"),
                "",
                WINDOW_STYLE(TBS_AUTOTICKS),
                152,
                242,
                300,
                24,
                ID_VOLUME_SLIDER,
            );
            let volume_label = child(
                w!("Edit"),
                "100%",
                edit_style,
                464,
                242,
                104,
                24,
                ID_VOLUME_LABEL,
            );

            child(
                w!("Button"),
                "Hotkeys",
                WINDOW_STYLE(BS_GROUPBOX as u32),
                16,
                304,
                568,
                200,
                0,
            );
            let mut hotkey_items = Vec::new();
            for (index, binding) in HOTKEYS_REGISTRY.iter().enumerate() {
                child(
                    w!("Static"),
                    binding.plain_label(),
                    WINDOW_STYLE::default(),
                    32,
                    332 + (index as i32) * 32,
                    180,
                    22,
                    0,
                );
                let button = child(
                    w!("Button"),
                    "",
                    WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    232,
                    330 + (index as i32) * 32,
                    180,
                    24,
                    ID_HOTKEY_BASE + index,
                );
                hotkey_items.push((binding.hotkey, button));
            }
            let warning = child(
                w!("Static"),
                "",
                WINDOW_STYLE::default(),
                16,
                516,
                400,
                20,
                ID_WARNING,
            );
            child(
                w!("Button"),
                "Restore defaults",
                WINDOW_STYLE(BS_PUSHBUTTON as u32),
                312,
                552,
                128,
                28,
                ID_RESTORE_DEFAULTS,
            );
            child(
                w!("Button"),
                "Close",
                WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
                456,
                552,
                128,
                28,
                ID_CLOSE,
            );

            if let Some(error) = creation_error.borrow_mut().take() {
                let _ = DeleteObject(font);
                let _ = DestroyWindow(hwnd);
                return Err(error);
            }

            let initial_mode = resolve_theme_mode();
            let initial_palette = active_palette(initial_mode);
            let initial_brush = CreateSolidBrush(rgb_to_colorref(initial_palette.window_bg));
            let theme_state = Box::into_raw(Box::new(SettingsThemeState {
                palette: initial_palette,
                bg_brush: initial_brush,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, theme_state as isize);

            let mut dialog = Self {
                hwnd,
                draft: original,
                style_combo,
                sound_combo,
                effect_combo,
                hotkey_items,
                controls,
                child_hwnds,
                groupbox_hwnds,
                tab_order,
                size_slider,
                volume_slider,
                size_label,
                volume_label,
                warning,
                font,
                capturing: None,
                capture_mods: Modifiers::default(),
            };
            dialog.set_theme(initial_mode);
            dialog.sync_controls();
            Ok(dialog)
        }
    }

    fn hotkey_control(&self, id: usize) -> Option<(Hotkey, HWND)> {
        let index = hotkey_index(id)?;
        Some((
            HOTKEYS_REGISTRY.get(index)?.hotkey,
            self.hotkey_items.get(index)?.1,
        ))
    }

    fn start_capture(&mut self, id: usize) {
        let Some((hotkey, hwnd)) = self.hotkey_control(id) else {
            return;
        };
        if self.capturing.is_some() {
            self.sync_controls();
        }
        self.capturing = Some(hotkey);
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);
        Self::set_text(hwnd, "Press a key…");
    }

    fn cancel_capture(&mut self) {
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        self.sync_controls();
    }

    fn track_capture_key(&mut self, key: CaptureKey) -> bool {
        let Some(label) = fold_capture_modifier(&mut self.capture_mods, key) else {
            return false;
        };
        if let Some(hotkey) = self.capturing {
            if let Some((_, hwnd)) = self.hotkey_control(ID_HOTKEY_BASE + hotkey.index()) {
                Self::set_text(hwnd, &label);
            }
        }
        true
    }

    fn finish_capture(&mut self, vk: u32) -> Option<Event> {
        let hotkey = self.capturing?;
        let mut mods = self.capture_mods;
        unsafe {
            for (key, flag) in MODIFIER_KEYS {
                if GetKeyState(key as i32) < 0 {
                    mods.insert(flag);
                }
            }
        }
        let spec = HotkeySpec::new(mods.bits(), vk);
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        if let Some(other) = self.draft.hotkeys.conflicts(hotkey, spec) {
            Self::set_text(
                self.warning,
                &conflict_warning_text(self.draft.hotkeys, other),
            );
            self.sync_controls();
            return None;
        }
        Self::set_text(
            self.warning,
            if spec.mods.is_empty() {
                "No modifier: this key may interfere with typing."
            } else {
                ""
            },
        );
        self.draft.hotkeys.replace(hotkey, spec);
        self.sync_controls();
        Some(Event::SettingsChanged(self.draft))
    }

    fn restore_defaults(&mut self) -> Event {
        self.draft = Settings::default();
        Self::set_text(self.warning, "");
        self.sync_controls();
        Event::SettingsChanged(self.draft)
    }

    fn center_edit_vertically(&self, edit: HWND) {
        unsafe {
            let hdc = GetDC(edit);
            let old_font = SelectObject(hdc, self.font);
            let mut tm = TEXTMETRICW::default();
            let ok = GetTextMetricsW(hdc, &mut tm).as_bool();
            let _ = SelectObject(hdc, old_font);
            let _ = ReleaseDC(edit, hdc);
            if !ok {
                return;
            }
            let mut client = RECT::default();
            let _ = GetClientRect(edit, &mut client);
            let client_height = client.bottom - client.top;
            let top_pad = ((client_height - tm.tmHeight) / 2 - 2).max(0);
            let mut rect = RECT {
                left: client.left + 4,
                top: top_pad,
                right: client.right - 4,
                bottom: client.bottom.max(top_pad + tm.tmHeight + 2),
            };
            SendMessageW(
                edit,
                EM_SETRECT,
                WPARAM(0),
                LPARAM(&mut rect as *mut RECT as isize),
            );
        }
    }

    fn set_text(hwnd: HWND, text: &str) {
        let label = wide_text(text);
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(label.as_ptr()));
        }
    }

    fn get_text(hwnd: HWND) -> String {
        let mut buf = [0u16; 64];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
        String::from_utf16_lossy(&buf[..len])
    }

    fn commit_percentage_edit(&mut self, hwnd: HWND) -> Option<Event> {
        let text = Self::get_text(hwnd);
        if hwnd == self.size_label {
            let changed = if let Some(val) = parse_percentage(&text, 50, 200) {
                let updated = val as u32;
                let diff = self.draft.scale_pct != updated;
                self.draft.scale_pct = updated;
                diff
            } else {
                false
            };
            self.sync_controls();
            changed.then_some(Event::SettingsChanged(self.draft))
        } else if hwnd == self.volume_label {
            let changed = if let Some(val) = parse_percentage(&text, 0, 100) {
                let updated = val as u8;
                let diff = self.draft.volume != updated;
                self.draft.volume = updated;
                diff
            } else {
                false
            };
            self.sync_controls();
            changed.then_some(Event::SettingsChanged(self.draft))
        } else {
            None
        }
    }

    fn sync_controls(&mut self) {
        unsafe {
            SendMessageW(
                self.size_slider,
                TBM_SETRANGE,
                WPARAM(1),
                LPARAM((50u32 | (200u32 << 16)) as isize),
            );
            SendMessageW(self.size_slider, TBM_SETTICFREQ, WPARAM(25), LPARAM(0));
            SendMessageW(
                self.volume_slider,
                TBM_SETRANGE,
                WPARAM(1),
                LPARAM((100u32 << 16) as isize),
            );
            SendMessageW(self.volume_slider, TBM_SETTICFREQ, WPARAM(25), LPARAM(0));
            SendMessageW(
                self.size_slider,
                TBM_SETPOS,
                WPARAM(1),
                LPARAM(self.draft.scale_pct as isize),
            );
            SendMessageW(
                self.volume_slider,
                TBM_SETPOS,
                WPARAM(1),
                LPARAM(self.draft.volume as isize),
            );
        }
        Self::set_text(self.size_label, &format!("{}%", self.draft.scale_pct));
        Self::set_text(self.volume_label, &format!("{}%", self.draft.volume));
        unsafe {
            SendMessageW(
                self.style_combo,
                CB_SETCURSEL,
                WPARAM(self.draft.hand_style.as_index()),
                LPARAM(0),
            );
            SendMessageW(
                self.sound_combo,
                CB_SETCURSEL,
                WPARAM(self.draft.sound.as_index()),
                LPARAM(0),
            );
            SendMessageW(
                self.effect_combo,
                CB_SETCURSEL,
                WPARAM(self.draft.tap_effect.as_index()),
                LPARAM(0),
            );
        }
        for (hotkey, hwnd) in &self.hotkey_items {
            Self::set_text(*hwnd, &format_hotkey_spec(self.draft.hotkeys.spec(*hotkey)));
        }
    }

    fn read_controls(&mut self) -> Event {
        unsafe {
            let index = SendMessageW(self.style_combo, CB_GETCURSEL, WPARAM(0), LPARAM(0));
            if index.0 >= 0 {
                self.draft.hand_style = HandStyle::from_index(index.0 as u8);
            }
            let index = SendMessageW(self.sound_combo, CB_GETCURSEL, WPARAM(0), LPARAM(0));
            if index.0 >= 0 {
                // The combo lists CLICK_SOUNDS in order; a stale selection falls
                // back to the default sound rather than panicking.
                self.draft.sound = SoundPreset::from_index(index.0 as usize).unwrap_or_default();
            }
            let index = SendMessageW(self.effect_combo, CB_GETCURSEL, WPARAM(0), LPARAM(0));
            if index.0 >= 0 {
                self.draft.tap_effect = TapEffect::from_index(index.0 as u8);
            }
            let slider = SendMessageW(self.size_slider, 1024u32, WPARAM(0), LPARAM(0));
            self.draft.scale_pct = (slider.0 as u32).clamp(50, 200);
            let slider = SendMessageW(self.volume_slider, 1024u32, WPARAM(0), LPARAM(0));
            self.draft.volume = (slider.0 as u8).clamp(0, 100);
        }
        Self::set_text(self.size_label, &format!("{}%", self.draft.scale_pct));
        Self::set_text(self.volume_label, &format!("{}%", self.draft.volume));
        Event::SettingsChanged(self.draft)
    }

    fn advance_focus(&self, reverse: bool) {
        if self.tab_order.is_empty() {
            return;
        }
        unsafe {
            let current = GetFocus();
            let index = self
                .tab_order
                .iter()
                .position(|&hwnd| hwnd == current)
                .unwrap_or(0);
            let step = if reverse { self.tab_order.len() - 1 } else { 1 };
            let next = (index + step) % self.tab_order.len();
            let _ = SetFocus(self.tab_order[next]);
        }
    }

    fn set_theme(&self, mode: ThemeMode) {
        let dark = mode == ThemeMode::Dark;
        let palette = active_palette(mode);
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            if !ptr.is_null() {
                let state = &mut *ptr;
                let new_brush = CreateSolidBrush(rgb_to_colorref(palette.window_bg));
                if !state.bg_brush.0.is_null() {
                    let _ = DeleteObject(state.bg_brush);
                }
                state.palette = palette;
                state.bg_brush = new_brush;
            }
        }

        allow_dark_mode(self.hwnd, dark);
        set_title_bar_theme(self.hwnd, dark);

        let (standard_subapp, combo_subapp, groupbox_theme, subid) = match mode {
            ThemeMode::Dark => ("DarkMode_Explorer", "DarkMode_CFD", ("", Some("")), None),
            ThemeMode::Light => ("Explorer", "Explorer", ("Explorer", None), None),
            ThemeMode::HighContrast => ("", "", ("", Some("")), Some("")),
        };

        for &hwnd in &self.child_hwnds {
            allow_dark_mode(hwnd, dark);
            if hwnd == self.style_combo || hwnd == self.sound_combo || hwnd == self.effect_combo {
                set_window_theme(hwnd, combo_subapp, subid);
                let mut info = COMBOBOXINFO {
                    cbSize: std::mem::size_of::<COMBOBOXINFO>() as u32,
                    ..Default::default()
                };
                if unsafe { GetComboBoxInfo(hwnd, &mut info).is_ok() } && !info.hwndList.0.is_null()
                {
                    allow_dark_mode(info.hwndList, dark);
                    set_window_theme(info.hwndList, standard_subapp, subid);
                }
            } else if self.groupbox_hwnds.contains(&hwnd) {
                set_window_theme(hwnd, groupbox_theme.0, groupbox_theme.1);
            } else {
                set_window_theme(hwnd, standard_subapp, subid);
            }
        }

        self.center_edit_vertically(self.size_label);
        self.center_edit_vertically(self.volume_label);

        unsafe {
            let _ = RedrawWindow(
                self.hwnd,
                None,
                None,
                RDW_ALLCHILDREN | RDW_INVALIDATE | RDW_ERASE,
            );
        }
    }

    fn refresh(&mut self, settings: Settings) {
        if self.draft == settings {
            return;
        }
        self.draft = settings;
        self.sync_controls();
    }

    fn reset(&mut self, settings: Settings) {
        self.draft = settings;
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        Self::set_text(self.warning, "");
        self.sync_controls();
    }

    /// Re-lays out the dialog for a new monitor DPI: a fresh font applied to
    /// every control, every control re-scaled from its design rectangle, and
    /// the window resized to the suggested rectangle Windows sends with
    /// `WM_DPICHANGED`.
    fn relayout(&mut self, dpi: f32, suggested: RECT) {
        unsafe {
            let font = CreateFontW(
                (14.0 * dpi) as i32,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                DEFAULT_QUALITY.0 as u32,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                w!("Segoe UI"),
            );
            if !font.0.is_null() {
                let old = std::mem::replace(&mut self.font, font);
                for control in &self.controls {
                    SendMessageW(
                        control.hwnd,
                        WM_SETFONT,
                        WPARAM(self.font.0 as usize),
                        LPARAM(1),
                    );
                }
                let _ = DeleteObject(old);
            }
            for control in &self.controls {
                let rect = scaled_rect(control.x, control.y, control.width, control.height, dpi);
                let _ = SetWindowPos(
                    control.hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = MoveWindow(
                self.hwnd,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                true,
            );
        }
        self.set_theme(resolve_theme_mode());
        self.sync_controls();
    }

    fn show(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.style_combo);
        }
    }

    fn close(&self) {
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Read the final control values and hide the dialog: the commit for both
    /// the Close button and the window's close box.
    fn commit_and_close(&mut self) -> Event {
        let event = self.read_controls();
        self.close();
        event
    }
}

impl Drop for SettingsDialog {
    fn drop(&mut self) {
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if !ptr.is_null() {
                let state = Box::from_raw(ptr);
                if !state.bg_brush.0.is_null() {
                    let _ = DeleteObject(state.bg_brush);
                }
            }
            let _ = DeleteObject(self.font);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Frame costs and wall intervals collected while `TAPTAP_PROFILE` is set.
#[derive(Default)]
struct FrameProfiler {
    /// Render plus present time of each painted frame, in milliseconds.
    frames: Vec<f32>,
    /// Wall time between consecutive painted frames, in milliseconds.
    intervals: Vec<f32>,
}

impl FrameProfiler {
    const SUMMARY_EVERY: usize = 600;

    fn record(&mut self, dt: f32, interval: Option<f32>) {
        self.frames.push(dt * 1000.0);
        if let Some(interval) = interval {
            self.intervals.push(interval * 1000.0);
        }
    }

    fn should_summarize(&self) -> bool {
        self.frames.len() >= Self::SUMMARY_EVERY
    }

    /// Drains the samples and returns the summary line for the log.
    fn summarize(&mut self) -> String {
        let line = frame_summary(&self.frames, &self.intervals);
        self.frames.clear();
        self.intervals.clear();
        line
    }

    /// Drains a partial batch, if any, so short runs and shutdown still log
    /// a summary; returns the line to write, if there was anything pending.
    fn flush(&mut self) -> Option<String> {
        (!self.frames.is_empty()).then(|| self.summarize())
    }
}

/// Summarizes frame costs in milliseconds - count, mean, p95, max - plus the
/// achieved fps from the mean wall interval between painted frames. The frame
/// cost mean alone would only be a capacity ceiling: an idle wait between
/// frames does not make each frame cheaper.
fn frame_summary(frames: &[f32], intervals: &[f32]) -> String {
    if frames.is_empty() {
        return "frames=0".to_string();
    }
    let mut sorted = frames.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let count = sorted.len();
    let mean = sorted.iter().sum::<f32>() / count as f32;
    let p95 = sorted[((count as f32 * 0.95) as usize).min(count - 1)];
    let max = sorted[count - 1];
    let (interval, fps) = if intervals.is_empty() {
        ("n/a".to_string(), "n/a".to_string())
    } else {
        let interval = intervals.iter().sum::<f32>() / intervals.len() as f32;
        let fps = if interval > 0.0 {
            1000.0 / interval
        } else {
            0.0
        };
        (format!("{interval:.2}ms"), format!("{fps:.1}"))
    };
    format!(
        "frames={count} avg={mean:.2}ms p95={p95:.2}ms max={max:.2}ms interval={interval} fps={fps}"
    )
}

fn profile_enabled() -> bool {
    std::env::var_os("TAPTAP_PROFILE").is_some()
}

fn profile_log_path() -> std::path::PathBuf {
    let dir = std::env::var_os("TEMP")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("taptap-profile.log")
}

fn write_profile_summary(line: &str) {
    if cfg!(debug_assertions) {
        eprintln!("TapTap profile: {line}");
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(profile_log_path())
    {
        use std::io::Write;
        let _ = writeln!(file, "{line}");
    }
}

fn guard_render_thread(work: impl FnOnce(), on_failure: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
        on_failure();
    }
}

fn spawn_render_thread(
    hwnd_raw: isize,
    rx: Receiver<InputEvent>,
    error_tx: Sender<String>,
    ctx: Arc<HookContext>,
) -> JoinHandle<()> {
    const RENDER_FAILED_MESSAGE: &str = "The hand renderer stopped unexpectedly.";
    std::thread::spawn(move || {
        let hwnd = HWND(hwnd_raw as *mut _);
        let panic_tx = error_tx.clone();
        guard_render_thread(
            || run_render_thread(hwnd, rx, error_tx, ctx),
            || {
                let _ = panic_tx.send(RENDER_FAILED_MESSAGE.to_string());
                unsafe {
                    let _ = PostMessageW(hwnd, WM_APP, WPARAM(0), LPARAM(0));
                }
            },
        );
    })
}

fn run_render_thread(
    hwnd: HWND,
    rx: Receiver<InputEvent>,
    error_tx: Sender<String>,
    ctx: Arc<HookContext>,
) {
    let mut animator = PokeAnimator::new();
    let audio = AudioEngine::new();

    let (resources, bits_ptr) = unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(screen_dc);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: CANVAS_SIZE as i32,
                biHeight: -(CANVAS_SIZE as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        match CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        ) {
            Ok(hbitmap) => {
                let old_obj = SelectObject(mem_dc, hbitmap);
                (
                    Ok(RenderResources {
                        screen_dc,
                        mem_dc,
                        hbitmap,
                        old_obj,
                    }),
                    bits_ptr,
                )
            }
            Err(error) => {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                (Err(error), bits_ptr)
            }
        }
    };

    let (resources, bits_ptr) = match resources {
        Ok(resources) => (resources, bits_ptr),
        Err(error) => {
            if cfg!(debug_assertions) {
                eprintln!("TapTap: render surface error: {error:?}");
            }
            let _ = error_tx.send("Could not create the render surface.".to_string());
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP, WPARAM(0), LPARAM(0));
            }
            return;
        }
    };

    unsafe {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let mut last_tick = Instant::now();
        let mut profiler = profile_enabled().then(FrameProfiler::default);
        let mut last_paint: Option<Instant> = None;
        let mut painted = false;
        let mut last_position = (i32::MIN, i32::MIN);
        let mut last_present_position: Option<(i32, i32)> = None;
        let mut last_snapshot: Option<OverlayStateSnapshot> = None;
        let mut last_dpi: Option<(HMONITOR, f32)> = None;
        let mut last_topmost: Option<Instant> = None;
        let mut last_heat_tick = Instant::now();
        let mut snapshot_cache = SnapshotCache::new(&ctx.state);
        let self_elevated = process_is_elevated(GetCurrentProcessId()).unwrap_or(false);
        let mut foreground = ForegroundWatch::new();
        let mut input_paused = false;

        while ctx.running.load(Ordering::Relaxed) {
            let now = Instant::now();
            let snapshot = snapshot_cache.get(&ctx.state);

            let mut force_topmost = false;
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    InputEvent::LeftDown => {
                        animator.poke(snapshot.tap_effect);
                        audio.play_poke(animator.combo_heat, snapshot.sound, snapshot.volume);
                        force_topmost = true;
                    }
                    InputEvent::LeftUp => {
                        animator.release();
                        force_topmost = true;
                    }
                    InputEvent::RightEvent => {
                        force_topmost = true;
                    }
                    InputEvent::PreviewClickSound(preset) => {
                        audio.play_poke(0.0, preset, snapshot.volume);
                    }
                }
            }

            // Combo Heat follows wall time, not frames, so it keeps decaying
            // through blocked waits; only the Hand's look depends on it.
            animator.decay_heat((now - last_heat_tick).as_secs_f32());
            last_heat_tick = now;
            animator.retarget(snapshot.scale_pct as f32 / 100.0);

            // A more elevated foreground window (Task Manager, an admin
            // console) is invisible to the low-level hook, so the Hand would
            // freeze with the pointer hidden. Pause instead, and resume when
            // it is gone.
            let should_pause = foreground.should_pause(self_elevated);
            if should_pause != input_paused {
                input_paused = should_pause;
                let message = if input_paused {
                    WM_APP_PAUSE_INPUT
                } else {
                    WM_APP_RESUME_INPUT
                };
                let _ = PostMessageW(hwnd, message, WPARAM(0), LPARAM(0));
            }

            let (mx, my) = ctx.mouse_position();
            let changed = (mx, my) != last_position || last_snapshot != Some(snapshot);
            let animating = snapshot.active && animator.is_animating();

            // Topmost on input happens at once, even when the paint is paced;
            // otherwise it is re-asserted at most once per second while active.
            if snapshot.active && !input_paused && force_topmost {
                assert_topmost(hwnd, &mut last_topmost, now);
            }

            match frame_decision(
                snapshot.active && !input_paused,
                animating,
                changed,
                painted,
            ) {
                FrameDecision::WaitForWake => {
                    // Nothing to draw: block until the wake event signals.
                    // Every path that can change what is drawn signals it, so
                    // no wake is missed; the backstop only guards against a
                    // bug in one of those paths. While active, the wait is
                    // bounded by the remaining topmost period so the re-assert
                    // still happens while blocked.
                    summarize_profile(&mut profiler);
                    // The loop is about to block: flush a partial batch so a
                    // short run still logs a summary, and drop the interval
                    // baseline so the next summary measures consecutive
                    // painted frames rather than the idle gap.
                    flush_profile(&mut profiler);
                    last_paint = None;
                    let since_topmost = last_topmost.map(|at| now.saturating_duration_since(at));
                    let timeout = blocking_timeout(snapshot.active && !input_paused, since_topmost);
                    let signaled = ctx.wait_for_wake(timeout.as_millis() as u32);
                    // A timed-out wait while active means the topmost period
                    // elapsed during it: re-assert it now.
                    if !signaled && snapshot.active && !input_paused {
                        assert_topmost(hwnd, &mut last_topmost, Instant::now());
                    }
                    // Reset the animation clock so the next step uses a
                    // sensible dt, however long the wait was.
                    last_tick = Instant::now();
                    continue;
                }
                FrameDecision::Paint => {}
            }

            // At most once per second while painting.
            let topmost_due = last_topmost.is_none_or(|since| since.elapsed() >= TOPMOST_PERIOD);
            if topmost_due {
                assert_topmost(hwnd, &mut last_topmost, now);
            }

            // A frame is due. Advance the animation to now, then draw it.
            let dt = (now - last_tick).as_secs_f32().min(0.05);
            last_tick = now;
            animator.step(dt, snapshot.scale_pct as f32 / 100.0);
            summarize_profile(&mut profiler);

            painted = true;
            last_position = (mx, my);
            last_snapshot = Some(snapshot);

            let dpi_scale = {
                let monitor = MonitorFromPoint(POINT { x: mx, y: my }, MONITOR_DEFAULTTONEAREST);
                match last_dpi {
                    Some((cached, scale)) if cached == monitor => scale,
                    _ => {
                        let scale = monitor_dpi_scale(monitor);
                        last_dpi = Some((monitor, scale));
                        scale
                    }
                }
            };
            let user_scale = snapshot.scale_pct as f32 / 100.0;
            let dst_pt = POINT {
                x: mx - HOTSPOT_X,
                y: my - HOTSPOT_Y,
            };
            let position_changed = last_present_position != Some((dst_pt.x, dst_pt.y));
            let dst_slice = std::slice::from_raw_parts_mut(
                bits_ptr as *mut u8,
                (CANVAS_SIZE * CANVAS_SIZE * 4) as usize,
            );
            let frame_start = Instant::now();
            let dirty = animator.render_bgra(dst_slice, dpi_scale, user_scale, snapshot.hand_style);

            let wnd_size = SIZE {
                cx: CANVAS_SIZE as i32,
                cy: CANVAS_SIZE as i32,
            };
            let src_pt = POINT { x: 0, y: 0 };

            // Present only the dirty region when the window stayed put. While
            // it moves, the whole window is presented: dirty presentation at a
            // new position has not been proven artifact-free by hand yet.
            let dirty_rect = RECT {
                left: dirty.left(),
                top: dirty.top(),
                right: dirty.right(),
                bottom: dirty.bottom(),
            };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: resources.screen_dc,
                pptDst: (&dst_pt) as *const POINT,
                psize: (&wnd_size) as *const SIZE,
                hdcSrc: resources.mem_dc,
                pptSrc: (&src_pt) as *const POINT,
                crKey: COLORREF(0),
                pblend: (&blend) as *const BLENDFUNCTION,
                dwFlags: ULW_ALPHA,
                prcDirty: if position_changed || dirty.is_empty() {
                    std::ptr::null()
                } else {
                    &dirty_rect
                },
            };
            let _ = UpdateLayeredWindowIndirect(hwnd, &info);
            last_present_position = Some((dst_pt.x, dst_pt.y));
            if let Some(profiler) = &mut profiler {
                // The frame's own cost: render plus present, not the loop
                // interval (which would include the wait between frames).
                let interval =
                    last_paint.map(|at| frame_start.saturating_duration_since(at).as_secs_f32());
                profiler.record(frame_start.elapsed().as_secs_f32(), interval);
            }
            last_paint = Some(frame_start);
        }
        flush_profile(&mut profiler);
    }
    drop(resources);
}

/// Flushes the profiler's batch; the frame durations are recorded when drawn.
fn summarize_profile(profiler: &mut Option<FrameProfiler>) {
    if let Some(profiler) = profiler {
        if profiler.should_summarize() {
            let line = profiler.summarize();
            write_profile_summary(&line);
        }
    }
}

/// Writes a summary for a partial profiler batch, if any samples are pending.
fn flush_profile(profiler: &mut Option<FrameProfiler>) {
    if let Some(profiler) = profiler {
        if let Some(line) = profiler.flush() {
            write_profile_summary(&line);
        }
    }
}

#[derive(Clone)]
enum TrayHotkeyItem {
    Check(CheckMenuItem),
    Plain(MenuItem),
}

impl TrayHotkeyItem {
    fn set_text(&self, text: String) {
        match self {
            Self::Check(item) => item.set_text(text),
            Self::Plain(item) => item.set_text(text),
        }
    }
}

struct TrayControls {
    /// Kept alive for the tray icon's lifetime; dropping it removes the icon.
    _tray: tray_icon::TrayIcon,
    item_active: CheckMenuItem,
    item_pres: CheckMenuItem,
    hotkey_items: Vec<(Hotkey, TrayHotkeyItem)>,
    size_items: Vec<(u32, CheckMenuItem)>,
    hand_items: Vec<(HandStyle, CheckMenuItem)>,
    effect_items: Vec<(TapEffect, CheckMenuItem)>,
    sound_items: Vec<(SoundPreset, CheckMenuItem)>,
    volume_items: Vec<(u8, CheckMenuItem)>,
}

impl TrayControls {
    fn sync_all(&self, snapshot: OverlayStateSnapshot) {
        self.item_active.set_checked(snapshot.active);
        self.item_pres.set_checked(snapshot.presentation);
        for (pct, item) in &self.size_items {
            item.set_checked(*pct == snapshot.scale_pct);
        }
        for (style, item) in &self.hand_items {
            item.set_checked(*style == snapshot.hand_style);
        }
        for (effect, item) in &self.effect_items {
            item.set_checked(*effect == snapshot.tap_effect);
        }
        for (preset, item) in &self.sound_items {
            item.set_checked(*preset == snapshot.sound);
        }
        for (level, item) in &self.volume_items {
            item.set_checked(*level == snapshot.volume);
        }
        for (hotkey, item) in &self.hotkey_items {
            item.set_text(hotkey_binding(*hotkey).display_menu_label(snapshot.hotkeys));
        }
    }
}

fn create_tray_icon() -> TrayControls {
    let menu = Menu::new();
    let bindings = menu_bindings();
    let item_active = check_item(MenuAction::ToggleActive);
    let item_pres = check_item(MenuAction::TogglePresentation);
    let _ = menu.append(&item_active);
    let _ = menu.append(&item_pres);
    let _ = menu.append(&PredefinedMenuItem::separator());

    let size_submenu = Submenu::new("Hand Size", true);
    let size_items: Vec<(u32, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::HandSize)
        .filter_map(|binding| match binding.action {
            MenuAction::SetScale(pct) => Some((pct, check_item(binding.action))),
            _ => None,
        })
        .collect();
    for (_, item) in &size_items {
        let _ = size_submenu.append(item);
    }
    let _ = size_submenu.append(&PredefinedMenuItem::separator());
    let item_size_up = plain_item(MenuAction::ScaleUp);
    let item_size_down = plain_item(MenuAction::ScaleDown);
    let _ = size_submenu.append(&item_size_up);
    let _ = size_submenu.append(&item_size_down);

    let hand_submenu = Submenu::new("Hand Style", true);
    let hand_items: Vec<(HandStyle, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::HandStyle)
        .filter_map(|binding| match binding.action {
            MenuAction::SetHand(style) => Some((style, check_item(binding.action))),
            _ => None,
        })
        .collect();
    for (_, item) in &hand_items {
        let _ = hand_submenu.append(item);
    }

    let effect_submenu = Submenu::new("Tap Effect", true);
    let effect_items: Vec<(TapEffect, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::TapEffect)
        .filter_map(|binding| match binding.action {
            MenuAction::SetTapEffect(effect) => Some((effect, check_item(binding.action))),
            _ => None,
        })
        .collect();
    for (_, item) in &effect_items {
        let _ = effect_submenu.append(item);
    }

    let sound_submenu = Submenu::new("Click Sound", true);
    let sound_items: Vec<(SoundPreset, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::ClickSound)
        .filter_map(|binding| match binding.action {
            MenuAction::SetSound(preset) => Some((preset, check_item(binding.action))),
            _ => None,
        })
        .collect();
    for (_, item) in &sound_items {
        let _ = sound_submenu.append(item);
    }

    let volume_submenu = Submenu::new("Volume", true);
    let volume_items: Vec<(u8, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::Volume)
        .filter_map(|binding| match binding.action {
            MenuAction::SetVolume(level) => Some((level, check_item(binding.action))),
            _ => None,
        })
        .collect();
    for (_, item) in &volume_items {
        let _ = volume_submenu.append(item);
    }

    let item_settings = plain_item(MenuAction::OpenSettings);
    let item_quit = plain_item(MenuAction::Quit);
    let hotkey_items = vec![
        (
            Hotkey::ToggleActive,
            TrayHotkeyItem::Check(item_active.clone()),
        ),
        (
            Hotkey::TogglePresentation,
            TrayHotkeyItem::Check(item_pres.clone()),
        ),
        (Hotkey::ScaleUp, TrayHotkeyItem::Plain(item_size_up.clone())),
        (
            Hotkey::ScaleDown,
            TrayHotkeyItem::Plain(item_size_down.clone()),
        ),
        (Hotkey::Quit, TrayHotkeyItem::Plain(item_quit.clone())),
    ];

    let _ = menu.append(&size_submenu);
    let _ = menu.append(&hand_submenu);
    let _ = menu.append(&effect_submenu);
    let _ = menu.append(&sound_submenu);
    let _ = menu.append(&volume_submenu);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_settings);
    let _ = menu.append(&item_quit);

    let icon_svg = format!(
        r##"
<svg xmlns="http://www.w3.org/2000/svg" viewBox="20 6 182 182" width="32" height="32">
  {}
</svg>
"##,
        glove_markup(HandArtParams::new(10.0, 7.0, 7.0))
    );
    let tree = Tree::from_str(&icon_svg, &Options::default()).expect("Valid tray icon SVG");
    let mut pixmap = Pixmap::new(32, 32).expect("Failed to allocate tray icon pixmap");
    resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
    let icon = Icon::from_rgba(pixmap.data().to_vec(), 32, 32).expect("Failed to build tray icon");

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("TapTap")
        .with_icon(icon)
        .build()
        .unwrap();

    TrayControls {
        _tray: tray,
        item_active,
        item_pres,
        hotkey_items,
        size_items,
        hand_items,
        effect_items,
        sound_items,
        volume_items,
    }
}

fn hotkey_from_wparam(wparam: WPARAM) -> Option<Hotkey> {
    HOTKEY_IDS
        .iter()
        .position(|&id| id == wparam.0 as i32)
        .map(|index| HOTKEYS[index])
}

fn menu_action(event: &MenuEvent) -> Option<MenuAction> {
    menu_bindings()
        .iter()
        .find(|binding| event.id == binding.id)
        .map(|binding| binding.action)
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
            dialog.relayout(dpi_from_wparam(msg.wParam), suggested);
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
    use crate::settings::{hotkey_fields, MOD_ALT, MOD_CONTROL};
    use std::thread;
    use std::time::Duration;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};

    #[test]
    fn error_log_timestamps_are_fixed_width() {
        assert_eq!(
            format_timestamp(2026, 12, 13, 10, 4, 5),
            "2026-12-13 10:04:05"
        );
        assert_eq!(format_timestamp(1, 1, 1, 0, 0, 0), "0001-01-01 00:00:00");
    }

    #[test]
    fn a_panicking_render_worker_is_reported() {
        let mut reported = false;
        guard_render_thread(
            || std::panic::resume_unwind(Box::new(())),
            || reported = true,
        );
        assert!(reported);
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
    fn parse_percentage_trims_clamps_and_rejects_invalid_text() {
        assert_eq!(parse_percentage("100%", 50, 200), Some(100));
        assert_eq!(parse_percentage(" 75 ", 50, 200), Some(75));
        assert_eq!(parse_percentage("10%", 50, 200), Some(50));
        assert_eq!(parse_percentage("300", 50, 200), Some(200));
        assert_eq!(parse_percentage("0", 0, 100), Some(0));
        assert_eq!(parse_percentage("", 0, 100), None);
        assert_eq!(parse_percentage("abc%", 0, 100), None);
    }

    #[test]
    fn settings_buttons_act_only_on_clicks() {
        assert_eq!(
            settings_intent(ID_CLOSE, BN_CLICKED as usize),
            SettingsIntent::Close
        );
        assert_eq!(
            settings_intent(ID_CLOSE, BN_SETFOCUS as usize),
            SettingsIntent::Ignore
        );
        assert_eq!(
            settings_intent(ID_CLOSE, BN_KILLFOCUS as usize),
            SettingsIntent::Ignore
        );
        assert_eq!(
            settings_intent(ID_RESTORE_DEFAULTS, BN_CLICKED as usize),
            SettingsIntent::RestoreDefaults
        );
        assert_eq!(
            settings_intent(ID_RESTORE_DEFAULTS, BN_SETFOCUS as usize),
            SettingsIntent::Ignore
        );
        assert_eq!(
            settings_intent(ID_RESTORE_DEFAULTS, BN_KILLFOCUS as usize),
            SettingsIntent::Ignore
        );
    }

    #[test]
    fn slider_dragging_previews_and_every_other_notification_persists() {
        assert!(slider_previews(TB_THUMBTRACK as usize));
        // The high word carries the thumb position and must not matter.
        assert!(slider_previews(TB_THUMBTRACK as usize | (57 << 16)));
        for notification in [
            windows::Win32::UI::Controls::TB_LINEUP,
            windows::Win32::UI::Controls::TB_LINEDOWN,
            windows::Win32::UI::Controls::TB_PAGEUP,
            windows::Win32::UI::Controls::TB_PAGEDOWN,
            windows::Win32::UI::Controls::TB_THUMBPOSITION,
            windows::Win32::UI::Controls::TB_TOP,
            windows::Win32::UI::Controls::TB_BOTTOM,
            windows::Win32::UI::Controls::TB_ENDTRACK,
        ] {
            assert!(
                !slider_previews(notification as usize | (57 << 16)),
                "TB code {notification} should persist"
            );
        }
    }

    #[test]
    fn settings_controls_route_by_notification() {
        assert_eq!(
            settings_intent(ID_STYLE_COMBO, CBN_DROPDOWN as usize),
            SettingsIntent::ResizeDropdown(ID_STYLE_COMBO)
        );
        assert_eq!(
            settings_intent(ID_SOUND_COMBO, CBN_SELCHANGE as usize),
            SettingsIntent::ReadControls
        );
        assert_eq!(
            settings_intent(ID_EFFECT_COMBO, CBN_DROPDOWN as usize),
            SettingsIntent::ResizeDropdown(ID_EFFECT_COMBO)
        );
        assert_eq!(
            settings_intent(ID_EFFECT_COMBO, CBN_SELCHANGE as usize),
            SettingsIntent::ReadControls
        );
        assert_eq!(
            settings_intent(ID_SIZE_LABEL, EN_KILLFOCUS as usize),
            SettingsIntent::CommitEdit(ID_SIZE_LABEL)
        );
        assert_eq!(
            settings_intent(ID_SIZE_LABEL, EN_CHANGE as usize),
            SettingsIntent::Ignore
        );
        assert_eq!(
            settings_intent(ID_HOTKEY_BASE, BN_CLICKED as usize),
            SettingsIntent::StartCapture(ID_HOTKEY_BASE)
        );
        assert_eq!(
            settings_intent(ID_HOTKEY_BASE, BN_KILLFOCUS as usize),
            SettingsIntent::CancelCapture
        );
        assert_eq!(
            settings_intent(ID_HOTKEY_BASE + HOTKEYS_REGISTRY.len(), BN_CLICKED as usize),
            SettingsIntent::Ignore
        );
        assert_eq!(
            settings_intent(9999, BN_CLICKED as usize),
            SettingsIntent::Ignore
        );
    }

    #[test]
    fn capture_modifiers_follow_key_down_and_up() {
        let mut mods = Modifiers::default();
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Down(0x11)),
            Some("Ctrl+…".to_string())
        );
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Down(0x10)),
            Some("Ctrl+Shift+…".to_string())
        );
        // Auto-repeat of a held modifier changes nothing.
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Down(0x11)),
            Some("Ctrl+Shift+…".to_string())
        );
        // Releasing a modifier drops it from the set and from the label.
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Up(0x10)),
            Some("Ctrl+…".to_string())
        );
        assert_eq!(mods, Modifiers::from_bits(MOD_CONTROL));
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Up(0x11)),
            Some("Press a key…".to_string())
        );
        assert!(mods.is_empty());
        // A non-modifier key is the capture's final key, not a modifier change.
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Down(0x4B)),
            None
        );
        assert_eq!(fold_capture_modifier(&mut mods, CaptureKey::Up(0x4B)), None);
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
    fn duplicate_launch_message_names_the_running_instance() {
        assert!(duplicate_launch_message().contains("already running"));
    }

    #[test]
    fn status_text_names_the_state_and_exit_hotkey() {
        let map = HotkeyMap::default();
        let text = status_text(map);
        assert!(text.contains("Presentation Mode"));
        assert!(!text.contains("Presentation Mode On"));
        assert!(text.contains("clicks suppressed"));
        assert!(text.contains(&format_hotkey_spec(map.spec(Hotkey::TogglePresentation))));
    }

    #[test]
    fn dpi_changed_unpacks_the_new_dpi_scale() {
        // wparam carries the new DPI in both words; 120 is 125%.
        assert_eq!(
            dpi_from_wparam(WPARAM((120u32 | (120u32 << 16)) as usize)),
            1.25
        );
        assert_eq!(
            dpi_from_wparam(WPARAM((192u32 | (192u32 << 16)) as usize)),
            2.0
        );
        assert_eq!(
            dpi_from_wparam(WPARAM((96u32 | (96u32 << 16)) as usize)),
            1.0
        );
    }

    #[test]
    fn settings_controls_scale_from_96_dpi_design_units() {
        assert_eq!(
            scaled_rect(152, 38, 300, 24, 1.0),
            RECT {
                left: 152,
                top: 38,
                right: 452,
                bottom: 62
            }
        );
        assert_eq!(
            scaled_rect(152, 38, 300, 24, 1.25),
            RECT {
                left: 190,
                top: 47,
                right: 565,
                bottom: 77
            }
        );
        assert_eq!(
            scaled_rect(464, 78, 104, 24, 2.0),
            RECT {
                left: 928,
                top: 156,
                right: 1136,
                bottom: 204
            }
        );
    }

    #[test]
    fn status_pill_sits_at_the_bottom_right_of_the_pointer_monitor() {
        let primary = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(
            status_pill_rect(primary, 1.0),
            RECT {
                left: 1262,
                top: 1016,
                right: 1902,
                bottom: 1062
            }
        );
        // A monitor above and to the right, at 150%.
        let second = RECT {
            left: 1920,
            top: -200,
            right: 3840,
            bottom: 1240,
        };
        assert_eq!(
            status_pill_rect(second, 1.5),
            RECT {
                left: 2853,
                top: 1144,
                right: 3813,
                bottom: 1213
            }
        );
    }

    #[test]
    fn status_text_composites_target_color_over_the_panel() {
        let mut panel = [0u8, 0, 0, 0];
        composite_status_text(&mut panel, &[128], (255, 255, 255));
        assert_eq!(panel, [128, 128, 128, 128]);

        let mut panel = [255, 0, 0, 255];
        composite_status_text(&mut panel, &[255], (255, 255, 255));
        assert_eq!(panel, [255, 255, 255, 255]);

        let mut panel = [249, 249, 249, 255];
        composite_status_text(&mut panel, &[255], (27, 27, 27));
        assert_eq!(panel, [27, 27, 27, 255]);

        let mut panel = [10, 20, 30, 40];
        composite_status_text(&mut panel, &[0], (255, 255, 255));
        assert_eq!(panel, [10, 20, 30, 40]);
    }

    #[test]
    fn info_notification_uses_a_plain_caption() {
        assert_eq!(notify_caption(NotifyKind::Info), "TapTap");
        assert_eq!(notify_caption(NotifyKind::Failure), "TapTap - Error");
    }

    fn test_window() -> HWND {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            let class_name = w!("TapTapMessageLoopTestClass");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name,
                w!("test"),
                WS_OVERLAPPED,
                0,
                0,
                10,
                10,
                None,
                None,
                instance,
                None,
            )
            .unwrap()
        }
    }

    fn tray_window() -> HWND {
        unsafe { FindWindowW(w!("tray_icon_app"), None).expect("tray window") }
    }

    fn drain_messages() {
        loop {
            let mut msg = MSG::default();
            unsafe {
                if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).0 == 0 {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    #[test]
    fn frame_summary_reports_mean_p95_max_and_achieved_fps() {
        // Frame cost and wall interval differ: 25 ms average cost is a
        // capacity of 40 fps, but frames 40 ms apart are achieved at 25 fps.
        let line = frame_summary(&[10.0, 20.0, 30.0, 40.0], &[40.0, 40.0, 40.0]);
        assert_eq!(
            line,
            "frames=4 avg=25.00ms p95=40.00ms max=40.00ms interval=40.00ms fps=25.0"
        );
    }

    #[test]
    fn frame_summary_of_ninety_five_percent_picks_the_high_sample() {
        let mut frames: Vec<f32> = (1..=100).map(|n| n as f32).collect();
        frames.reverse();
        let line = frame_summary(&frames, &[16.0]);
        assert!(line.contains("p95=96.00ms"), "{line}");
        assert!(line.contains("max=100.00ms"), "{line}");
    }

    #[test]
    fn frame_summary_handles_empty_and_single_samples() {
        assert_eq!(frame_summary(&[], &[]), "frames=0");
        // A single painted frame has no interval yet, so no achieved fps.
        assert_eq!(
            frame_summary(&[16.0], &[]),
            "frames=1 avg=16.00ms p95=16.00ms max=16.00ms interval=n/a fps=n/a"
        );
    }

    #[test]
    fn profiler_summarizes_only_after_a_full_batch() {
        let mut profiler = FrameProfiler::default();
        for _ in 0..FrameProfiler::SUMMARY_EVERY - 1 {
            profiler.record(0.008, Some(0.016));
        }
        assert!(!profiler.should_summarize());
        profiler.record(0.008, Some(0.016));
        assert!(profiler.should_summarize());
        let line = profiler.summarize();
        assert!(line.starts_with("frames=600"), "{line}");
        assert!(line.contains("fps=62.5"), "{line}");
        assert!(!profiler.should_summarize(), "summarize drains the samples");
    }

    #[test]
    fn flush_reports_a_partial_batch_once() {
        let mut profiler = FrameProfiler::default();
        assert_eq!(profiler.flush(), None, "nothing pending, nothing written");
        profiler.record(0.008, None);
        let line = profiler.flush().expect("a partial batch is flushed");
        assert!(line.starts_with("frames=1"), "{line}");
        assert!(line.contains("fps=n/a"), "{line}");
        assert_eq!(profiler.flush(), None, "flush drains the samples");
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

    #[test]
    fn an_inactive_overlay_waits_with_the_backstop_timeout() {
        assert_eq!(
            frame_decision(false, true, true, true),
            FrameDecision::WaitForWake
        );
        assert_eq!(blocking_timeout(false, None), IDLE_BACKSTOP);
        assert_eq!(
            blocking_timeout(false, Some(Duration::from_millis(900))),
            IDLE_BACKSTOP
        );
    }

    #[test]
    fn an_active_overlay_wakes_in_time_to_reassert_topmost() {
        // Fresh topmost: block for the remaining period, still bounded by the backstop.
        assert_eq!(blocking_timeout(true, Some(Duration::ZERO)), TOPMOST_PERIOD);
        assert_eq!(
            blocking_timeout(true, Some(Duration::from_millis(400))),
            Duration::from_millis(600)
        );
        // Overdue (or never asserted): wake at once to re-assert it.
        assert_eq!(
            blocking_timeout(true, Some(Duration::from_secs(2))),
            Duration::ZERO
        );
        assert_eq!(blocking_timeout(true, None), Duration::ZERO);
        // Never waits longer than the backstop.
        for age in [0, 250, 999, 1000, 5000] {
            assert!(blocking_timeout(true, Some(Duration::from_millis(age))) <= IDLE_BACKSTOP);
        }
    }

    #[test]
    fn a_settled_scene_waits_but_the_first_frame_paints() {
        assert_eq!(
            frame_decision(true, false, false, true),
            FrameDecision::WaitForWake
        );
        // The first frame always paints, even with nothing moving.
        assert_eq!(
            frame_decision(true, false, false, false),
            FrameDecision::Paint
        );
    }

    #[test]
    fn motion_or_change_paints_unpaced() {
        assert_eq!(
            frame_decision(true, true, false, true),
            FrameDecision::Paint
        );
        assert_eq!(
            frame_decision(true, false, true, true),
            FrameDecision::Paint
        );
    }

    #[test]
    fn every_hand_style_has_a_menu_binding() {
        let bindings = menu_bindings();
        for (index, style) in HAND_STYLES.iter().enumerate() {
            let action = MenuAction::SetHand(HandStyle::from_index(index as u8));
            assert!(bindings.iter().any(|binding| {
                binding.group == MenuGroup::HandStyle
                    && binding.action == action
                    && binding.id == style.menu_id
                    && binding.label() == style.label
            }));
        }
    }

    #[test]
    fn every_tap_effect_has_a_menu_binding() {
        let bindings = menu_bindings();
        for (index, effect) in TAP_EFFECTS.iter().enumerate() {
            let action = MenuAction::SetTapEffect(TapEffect::from_index(index as u8));
            assert!(bindings.iter().any(|binding| {
                binding.group == MenuGroup::TapEffect
                    && binding.action == action
                    && binding.id == effect.menu_id
                    && binding.label() == effect.label
            }));
        }
    }

    #[test]
    fn every_sound_has_a_menu_binding() {
        let bindings = menu_bindings();
        for (index, sound) in CLICK_SOUNDS.iter().enumerate() {
            let action = MenuAction::SetSound(SoundPreset::from_index(index).unwrap());
            assert!(bindings.iter().any(|binding| {
                binding.group == MenuGroup::ClickSound
                    && binding.action == action
                    && binding.id == sound.menu_id
                    && binding.label() == sound.label
            }));
        }
    }

    #[test]
    fn menu_checks_follow_the_state_they_are_built_from() {
        let custom = OverlayStateSnapshot {
            presentation: true,
            scale_pct: 135,
            hand_style: HandStyle::GINGERBREAD,
            tap_effect: TapEffect::WINTER,
            sound: SoundPreset::from_id("bell").unwrap(),
            volume: 25,
            ..Default::default()
        };
        assert!(initially_checked(MenuAction::SetScale(135), custom));
        assert!(!initially_checked(MenuAction::SetScale(100), custom));
        assert!(initially_checked(
            MenuAction::SetHand(HandStyle::GINGERBREAD),
            custom
        ));
        assert!(!initially_checked(
            MenuAction::SetHand(HandStyle::from_index(0)),
            custom
        ));
        assert!(initially_checked(
            MenuAction::SetTapEffect(TapEffect::WINTER),
            custom
        ));
        assert!(!initially_checked(
            MenuAction::SetTapEffect(TapEffect::COMIC),
            custom
        ));
        assert!(initially_checked(
            MenuAction::SetSound(SoundPreset::from_id("bell").unwrap()),
            custom
        ));
        assert!(!initially_checked(
            MenuAction::SetSound(SoundPreset::from_id("wood").unwrap()),
            custom
        ));
        assert!(initially_checked(MenuAction::SetVolume(25), custom));
        assert!(!initially_checked(MenuAction::SetVolume(100), custom));
        assert!(initially_checked(MenuAction::ToggleActive, custom));
        assert!(initially_checked(MenuAction::TogglePresentation, custom));
        assert!(!initially_checked(MenuAction::ScaleUp, custom));
        assert!(!initially_checked(MenuAction::OpenSettings, custom));
        assert!(!initially_checked(MenuAction::Quit, custom));
    }

    #[test]
    fn the_default_choices_are_the_checked_rows() {
        let state = OverlayStateSnapshot::default();
        let checked: Vec<&str> = menu_bindings()
            .iter()
            .filter(|binding| initially_checked(binding.action, state))
            .map(|binding| binding.id)
            .collect();
        assert_eq!(
            checked,
            [
                "active",
                "scale-100",
                "volume-100",
                "hand-classic",
                "effect-comic",
                "sound-wood"
            ]
        );
    }

    #[test]
    fn menu_bindings_map_every_item_to_an_action() {
        for binding in menu_bindings() {
            let event = MenuEvent {
                id: MenuId::new(binding.id),
            };
            assert_eq!(menu_action(&event), Some(binding.action));
        }
    }

    fn quit_command_id(hwnd: HWND) -> u32 {
        let quit_id = menu_binding(MenuAction::Quit).id;
        for id in 1000..1200u32 {
            unsafe {
                let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(id as usize), LPARAM(0));
            }
            drain_messages();
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == quit_id {
                    return id;
                }
            }
        }
        panic!("quit menu command id not found");
    }

    #[test]
    #[ignore = "desktop GUI probe"]
    fn settings_edit_vertical_centering_probe() {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            let class_name = w!("TapTapSettingsProbeClass");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: instance,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let mut dialog =
                SettingsDialog::new(class_name, instance, Settings::default()).unwrap();
            dialog.show();

            let mut msg = MSG::default();
            for _ in 0..50 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                thread::sleep(Duration::from_millis(5));
            }

            let edit = dialog.size_label;
            let mut client = RECT::default();
            let _ = GetClientRect(edit, &mut client);
            let w = client.right - client.left;
            let h = client.bottom - client.top;

            let mut em_rect = RECT::default();
            SendMessageW(
                edit,
                0x00B2, // EM_GETRECT
                WPARAM(0),
                LPARAM(&mut em_rect as *mut RECT as isize),
            );

            let hdc_edit = GetDC(edit);
            let old_font = SelectObject(hdc_edit, dialog.font);
            let mut tm = TEXTMETRICW::default();
            let _ = GetTextMetricsW(hdc_edit, &mut tm);
            let _ = SelectObject(hdc_edit, old_font);

            let mem_dc = CreateCompatibleDC(hdc_edit);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                HANDLE::default(),
                0,
            )
            .unwrap();
            let old_bmp = SelectObject(mem_dc, bmp);
            let _ = SendMessageW(
                edit,
                WM_PRINT,
                WPARAM(mem_dc.0 as usize),
                LPARAM((PRF_CLIENT | PRF_ERASEBKGND) as isize),
            );

            let bytes = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
            let bg_idx = ((2 * w + 4) * 4) as usize;
            let bg = (bytes[bg_idx], bytes[bg_idx + 1], bytes[bg_idx + 2]);
            let mut first_row: Option<i32> = None;
            let mut last_row: Option<i32> = None;
            for y in 2..(h - 2) {
                for x in 4..(w - 4) {
                    let idx = ((y * w + x) * 4) as usize;
                    let diff_px = (bytes[idx] as i32 - bg.0 as i32).abs()
                        + (bytes[idx + 1] as i32 - bg.1 as i32).abs()
                        + (bytes[idx + 2] as i32 - bg.2 as i32).abs();
                    if diff_px > 30 {
                        if first_row.is_none() {
                            first_row = Some(y);
                        }
                        last_row = Some(y);
                        break;
                    }
                }
            }

            let _ = SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(edit, hdc_edit);

            let first = first_row.unwrap_or(-1);
            let last = last_row.unwrap_or(-1);
            let top_margin = first;
            let bottom_margin = h - 1 - last;
            let margin_diff = (top_margin - bottom_margin).abs();
            println!(
                "client={w}x{h} tm=(H:{},A:{},D:{},IL:{}) EM_GETRECT=({},{},{},{}) inkRows={first}..{last} topMargin={top_margin} bottomMargin={bottom_margin} diff={margin_diff}",
                tm.tmHeight,
                tm.tmAscent,
                tm.tmDescent,
                tm.tmInternalLeading,
                em_rect.left,
                em_rect.top,
                em_rect.right,
                em_rect.bottom,
            );
            assert!(first >= 0 && margin_diff <= 1);
        }
    }

    #[test]
    fn menu_quit_event_is_delivered_on_the_first_message() {
        let hwnd = test_window();
        init_preferred_app_mode();
        let controls = create_tray_icon();
        let tray_hwnd = tray_window();
        let quit_id = quit_command_id(tray_hwnd);
        let mut platform = Win32Platform::new(
            hwnd,
            controls,
            POINT { x: 500, y: 500 },
            Arc::new(OverlayState::new()),
            None,
            Vec::new(),
            None,
        );

        let thread_id = unsafe { GetCurrentThreadId() };
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            unsafe {
                let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        });

        unsafe {
            let _ = PostMessageW(tray_hwnd, WM_COMMAND, WPARAM(quit_id as usize), LPARAM(0));
        }

        let event = platform.next_event();
        assert!(
            matches!(event, Some(Event::Menu(MenuAction::Quit))),
            "got {event:?}"
        );
    }
}
