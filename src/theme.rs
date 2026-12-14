//! Theme detection and palettes: light/dark/high-contrast modes, the
//! uxtheme ordinal helpers and the user notification message box.

use crate::platform::NotifyKind;
use std::sync::{Once, OnceLock};
use windows::core::{s, w, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    GetSysColor, COLOR_BTNFACE, COLOR_BTNTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::*;

pub(crate) fn colorref_to_rgb(color: u32) -> (u8, u8, u8) {
    (
        (color & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        ((color >> 16) & 0xFF) as u8,
    )
}

pub(crate) fn rgb_to_colorref(rgb: (u8, u8, u8)) -> COLORREF {
    COLORREF((rgb.0 as u32) | ((rgb.1 as u32) << 8) | ((rgb.2 as u32) << 16))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThemeMode {
    Light,
    Dark,
    HighContrast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThemePalette {
    pub(crate) window_bg: (u8, u8, u8),
    pub(crate) text_fg: (u8, u8, u8),
    pub(crate) warning_fg: (u8, u8, u8),
    pub(crate) pill_bg: (u8, u8, u8, u8),
    pub(crate) pill_border: (u8, u8, u8, u8),
    pub(crate) pill_text: (u8, u8, u8),
}

pub(crate) fn palette_for_mode(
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

pub(crate) fn active_palette(mode: ThemeMode) -> ThemePalette {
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

pub(crate) fn init_preferred_app_mode() {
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

pub(crate) fn is_high_contrast() -> bool {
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

pub(crate) fn apps_use_dark_mode() -> bool {
    static QUERY: OnceLock<Option<ShouldAppsUseDarkMode>> = OnceLock::new();
    QUERY
        .get_or_init(|| uxtheme_proc(132))
        .map(|query| unsafe { query() != 0 })
        .unwrap_or(false)
}

pub(crate) fn resolve_theme_mode() -> ThemeMode {
    if is_high_contrast() {
        ThemeMode::HighContrast
    } else if apps_use_dark_mode() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

pub(crate) fn allow_dark_mode(hwnd: HWND, dark: bool) {
    static ALLOW: OnceLock<Option<AllowDarkModeForWindow>> = OnceLock::new();
    init_preferred_app_mode();
    if let Some(allow) = ALLOW.get_or_init(|| uxtheme_proc(133)) {
        unsafe {
            allow(hwnd, dark as i32);
        }
    }
}

pub(crate) fn set_window_theme(hwnd: HWND, subapp: &str, subid: Option<&str>) {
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

pub(crate) fn set_title_bar_theme(hwnd: HWND, dark: bool) {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowChrome {
    pub(crate) corner_preference: DWM_WINDOW_CORNER_PREFERENCE,
    pub(crate) backdrop: DWM_SYSTEMBACKDROP_TYPE,
    pub(crate) frame_margins: MARGINS,
    pub(crate) requests_mica: bool,
}

pub(crate) fn window_chrome_for_mode(mode: ThemeMode) -> WindowChrome {
    match mode {
        ThemeMode::Light | ThemeMode::Dark => WindowChrome {
            corner_preference: DWMWCP_ROUND,
            backdrop: DWMSBT_MAINWINDOW,
            frame_margins: MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            },
            requests_mica: true,
        },
        ThemeMode::HighContrast => WindowChrome {
            corner_preference: DWMWCP_ROUND,
            backdrop: DWMSBT_NONE,
            frame_margins: MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 0,
                cyBottomHeight: 0,
            },
            requests_mica: false,
        },
    }
}

/// Applies Windows 11 rounded corners and Mica backdrop for `mode`, returning
/// `true` only when Mica is requested and both the backdrop attribute and
/// full-client frame extension succeed. Failures are ignored so Windows 10 and
/// High Contrast fall back cleanly to a solid palette background.
pub(crate) fn apply_window_chrome(hwnd: HWND, mode: ThemeMode) -> bool {
    let chrome = window_chrome_for_mode(mode);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &chrome.corner_preference as *const DWM_WINDOW_CORNER_PREFERENCE
                as *const std::ffi::c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );

        let backdrop_ok = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &chrome.backdrop as *const DWM_SYSTEMBACKDROP_TYPE as *const std::ffi::c_void,
            std::mem::size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
        .is_ok();

        if chrome.requests_mica {
            if !backdrop_ok {
                return false;
            }
            DwmExtendFrameIntoClientArea(hwnd, &chrome.frame_margins).is_ok()
        } else {
            let _ = DwmExtendFrameIntoClientArea(hwnd, &chrome.frame_margins);
            false
        }
    }
}

pub(crate) fn wide_text(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn notify_caption(kind: NotifyKind) -> &'static str {
    match kind {
        NotifyKind::Failure => "TapTap - Error",
        NotifyKind::Info => "TapTap",
    }
}

pub(crate) fn notify_user(kind: NotifyKind, text: &str) {
    if cfg!(debug_assertions) && kind == NotifyKind::Failure {
        eprintln!("TapTap: {text}");
    }
    let wide = wide_text(text);
    let caption = wide_text(notify_caption(kind));
    let style = match kind {
        NotifyKind::Failure => MB_OK | MB_ICONERROR,
        NotifyKind::Info => MB_OK | MB_ICONINFORMATION,
    };
    unsafe {
        let _ = MessageBoxW(None, PCWSTR(wide.as_ptr()), PCWSTR(caption.as_ptr()), style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_text_is_nul_terminated_utf16() {
        assert_eq!(wide_text("A·"), [0x41, 0xB7, 0]);
        assert_eq!(wide_text(""), [0]);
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
    fn info_notification_uses_a_plain_caption() {
        assert_eq!(notify_caption(NotifyKind::Info), "TapTap");
        assert_eq!(notify_caption(NotifyKind::Failure), "TapTap - Error");
    }

    #[test]
    fn light_and_dark_modes_request_mica_and_rounded_corners() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let chrome = window_chrome_for_mode(mode);
            assert!(chrome.requests_mica);
            assert_eq!(chrome.corner_preference, DWMWCP_ROUND);
            assert_eq!(chrome.backdrop, DWMSBT_MAINWINDOW);
            assert_eq!(
                chrome.frame_margins,
                MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                }
            );
        }
    }

    #[test]
    fn high_contrast_mode_disables_mica_and_resets_frame_margins() {
        let chrome = window_chrome_for_mode(ThemeMode::HighContrast);
        assert!(!chrome.requests_mica);
        assert_eq!(chrome.corner_preference, DWMWCP_ROUND);
        assert_eq!(chrome.backdrop, DWMSBT_NONE);
        assert_eq!(
            chrome.frame_margins,
            MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 0,
                cyBottomHeight: 0,
            }
        );
    }

    #[test]
    fn apply_window_chrome_treats_dwm_failures_as_non_fatal_fallback() {
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::HighContrast] {
            assert!(!apply_window_chrome(HWND::default(), mode));
        }
    }
}
