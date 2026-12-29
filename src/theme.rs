//! Theme detection and palettes: light/dark/high-contrast modes, the
//! uxtheme ordinal helpers and the user notification message box.

use crate::platform::NotifyKind;
use std::sync::{Once, OnceLock};
use windows::core::{s, w, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, ERROR_SUCCESS, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmGetColorizationColor, DwmSetWindowAttribute,
    DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWM_SYSTEMBACKDROP_TYPE,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    EnumFontFamiliesExW, GetDC, GetSysColor, ReleaseDC, COLOR_BTNFACE, COLOR_BTNTEXT,
    COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT,
    DEFAULT_CHARSET, LOGFONTW, TEXTMETRICW,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
};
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

/// WCAG 2.1 relative luminance for an sRGB triple in `0.0..=1.0`.
pub(crate) fn relative_luminance(rgb: (u8, u8, u8)) -> f32 {
    fn linearize(channel: u8) -> f32 {
        let s = channel as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linearize(rgb.0) + 0.7152 * linearize(rgb.1) + 0.0722 * linearize(rgb.2)
}

/// Returns pure black or pure white, whichever has the higher WCAG contrast
/// ratio against `background`.
pub(crate) fn contrasting_text_color(background: (u8, u8, u8)) -> (u8, u8, u8) {
    let lum = relative_luminance(background);
    let contrast_white = 1.05 / (lum + 0.05);
    let contrast_black = (lum + 0.05) / 0.05;
    if contrast_black > contrast_white {
        (0, 0, 0)
    } else {
        (255, 255, 255)
    }
}

fn blend_rgb(base: (u8, u8, u8), target: (u8, u8, u8), amount_pct: u16) -> (u8, u8, u8) {
    let mix = |a: u8, b: u8| -> u8 {
        let keep = 100 - amount_pct;
        ((a as u16 * keep + b as u16 * amount_pct + 50) / 100) as u8
    };
    (
        mix(base.0, target.0),
        mix(base.1, target.1),
        mix(base.2, target.2),
    )
}

/// Derives `(hover, pressed)` shades from the active accent color.
pub(crate) fn accent_shades(accent: (u8, u8, u8), dark: bool) -> ((u8, u8, u8), (u8, u8, u8)) {
    if dark {
        let surface = (32, 32, 32);
        (
            blend_rgb(accent, surface, 10),
            blend_rgb(accent, surface, 20),
        )
    } else {
        (
            blend_rgb(accent, (255, 255, 255), 10),
            blend_rgb(accent, (0, 0, 0), 15),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThemeMode {
    Light,
    Dark,
    HighContrast,
}

/// Decodes a `0xAARRGGBB` color (such as `DwmGetColorizationColor`) into RGB.
pub(crate) fn argb_to_rgb(argb: u32) -> (u8, u8, u8) {
    (
        ((argb >> 16) & 0xFF) as u8,
        ((argb >> 8) & 0xFF) as u8,
        (argb & 0xFF) as u8,
    )
}

/// Parses the 32-byte `AccentPalette` registry value (8 × 4-byte RGBA ramp)
/// and picks the WinUI primary accent entry for `mode`: Dark1 (index 4) for
/// Light mode, Light2 (index 1) for Dark mode.
pub(crate) fn parse_accent_palette(bytes: &[u8], mode: ThemeMode) -> Option<(u8, u8, u8)> {
    if bytes.len() < 32 {
        return None;
    }
    let index = match mode {
        ThemeMode::Light => 4,
        ThemeMode::Dark => 1,
        ThemeMode::HighContrast => return None,
    };
    let offset = index * 4;
    Some((bytes[offset], bytes[offset + 1], bytes[offset + 2]))
}

fn adjust_accent_for_mode(rgb: (u8, u8, u8), mode: ThemeMode) -> (u8, u8, u8) {
    if mode == ThemeMode::Dark && relative_luminance(rgb) < 0.18 {
        blend_rgb(rgb, (255, 255, 255), 35)
    } else {
        rgb
    }
}

/// Parses `AccentColorMenu` (`0xAABBGGRR`) and lifts very dark accents so they
/// remain legible on Dark mode surfaces.
pub(crate) fn accent_from_color_menu(abgr: u32, mode: ThemeMode) -> (u8, u8, u8) {
    adjust_accent_for_mode(colorref_to_rgb(abgr), mode)
}

fn default_accent(mode: ThemeMode) -> (u8, u8, u8) {
    match mode {
        ThemeMode::Dark => (96, 205, 255),
        ThemeMode::Light | ThemeMode::HighContrast => (0, 103, 192),
    }
}

fn read_system_accent(mode: ThemeMode) -> (u8, u8, u8) {
    const ACCENT_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent");
    unsafe {
        let mut buf = [0u8; 32];
        let mut size = buf.len() as u32;
        if RegGetValueW(
            HKEY_CURRENT_USER,
            ACCENT_KEY,
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            Some(&mut size),
        ) == ERROR_SUCCESS
        {
            if let Some(rgb) = parse_accent_palette(&buf[..size as usize], mode) {
                return rgb;
            }
        }

        let mut dword: u32 = 0;
        let mut dword_size = std::mem::size_of::<u32>() as u32;
        if RegGetValueW(
            HKEY_CURRENT_USER,
            ACCENT_KEY,
            w!("AccentColorMenu"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut dword as *mut u32 as *mut std::ffi::c_void),
            Some(&mut dword_size),
        ) == ERROR_SUCCESS
        {
            return accent_from_color_menu(dword, mode);
        }

        let mut color = 0u32;
        let mut opaque = BOOL(0);
        if DwmGetColorizationColor(&mut color, &mut opaque).is_ok() {
            return adjust_accent_for_mode(argb_to_rgb(color), mode);
        }
    }
    default_accent(mode)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SystemColors {
    pub(crate) window: (u8, u8, u8),
    pub(crate) window_text: (u8, u8, u8),
    pub(crate) btn_face: (u8, u8, u8),
    pub(crate) btn_text: (u8, u8, u8),
    pub(crate) highlight: (u8, u8, u8),
    pub(crate) highlight_text: (u8, u8, u8),
    pub(crate) gray_text: (u8, u8, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThemePalette {
    pub(crate) window_bg: (u8, u8, u8),
    pub(crate) text_fg: (u8, u8, u8),
    pub(crate) warning_fg: (u8, u8, u8),
    pub(crate) card_bg: (u8, u8, u8),
    pub(crate) card_border: (u8, u8, u8),
    pub(crate) row_border: (u8, u8, u8),
    pub(crate) accent: (u8, u8, u8),
    pub(crate) accent_hover: (u8, u8, u8),
    pub(crate) accent_pressed: (u8, u8, u8),
    pub(crate) accent_text: (u8, u8, u8),
    pub(crate) muted_fg: (u8, u8, u8),
    pub(crate) control_bg: (u8, u8, u8),
    pub(crate) control_border: (u8, u8, u8),
    pub(crate) control_hover: (u8, u8, u8),
    pub(crate) track_bg: (u8, u8, u8),
    pub(crate) keycap_bg: (u8, u8, u8),
    pub(crate) keycap_border: (u8, u8, u8),
    pub(crate) pill_bg: (u8, u8, u8, u8),
    pub(crate) pill_border: (u8, u8, u8, u8),
    pub(crate) pill_text: (u8, u8, u8),
}

pub(crate) fn palette_for_mode(
    mode: ThemeMode,
    sys: SystemColors,
    user_accent: (u8, u8, u8),
) -> ThemePalette {
    match mode {
        ThemeMode::Light => {
            let (accent_hover, accent_pressed) = accent_shades(user_accent, false);
            ThemePalette {
                window_bg: (243, 243, 243),
                text_fg: (27, 27, 27),
                warning_fg: (196, 43, 28),
                card_bg: (255, 255, 255),
                card_border: (229, 229, 229),
                row_border: (240, 240, 240),
                accent: user_accent,
                accent_hover,
                accent_pressed,
                accent_text: contrasting_text_color(user_accent),
                muted_fg: (97, 97, 97),
                control_bg: (251, 251, 251),
                control_border: (214, 214, 214),
                control_hover: (236, 236, 236),
                track_bg: (226, 226, 226),
                keycap_bg: (246, 246, 246),
                keycap_border: (212, 212, 212),
                pill_bg: (249, 249, 249, 235),
                pill_border: (0, 0, 0, 28),
                pill_text: (27, 27, 27),
            }
        }
        ThemeMode::Dark => {
            let (accent_hover, accent_pressed) = accent_shades(user_accent, true);
            ThemePalette {
                window_bg: (32, 32, 32),
                text_fg: (255, 255, 255),
                warning_fg: (255, 153, 164),
                card_bg: (43, 43, 43),
                card_border: (58, 58, 58),
                row_border: (56, 56, 56),
                accent: user_accent,
                accent_hover,
                accent_pressed,
                accent_text: contrasting_text_color(user_accent),
                muted_fg: (166, 166, 166),
                control_bg: (50, 50, 50),
                control_border: (63, 63, 63),
                control_hover: (56, 56, 56),
                track_bg: (69, 69, 69),
                keycap_bg: (51, 51, 51),
                keycap_border: (68, 68, 68),
                pill_bg: (44, 44, 44, 230),
                pill_border: (255, 255, 255, 36),
                pill_text: (245, 245, 245),
            }
        }
        ThemeMode::HighContrast => ThemePalette {
            window_bg: sys.window,
            text_fg: sys.window_text,
            warning_fg: sys.window_text,
            card_bg: sys.window,
            card_border: sys.window_text,
            row_border: sys.window_text,
            accent: sys.highlight,
            accent_hover: sys.highlight,
            accent_pressed: sys.highlight,
            accent_text: sys.highlight_text,
            muted_fg: sys.gray_text,
            control_bg: sys.btn_face,
            control_border: sys.btn_text,
            control_hover: sys.highlight,
            track_bg: sys.btn_face,
            keycap_bg: sys.btn_face,
            keycap_border: sys.btn_text,
            pill_bg: (sys.btn_face.0, sys.btn_face.1, sys.btn_face.2, 235),
            pill_border: (sys.btn_text.0, sys.btn_text.1, sys.btn_text.2, 255),
            pill_text: sys.btn_text,
        },
    }
}

pub(crate) fn active_palette(mode: ThemeMode) -> ThemePalette {
    let sys = unsafe {
        SystemColors {
            window: colorref_to_rgb(GetSysColor(COLOR_WINDOW)),
            window_text: colorref_to_rgb(GetSysColor(COLOR_WINDOWTEXT)),
            btn_face: colorref_to_rgb(GetSysColor(COLOR_BTNFACE)),
            btn_text: colorref_to_rgb(GetSysColor(COLOR_BTNTEXT)),
            highlight: colorref_to_rgb(GetSysColor(COLOR_HIGHLIGHT)),
            highlight_text: colorref_to_rgb(GetSysColor(COLOR_HIGHLIGHTTEXT)),
            gray_text: colorref_to_rgb(GetSysColor(COLOR_GRAYTEXT)),
        }
    };
    let user_accent = if mode == ThemeMode::HighContrast {
        (0, 0, 0)
    } else {
        read_system_accent(mode)
    };
    palette_for_mode(mode, sys, user_accent)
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

pub(crate) fn is_font_family_available(family: &str) -> bool {
    unsafe extern "system" fn enum_proc(
        _lpelfe: *const LOGFONTW,
        _lpntme: *const TEXTMETRICW,
        _font_type: u32,
        lparam: LPARAM,
    ) -> i32 {
        let found = &mut *(lparam.0 as *mut bool);
        *found = true;
        0
    }

    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return false;
        }
        let mut lf = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        for (dst, src) in lf.lfFaceName.iter_mut().zip(family.encode_utf16()) {
            *dst = src;
        }
        let mut found = false;
        EnumFontFamiliesExW(
            hdc,
            &lf,
            Some(enum_proc),
            LPARAM(&mut found as *mut bool as isize),
            0,
        );
        let _ = ReleaseDC(None, hdc);
        found
    }
}

/// Returns `"Segoe UI Variable Text"` when installed (Windows 11), falling
/// back to `"Segoe UI"` on Windows 10 so `CreateFontW` never substitutes `Arial`.
pub(crate) fn ui_text_font_face() -> &'static str {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    if *AVAILABLE.get_or_init(|| is_font_family_available("Segoe UI Variable Text")) {
        "Segoe UI Variable Text"
    } else {
        "Segoe UI"
    }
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
        let sys = SystemColors {
            window: (0, 0, 0),
            window_text: (255, 255, 0),
            btn_face: (16, 16, 16),
            btn_text: (0, 255, 255),
            highlight: (26, 235, 255),
            highlight_text: (0, 0, 0),
            gray_text: (63, 242, 63),
        };
        let light_accent = (0, 103, 192);
        let dark_accent = (96, 205, 255);
        let ignored_hc_accent = (255, 0, 255);

        let light = palette_for_mode(ThemeMode::Light, sys, light_accent);
        let dark = palette_for_mode(ThemeMode::Dark, sys, dark_accent);
        let hc = palette_for_mode(ThemeMode::HighContrast, sys, ignored_hc_accent);

        assert!(light.window_bg.0 > 200 && light.text_fg.0 < 50);
        assert_eq!(light.card_bg, (255, 255, 255));
        assert!(light.card_border.0 > 200 && light.row_border.0 > 200);
        assert!(light.muted_fg.0 > light.text_fg.0 && light.muted_fg.0 < light.window_bg.0);
        assert_eq!(light.accent, light_accent);
        assert_eq!(light.accent_text, (255, 255, 255));
        assert_ne!(light.accent_hover, light.accent);
        assert_ne!(light.accent_pressed, light.accent);
        assert!(light.control_bg.0 > 240 && light.control_border.0 > 180);
        assert!(light.control_hover.0 > 200 && light.track_bg.0 > 200);
        assert!(light.keycap_bg.0 > 230 && light.keycap_border.0 > 180);

        assert!(dark.window_bg.0 < 50 && dark.text_fg.0 > 200);
        assert_eq!(dark.card_bg, (43, 43, 43));
        assert!(dark.card_border.0 > dark.card_bg.0 && dark.row_border.0 > dark.card_bg.0);
        assert!(dark.muted_fg.0 < dark.text_fg.0 && dark.muted_fg.0 > dark.card_bg.0);
        assert_eq!(dark.accent, dark_accent);
        assert_eq!(dark.accent_text, (0, 0, 0));
        assert_ne!(dark.accent_hover, dark.accent);
        assert_ne!(dark.accent_pressed, dark.accent);
        assert!(dark.control_bg.0 < 70 && dark.control_border.0 < 80);
        assert!(dark.control_hover.0 < 80 && dark.track_bg.0 < 90);
        assert!(dark.keycap_bg.0 < 70 && dark.keycap_border.0 < 85);

        assert_eq!(hc.window_bg, sys.window);
        assert_eq!(hc.text_fg, sys.window_text);
        assert_eq!(hc.card_bg, sys.window);
        assert_eq!(hc.card_border, sys.window_text);
        assert_eq!(hc.row_border, sys.window_text);
        assert_eq!(hc.muted_fg, sys.gray_text);
        assert_eq!(hc.accent, sys.highlight);
        assert_eq!(hc.accent_hover, sys.highlight);
        assert_eq!(hc.accent_pressed, sys.highlight);
        assert_eq!(hc.accent_text, sys.highlight_text);
        assert_ne!(hc.accent, ignored_hc_accent);
        assert_eq!(hc.control_bg, sys.btn_face);
        assert_eq!(hc.control_border, sys.btn_text);
        assert_eq!(hc.control_hover, sys.highlight);
        assert_eq!(hc.track_bg, sys.btn_face);
        assert_eq!(hc.keycap_bg, sys.btn_face);
        assert_eq!(hc.keycap_border, sys.btn_text);
        assert_eq!(hc.pill_text, sys.btn_text);
        assert_eq!(
            hc.pill_bg,
            (sys.btn_face.0, sys.btn_face.1, sys.btn_face.2, 235)
        );
    }

    #[test]
    fn accent_palette_bytes_select_mode_appropriate_ramp_entry() {
        // Real 32-byte Windows 11 AccentPalette RGBA ramp (8 x 4 bytes).
        #[rustfmt::skip]
        let ramp: [u8; 32] = [
            0x99, 0xEB, 0xFF, 0xFF, // 0: Light3
            0x4C, 0xC2, 0xFF, 0xFF, // 1: Light2 (Dark primary)
            0x00, 0x91, 0xF8, 0xFF, // 2: Light1
            0x00, 0x78, 0xD4, 0xFF, // 3: Base
            0x00, 0x67, 0xC0, 0xFF, // 4: Dark1 (Light primary)
            0x00, 0x3E, 0x92, 0xFF, // 5: Dark2
            0x00, 0x1A, 0x68, 0xFF, // 6: Dark3
            0xF7, 0x63, 0x0C, 0xFF, // 7: Complementary
        ];
        assert_eq!(
            parse_accent_palette(&ramp, ThemeMode::Light),
            Some((0x00, 0x67, 0xC0))
        );
        assert_eq!(
            parse_accent_palette(&ramp, ThemeMode::Dark),
            Some((0x4C, 0xC2, 0xFF))
        );
        assert_eq!(parse_accent_palette(&ramp, ThemeMode::HighContrast), None);
        assert_eq!(parse_accent_palette(&ramp[..16], ThemeMode::Light), None);
    }

    #[test]
    fn fallback_accent_decoders_handle_abgr_and_argb_byte_orders() {
        // AccentColorMenu stores 0xAABBGGRR.
        assert_eq!(
            accent_from_color_menu(0xFFD4_7800, ThemeMode::Light),
            (0x00, 0x78, 0xD4)
        );
        // Very dark accent is lifted in Dark mode so it stays readable on #2B2B2B.
        let lifted = accent_from_color_menu(0xFF50_2000, ThemeMode::Dark);
        assert!(relative_luminance(lifted) > relative_luminance((0x00, 0x20, 0x50)));
        // DwmGetColorizationColor stores 0xAARRGGBB.
        assert_eq!(argb_to_rgb(0xC400_78D4), (0x00, 0x78, 0xD4));
    }

    #[test]
    fn info_notification_uses_a_plain_caption() {
        assert_eq!(notify_caption(NotifyKind::Info), "TapTap");
        assert_eq!(notify_caption(NotifyKind::Failure), "TapTap - Error");
    }

    #[test]
    fn accent_text_contrast_picks_white_on_dark_and_black_on_light() {
        // Dark accents need white text for readability.
        assert_eq!(contrasting_text_color((0, 103, 192)), (255, 255, 255));
        assert_eq!(contrasting_text_color((0, 62, 146)), (255, 255, 255));
        assert_eq!(contrasting_text_color((0, 0, 0)), (255, 255, 255));
        assert_eq!(contrasting_text_color((136, 23, 152)), (255, 255, 255));
        // Light/bright accents need black text for readability.
        assert_eq!(contrasting_text_color((96, 205, 255)), (0, 0, 0));
        assert_eq!(contrasting_text_color((76, 194, 255)), (0, 0, 0));
        assert_eq!(contrasting_text_color((255, 255, 0)), (0, 0, 0));
        assert_eq!(contrasting_text_color((255, 255, 255)), (0, 0, 0));
    }

    #[test]
    fn accent_shades_produce_distinct_hover_and_pressed_colors() {
        let light_accent = (0, 103, 192);
        let (light_hover, light_pressed) = accent_shades(light_accent, false);
        assert_ne!(light_hover, light_accent);
        assert_ne!(light_pressed, light_accent);
        assert_ne!(light_hover, light_pressed);
        // Light mode hover lifts slightly brighter, pressed deepens darker.
        assert!(relative_luminance(light_hover) > relative_luminance(light_accent));
        assert!(relative_luminance(light_pressed) < relative_luminance(light_accent));

        let dark_accent = (76, 194, 255);
        let (dark_hover, dark_pressed) = accent_shades(dark_accent, true);
        assert_ne!(dark_hover, dark_accent);
        assert_ne!(dark_pressed, dark_accent);
        assert_ne!(dark_hover, dark_pressed);
        // Dark mode hover and pressed step progressively toward the dark surface.
        assert!(relative_luminance(dark_hover) < relative_luminance(dark_accent));
        assert!(relative_luminance(dark_pressed) < relative_luminance(dark_hover));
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
