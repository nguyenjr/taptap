//! The Settings dialog: window, native child controls, hotkey capture and the
//! message routing that turns them into `Event`s.

use crate::hand_art::{HandStyle, HAND_STYLES};
use crate::platform::{hotkey_binding, hotkey_from_id, Event, Hotkey, HOTKEYS_REGISTRY};
use crate::settings::{
    format_hotkey_spec, format_modifiers, modifier_flag_for_key, HotkeyMap, HotkeySpec, Modifiers,
    Settings, SoundPreset, CLICK_SOUNDS, MODIFIER_KEYS,
};
use crate::status_window::{create_top_down_dib, pointer_monitor_placement};
use crate::tap_effect::{TapEffect, TAP_EFFECTS};
use crate::theme::{
    active_palette, allow_dark_mode, apply_window_chrome, resolve_theme_mode, rgb_to_colorref,
    set_title_bar_theme, set_window_theme, wide_text, ThemeMode, ThemePalette,
};
use crate::{COMMON_CONTROLS, HOTKEY_CAPTURE_ACTIVE};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, EnumFontFamiliesExW, FillRect, GetDC, GetStockObject, GetTextMetricsW,
    InvalidateRect, MapWindowPoints, RedrawWindow, ReleaseDC, ScreenToClient, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, BLACK_BRUSH, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DEFAULT_QUALITY, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_REGULAR, FW_SEMIBOLD, HBITMAP,
    HBRUSH, HDC, HFONT, LOGFONTW, OUT_DEFAULT_PRECIS, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE,
    RDW_INVALIDATE, SRCCOPY, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    BeginBufferedPaint, BufferedPaintClear, BufferedPaintInit, BufferedPaintSetAlpha,
    BufferedPaintUnInit, CloseThemeData, DrawThemeTextEx, EndBufferedPaint, GetComboBoxInfo,
    InitCommonControlsEx, OpenThemeData, BPBF_TOPDOWNDIB, CDDS_PREPAINT, CDIS_FOCUS, CDIS_HOT,
    CDIS_SELECTED, CDRF_SKIPDEFAULT, COMBOBOXINFO, DRAWITEMSTRUCT, DTTOPTS, DTT_COMPOSITED,
    DTT_TEXTCOLOR, EM_SETRECT, EM_SETSEL, ICC_BAR_CLASSES, ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX,
    NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW, ODS_COMBOBOXEDIT, ODS_FOCUS, ODS_HOTLIGHT, ODS_NOFOCUSRECT,
    ODS_SELECTED, ODT_BUTTON, ODT_COMBOBOX, ODT_STATIC, TBM_GETRANGEMAX, TBM_GETRANGEMIN,
    TBM_GETTHUMBRECT, TBM_SETPOS, TBM_SETRANGE, TBS_NOTICKS, TB_THUMBTRACK, TOOLTIPS_CLASSW,
    TTF_IDISHWND, TTF_SUBCLASS, TTM_ADDTOOLW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW,
    WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub(crate) fn resize_combo_dropdown(combo: HWND) {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FontRole {
    Title,
    Section,
    ButtonPrimary,
    Body,
}

/// Resolves the GDI font face name for a Settings typography role, explicitly
/// falling back to `"Segoe UI"` when Segoe UI Variable is absent (Windows 10)
/// because `CreateFontW` would otherwise substitute `Arial`.
pub(crate) fn resolve_font_face(
    role: FontRole,
    has_variable_display: bool,
    has_variable_text: bool,
) -> &'static str {
    match role {
        FontRole::Title if has_variable_display => "Segoe UI Variable Display",
        FontRole::Section | FontRole::ButtonPrimary | FontRole::Body if has_variable_text => {
            "Segoe UI Variable Text"
        }
        _ => "Segoe UI",
    }
}

/// Returns `(height, weight)` for `CreateFontW` using negative character em
/// heights scaled by `dpi`.
pub(crate) fn font_spec(role: FontRole, dpi: f32) -> (i32, i32) {
    let (px, weight) = match role {
        FontRole::Title => (24.0, FW_SEMIBOLD.0 as i32),
        FontRole::Section => (13.0, FW_SEMIBOLD.0 as i32),
        FontRole::ButtonPrimary => (14.0, FW_SEMIBOLD.0 as i32),
        FontRole::Body => (14.0, FW_REGULAR.0 as i32),
    };
    (-(px * dpi).round() as i32, weight)
}

fn is_font_family_available(family: &str) -> bool {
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

fn has_variable_display_font() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| is_font_family_available("Segoe UI Variable Display"))
}

fn has_variable_text_font() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| is_font_family_available("Segoe UI Variable Text"))
}

fn create_font_for_role(role: FontRole, dpi: f32) -> HFONT {
    let (height, weight) = font_spec(role, dpi);
    let face = wide_text(resolve_font_face(
        role,
        has_variable_display_font(),
        has_variable_text_font(),
    ));
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            DEFAULT_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}

#[derive(Default)]
pub(crate) struct SettingsFonts {
    pub(crate) title: HFONT,
    pub(crate) section: HFONT,
    pub(crate) button_primary: HFONT,
    pub(crate) body: HFONT,
}

impl SettingsFonts {
    fn new(dpi: f32) -> Self {
        Self {
            title: create_font_for_role(FontRole::Title, dpi),
            section: create_font_for_role(FontRole::Section, dpi),
            button_primary: create_font_for_role(FontRole::ButtonPrimary, dpi),
            body: create_font_for_role(FontRole::Body, dpi),
        }
    }

    fn for_role(&self, role: FontRole) -> HFONT {
        match role {
            FontRole::Title => self.title,
            FontRole::Section => self.section,
            FontRole::ButtonPrimary => self.button_primary,
            FontRole::Body => self.body,
        }
    }

    fn is_valid(&self) -> bool {
        !self.title.0.is_null()
            && !self.section.0.is_null()
            && !self.button_primary.0.is_null()
            && !self.body.0.is_null()
    }

    fn delete(&mut self) {
        unsafe {
            for font in [
                &mut self.title,
                &mut self.section,
                &mut self.button_primary,
                &mut self.body,
            ] {
                if !font.0.is_null() {
                    let _ = DeleteObject(*font);
                    *font = HFONT::default();
                }
            }
        }
    }
}

/// Top padding for `EM_SETRECT` that centers uppercase/digit ink (spanning
/// `internal_leading..ascent`) vertically inside a single-line multiline `Edit`.
pub(crate) fn edit_vertical_padding(client_height: i32, ascent: i32, internal_leading: i32) -> i32 {
    ((client_height - ascent - internal_leading) / 2).max(0)
}

fn conflict_warning_text(map: HotkeyMap, other: Hotkey) -> String {
    let label = hotkey_binding(other).display_label(map);
    format!("Already assigned to {label}. Choose another combination.")
}

fn parse_percentage(text: &str, min: i32, max: i32) -> Option<i32> {
    let trimmed = text.trim().trim_end_matches('%').trim();
    let value = trimmed.parse::<i32>().ok()?;
    Some(value.clamp(min, max))
}

pub(crate) const SS_OWNERDRAW: u32 = 0x000D;
const TBM_GETPOS: u32 = 1024;

/// Whether a window message received by `settings_wnd_proc` should be posted
/// to the UI loop as `WM_APP + msg`. Synchronous paint and custom-draw
/// messages (`WM_DRAWITEM`, `WM_NOTIFY`, `WM_PAINT`, `WM_ERASEBKGND`) must
/// never be forwarded because their `lparam` pointers expire on return.
pub(crate) fn is_forwarded_dialog_message(msg: u32, wparam: usize) -> bool {
    if msg == WM_COMMAND && ((wparam >> 16) & 0xFFFF) == CBN_DROPDOWN as usize {
        return false;
    }
    matches!(msg, WM_COMMAND | WM_HSCROLL | WM_CLOSE)
        || (msg == WM_ACTIVATE && (wparam & 0xFFFF) == 0)
}

/// Unwraps a message previously forwarded via `WM_APP + msg` by
/// `settings_wnd_proc`. Messages that are handled synchronously (`WM_DRAWITEM`,
/// `WM_NOTIFY`) are never unwrapped.
pub(crate) fn unwrap_forwarded_message(raw_message: u32) -> u32 {
    if let Some(inner) = raw_message.checked_sub(WM_APP) {
        if matches!(inner, WM_COMMAND | WM_HSCROLL | WM_CLOSE | WM_ACTIVATE) {
            return inner;
        }
    }
    raw_message
}

/// Foreground color for Settings `Static` labels (`ID_WARNING` and standard
/// labels), shared by owner-draw and `WM_CTLCOLORSTATIC`.
pub(crate) fn static_text_color(ctrl_id: usize, palette: ThemePalette) -> (u8, u8, u8) {
    match ctrl_id {
        ID_WARNING => palette.warning_fg,
        _ => palette.text_fg,
    }
}

/// Hover tooltip copy for interactive Settings controls, aligned with
/// `GLOSSARY.md`.
pub(crate) fn control_tooltip_text(id: usize) -> Option<&'static str> {
    match id {
        ID_STYLE_COMBO => Some("Choose the Hand appearance shown by the Overlay."),
        ID_SIZE_SLIDER => Some("Adjust how large the Hand appears (50%–200%)."),
        ID_SIZE_LABEL => Some("Type a Hand Size percentage (50%–200%) and press Enter."),
        ID_EFFECT_COMBO => {
            Some("Choose the Impact visual drawn around the fingertip during a Tap.")
        }
        ID_SOUND_COMBO => Some("Choose the sound played when the Hand Taps."),
        ID_VOLUME_SLIDER => Some("Adjust Click Sound loudness (0%–100%)."),
        ID_VOLUME_LABEL => Some("Type a Volume percentage (0%–100%) and press Enter."),
        ID_RESTORE_DEFAULTS => Some("Reset all settings and Global Hotkeys to their defaults."),
        ID_CLOSE => Some("Save changes and close Settings."),
        _ if hotkey_index(id).is_some() => Some("Click a Global Hotkey to change it."),
        _ => None,
    }
}

/// Foreground color for the borderless value `Edit` controls: muted in Light
/// and Dark modes, full system text color in High Contrast for legibility.
pub(crate) fn edit_text_color(mode: ThemeMode, palette: ThemePalette) -> (u8, u8, u8) {
    match mode {
        ThemeMode::HighContrast => palette.text_fg,
        ThemeMode::Light | ThemeMode::Dark => palette.muted_fg,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderTheme<'a> {
    pub(crate) dpi: f32,
    pub(crate) mode: ThemeMode,
    pub(crate) palette: &'a ThemePalette,
    pub(crate) mica_active: bool,
}

fn rounded_rect_path_at(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Option<Path> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let left = x;
    let top = y;
    let right = x + width;
    let bottom = y + height;
    let r = radius.clamp(0.0, (width * 0.5).min(height * 0.5));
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

/// Renders the Settings window's four rounded card surfaces, card outlines and
/// row dividers into a premultiplied RGBA `Pixmap`.
///
/// Outside the cards, pixels are `RGBA(0, 0, 0, 0)` when `mica_active` is true
/// so Windows 11 Mica shows cleanly through the margins, or opaque `window_bg`
/// when `mica_active` is false (Windows 10 / High Contrast). Card interiors are
/// always opaque (`alpha == 255`).
pub(crate) fn render_cards_pixmap(
    width: u32,
    height: u32,
    theme: RenderTheme<'_>,
) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width, height)?;
    let palette = theme.palette;
    if theme.mica_active {
        pixmap.fill(Color::TRANSPARENT);
    } else {
        let (r, g, b) = palette.window_bg;
        pixmap.fill(Color::from_rgba8(r, g, b, 255));
    }

    let dpi = theme.dpi;
    let radius = CARD_CORNER_RADIUS as f32 * dpi;
    let mut card_fill = Paint::default();
    card_fill.set_color_rgba8(palette.card_bg.0, palette.card_bg.1, palette.card_bg.2, 255);
    card_fill.anti_alias = true;

    let mut divider_paint = Paint::default();
    divider_paint.set_color_rgba8(
        palette.row_border.0,
        palette.row_border.1,
        palette.row_border.2,
        255,
    );
    divider_paint.anti_alias = false;
    let divider_stroke = Stroke {
        width: 1.0,
        ..Default::default()
    };

    let mut border_paint = Paint::default();
    border_paint.set_color_rgba8(
        palette.card_border.0,
        palette.card_border.1,
        palette.card_border.2,
        255,
    );
    border_paint.anti_alias = true;
    let border_stroke = Stroke {
        width: 1.0,
        ..Default::default()
    };

    for section in &CARD_SECTIONS {
        let rect = section.scaled_card_rect(dpi);
        let left = rect.left as f32;
        let top = rect.top as f32;
        let w = (rect.right - rect.left) as f32;
        let h = (rect.bottom - rect.top) as f32;

        if let Some(path) = rounded_rect_path_at(left, top, w, h, radius) {
            pixmap.fill_path(
                &path,
                &card_fill,
                FillRule::Winding,
                Transform::default(),
                None,
            );
        }

        for div_y in section.divider_ys() {
            let y = (div_y as f32 * dpi) as i32 as f32 + 0.5;
            let mut pb = PathBuilder::new();
            pb.move_to(left + 1.0, y);
            pb.line_to(left + w - 1.0, y);
            if let Some(line) = pb.finish() {
                pixmap.stroke_path(
                    &line,
                    &divider_paint,
                    &divider_stroke,
                    Transform::default(),
                    None,
                );
            }
        }

        if let Some(border_path) = rounded_rect_path_at(
            left + 0.5,
            top + 0.5,
            (w - 1.0).max(0.0),
            (h - 1.0).max(0.0),
            (radius - 0.5).max(0.0),
        ) {
            pixmap.stroke_path(
                &border_path,
                &border_paint,
                &border_stroke,
                Transform::default(),
                None,
            );
        }
    }

    Some(pixmap)
}

unsafe fn copy_pixmap_to_dib_bgra(pixmap: &Pixmap, bits: *mut u8) {
    let src = pixmap.data();
    let dst = std::slice::from_raw_parts_mut(bits, src.len());
    dst.copy_from_slice(src);
    for pixel in dst.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

/// Splits a formatted Global Hotkey string (e.g. `"Ctrl+Shift+P"`,
/// `"Ctrl+Shift++"`, `"Ctrl+Num +"`) into display tokens so keycap buttons can
/// style the `+` separators softly without breaking `+` or extended key names.
pub(crate) fn split_keycap_tokens(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    const MOD_PREFIXES: &[&str] = &["Ctrl", "Alt", "Shift", "Win"];
    let mut tokens = Vec::new();
    let mut rest = text;
    loop {
        let matched = MOD_PREFIXES.iter().find_map(|&prefix| {
            let after = rest.strip_prefix(prefix)?.strip_prefix('+')?;
            (!after.is_empty()).then_some((prefix, after))
        });
        if let Some((prefix, after)) = matched {
            tokens.push(prefix);
            rest = after;
        } else {
            tokens.push(rest);
            break;
        }
    }
    tokens
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonRole {
    Primary,
    Secondary,
    Keycap,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ButtonVisualState {
    pub(crate) hovered: bool,
    pub(crate) pressed: bool,
    pub(crate) focused: bool,
    pub(crate) show_focus_rect: bool,
    pub(crate) capturing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ButtonStyle {
    pub(crate) fill: Option<(u8, u8, u8)>,
    pub(crate) border: Option<(u8, u8, u8)>,
    pub(crate) border_width: f32,
    pub(crate) text: (u8, u8, u8),
    pub(crate) separator: (u8, u8, u8),
    pub(crate) focus_ring: Option<(u8, u8, u8)>,
    pub(crate) corner_radius: f32,
}

pub(crate) fn button_style(
    role: ButtonRole,
    state: ButtonVisualState,
    mode: ThemeMode,
    palette: ThemePalette,
) -> ButtonStyle {
    let high_contrast = mode == ThemeMode::HighContrast;
    let focus_ring = (state.focused && state.show_focus_rect).then_some(
        if role == ButtonRole::Primary && !high_contrast {
            palette.accent_text
        } else {
            palette.text_fg
        },
    );

    match role {
        ButtonRole::Primary => {
            let fill = if high_contrast {
                Some(palette.accent)
            } else if state.pressed {
                Some(palette.accent_pressed)
            } else if state.hovered {
                Some(palette.accent_hover)
            } else {
                Some(palette.accent)
            };
            ButtonStyle {
                fill,
                border: high_contrast.then_some(palette.text_fg),
                border_width: if high_contrast && (state.hovered || state.pressed) {
                    2.0
                } else {
                    1.0
                },
                text: palette.accent_text,
                separator: palette.accent_text,
                focus_ring,
                corner_radius: 4.0,
            }
        }
        ButtonRole::Secondary => {
            if high_contrast {
                let active = state.hovered || state.pressed;
                ButtonStyle {
                    fill: Some(if active {
                        palette.accent
                    } else {
                        palette.control_bg
                    }),
                    border: Some(if active {
                        palette.text_fg
                    } else {
                        palette.control_border
                    }),
                    border_width: 1.0,
                    text: if active {
                        palette.accent_text
                    } else {
                        palette.text_fg
                    },
                    separator: palette.text_fg,
                    focus_ring,
                    corner_radius: 4.0,
                }
            } else {
                let fill = if state.pressed {
                    Some(palette.control_border)
                } else if state.hovered {
                    Some(palette.control_hover)
                } else {
                    None
                };
                ButtonStyle {
                    fill,
                    border: None,
                    border_width: 0.0,
                    text: palette.text_fg,
                    separator: palette.muted_fg,
                    focus_ring,
                    corner_radius: 4.0,
                }
            }
        }
        ButtonRole::Keycap => {
            if high_contrast {
                let active = state.capturing || state.hovered || state.pressed;
                ButtonStyle {
                    fill: Some(if active {
                        palette.accent
                    } else {
                        palette.keycap_bg
                    }),
                    border: Some(if active {
                        palette.text_fg
                    } else {
                        palette.keycap_border
                    }),
                    border_width: if state.capturing { 2.0 } else { 1.0 },
                    text: if active {
                        palette.accent_text
                    } else {
                        palette.text_fg
                    },
                    separator: if active {
                        palette.accent_text
                    } else {
                        palette.text_fg
                    },
                    focus_ring,
                    corner_radius: 4.0,
                }
            } else {
                let fill = if state.pressed {
                    Some(palette.control_border)
                } else if state.hovered {
                    Some(palette.control_hover)
                } else {
                    Some(palette.keycap_bg)
                };
                let (border, border_width) = if state.capturing {
                    (Some(palette.accent), 1.5)
                } else {
                    (Some(palette.keycap_border), 1.0)
                };
                ButtonStyle {
                    fill,
                    border,
                    border_width,
                    text: palette.text_fg,
                    separator: palette.muted_fg,
                    focus_ring,
                    corner_radius: 4.0,
                }
            }
        }
    }
}

/// Renders an owner-drawn button's chrome (surface backdrop, rounded fill,
/// outline, and optional focus ring) into a premultiplied RGBA `Pixmap`.
pub(crate) fn render_button_pixmap(
    width: u32,
    height: u32,
    role: ButtonRole,
    state: ButtonVisualState,
    theme: RenderTheme<'_>,
) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width, height)?;
    let palette = *theme.palette;
    match role {
        ButtonRole::Keycap => {
            let (r, g, b) = palette.card_bg;
            pixmap.fill(Color::from_rgba8(r, g, b, 255));
        }
        ButtonRole::Primary | ButtonRole::Secondary => {
            if theme.mica_active {
                pixmap.fill(Color::TRANSPARENT);
            } else {
                let (r, g, b) = palette.window_bg;
                pixmap.fill(Color::from_rgba8(r, g, b, 255));
            }
        }
    }

    let dpi = theme.dpi;
    let style = button_style(role, state, theme.mode, palette);
    let w = width as f32;
    let h = height as f32;
    let radius = style.corner_radius * dpi;

    if let Some((r, g, b)) = style.fill {
        if let Some(path) = rounded_rect_path_at(0.0, 0.0, w, h, radius) {
            let mut paint = Paint::default();
            paint.set_color_rgba8(r, g, b, 255);
            paint.anti_alias = true;
            pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::default(), None);
        }
    }

    if let Some((r, g, b)) = style.border {
        let bw = (style.border_width * dpi).max(1.0);
        let inset = bw * 0.5;
        if let Some(path) = rounded_rect_path_at(
            inset,
            inset,
            (w - bw).max(0.0),
            (h - bw).max(0.0),
            (radius - inset).max(0.0),
        ) {
            let mut paint = Paint::default();
            paint.set_color_rgba8(r, g, b, 255);
            paint.anti_alias = true;
            let stroke = Stroke {
                width: bw,
                ..Default::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::default(), None);
        }
    }

    if let Some((r, g, b)) = style.focus_ring {
        let inset = (2.5 * dpi).max(2.0);
        if let Some(path) = rounded_rect_path_at(
            inset,
            inset,
            (w - inset * 2.0).max(0.0),
            (h - inset * 2.0).max(0.0),
            (radius - inset).max(1.0),
        ) {
            let mut paint = Paint::default();
            paint.set_color_rgba8(r, g, b, 255);
            paint.anti_alias = true;
            let stroke = Stroke {
                width: (1.0 * dpi).max(1.0),
                ..Default::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::default(), None);
        }
    }

    Some(pixmap)
}

fn composite_coverage_rgb(panel: &mut [u8], mask_bgra: &[u8], text_rgb: (u8, u8, u8)) {
    let target = [
        text_rgb.0 as f32 / 255.0,
        text_rgb.1 as f32 / 255.0,
        text_rgb.2 as f32 / 255.0,
    ];
    for (pixel, mask) in panel
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(mask_bgra.as_chunks::<4>().0.iter())
    {
        let cover = ((mask[0] as u16 + mask[1] as u16 + mask[2] as u16) / 3) as u8;
        if cover == 0 {
            continue;
        }
        let alpha = cover as f32 / 255.0;
        let keep = 1.0 - alpha;
        let panel_alpha = pixel[3] as f32 / 255.0;
        for (channel, fg) in pixel.iter_mut().take(3).zip(target.iter()) {
            let premultiplied = *channel as f32 / 255.0;
            *channel = ((fg * alpha + premultiplied * keep) * 255.0).round() as u8;
        }
        pixel[3] = ((alpha + panel_alpha * keep) * 255.0).round() as u8;
    }
}

unsafe fn draw_pixmap_to_hdc(hdc: HDC, x: i32, y: i32, pixmap: &Pixmap) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    if w <= 0 || h <= 0 {
        return;
    }
    let mem_dc = CreateCompatibleDC(hdc);
    if mem_dc.is_invalid() {
        return;
    }
    if let Ok((bmp, bits)) = create_top_down_dib(mem_dc, w, h) {
        copy_pixmap_to_dib_bgra(pixmap, bits);
        let old = SelectObject(mem_dc, bmp);
        let _ = BitBlt(hdc, x, y, w, h, mem_dc, 0, 0, SRCCOPY);
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
    }
    let _ = DeleteDC(mem_dc);
}

unsafe fn composite_single_text_on_pixmap(
    hdc: HDC,
    pixmap: &mut Pixmap,
    font: HFONT,
    text: &str,
    color: (u8, u8, u8),
    flags: DRAW_TEXT_FORMAT,
    pad_x: i32,
) {
    if text.is_empty() {
        return;
    }
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    let mem_dc = CreateCompatibleDC(hdc);
    if mem_dc.is_invalid() {
        return;
    }
    if let Ok((bmp, bits)) = create_top_down_dib(mem_dc, w, h) {
        let old_bmp = SelectObject(mem_dc, bmp);
        let old_font = if !font.0.is_null() {
            Some(SelectObject(mem_dc, font))
        } else {
            None
        };
        let byte_count = (w * h * 4) as usize;
        std::ptr::write_bytes(bits, 0, byte_count);
        SetTextColor(mem_dc, COLORREF(0x00FF_FFFF));
        SetBkMode(mem_dc, TRANSPARENT);
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT {
            left: pad_x,
            top: 0,
            right: (w - pad_x).max(pad_x),
            bottom: h,
        };
        DrawTextW(mem_dc, &mut wide, &mut rc, flags);
        let mask = std::slice::from_raw_parts(bits, byte_count);
        composite_coverage_rgb(pixmap.data_mut(), mask, color);
        if let Some(old) = old_font {
            let _ = SelectObject(mem_dc, old);
        }
        let _ = SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(bmp);
    }
    let _ = DeleteDC(mem_dc);
}

unsafe fn composite_keycap_tokens_on_pixmap(
    hdc: HDC,
    pixmap: &mut Pixmap,
    font: HFONT,
    tokens: &[&str],
    text_color: (u8, u8, u8),
    sep_color: (u8, u8, u8),
    pad_x: i32,
) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    let mem_dc = CreateCompatibleDC(hdc);
    if mem_dc.is_invalid() {
        return;
    }
    if let Ok((bmp, bits)) = create_top_down_dib(mem_dc, w, h) {
        let old_bmp = SelectObject(mem_dc, bmp);
        let old_font = if !font.0.is_null() {
            Some(SelectObject(mem_dc, font))
        } else {
            None
        };

        let measure = |s: &str| -> i32 {
            let mut wide: Vec<u16> = s.encode_utf16().collect();
            let mut rc = RECT::default();
            DrawTextW(
                mem_dc,
                &mut wide,
                &mut rc,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            rc.right - rc.left
        };

        let sep = " + ";
        let sep_w = measure(sep);
        let token_widths: Vec<i32> = tokens.iter().map(|t| measure(t)).collect();
        let total_w: i32 =
            token_widths.iter().sum::<i32>() + sep_w * tokens.len().saturating_sub(1) as i32;

        let byte_count = (w * h * 4) as usize;
        SetTextColor(mem_dc, COLORREF(0x00FF_FFFF));
        SetBkMode(mem_dc, TRANSPARENT);

        // Pass 1: draw key tokens in text_color.
        std::ptr::write_bytes(bits, 0, byte_count);
        let mut cursor_x = ((w - total_w) / 2).max(pad_x);
        for (idx, (&token, &tw)) in tokens.iter().zip(&token_widths).enumerate() {
            let mut wide: Vec<u16> = token.encode_utf16().collect();
            let mut rc = RECT {
                left: cursor_x,
                top: 0,
                right: (cursor_x + tw).min(w - pad_x),
                bottom: h,
            };
            DrawTextW(
                mem_dc,
                &mut wide,
                &mut rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            cursor_x += tw;
            if idx + 1 < tokens.len() {
                cursor_x += sep_w;
            }
        }
        let mask = std::slice::from_raw_parts(bits, byte_count);
        composite_coverage_rgb(pixmap.data_mut(), mask, text_color);

        // Pass 2: draw muted `+` separators in sep_color.
        std::ptr::write_bytes(bits, 0, byte_count);
        let mut cursor_x = ((w - total_w) / 2).max(pad_x);
        for (idx, &tw) in token_widths.iter().enumerate() {
            cursor_x += tw;
            if idx + 1 < tokens.len() {
                let mut wide: Vec<u16> = sep.encode_utf16().collect();
                let mut rc = RECT {
                    left: cursor_x,
                    top: 0,
                    right: (cursor_x + sep_w).min(w - pad_x),
                    bottom: h,
                };
                DrawTextW(
                    mem_dc,
                    &mut wide,
                    &mut rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                cursor_x += sep_w;
            }
        }
        let mask = std::slice::from_raw_parts(bits, byte_count);
        composite_coverage_rgb(pixmap.data_mut(), mask, sep_color);

        if let Some(old) = old_font {
            let _ = SelectObject(mem_dc, old);
        }
        let _ = SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(bmp);
    }
    let _ = DeleteDC(mem_dc);
}

unsafe fn draw_keycap_tokens_on_dc(
    hdc: HDC,
    rc: RECT,
    font: HFONT,
    tokens: &[&str],
    text_color: (u8, u8, u8),
    sep_color: (u8, u8, u8),
    pad_x: i32,
) {
    let w = rc.right - rc.left;
    let old_font = if !font.0.is_null() {
        Some(SelectObject(hdc, font))
    } else {
        None
    };

    let measure = |s: &str| -> i32 {
        let mut wide: Vec<u16> = s.encode_utf16().collect();
        let mut calc = RECT::default();
        DrawTextW(
            hdc,
            &mut wide,
            &mut calc,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        calc.right - calc.left
    };

    let sep = " + ";
    let sep_w = measure(sep);
    let token_widths: Vec<i32> = tokens.iter().map(|t| measure(t)).collect();
    let total_w: i32 =
        token_widths.iter().sum::<i32>() + sep_w * tokens.len().saturating_sub(1) as i32;

    SetBkMode(hdc, TRANSPARENT);
    let mut cursor_x = rc.left + ((w - total_w) / 2).max(pad_x);
    let right_limit = rc.right - pad_x;
    for (idx, (&token, &tw)) in tokens.iter().zip(&token_widths).enumerate() {
        SetTextColor(hdc, rgb_to_colorref(text_color));
        let mut wide: Vec<u16> = token.encode_utf16().collect();
        let mut token_rc = RECT {
            left: cursor_x,
            top: rc.top,
            right: (cursor_x + tw).min(right_limit),
            bottom: rc.bottom,
        };
        DrawTextW(
            hdc,
            &mut wide,
            &mut token_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        cursor_x += tw;
        if idx + 1 < tokens.len() {
            SetTextColor(hdc, rgb_to_colorref(sep_color));
            let mut sep_wide: Vec<u16> = sep.encode_utf16().collect();
            let mut sep_rc = RECT {
                left: cursor_x,
                top: rc.top,
                right: (cursor_x + sep_w).min(right_limit),
                bottom: rc.bottom,
            };
            DrawTextW(
                hdc,
                &mut sep_wide,
                &mut sep_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            cursor_x += sep_w;
        }
    }

    if let Some(old) = old_font {
        let _ = SelectObject(hdc, old);
    }
}

unsafe fn draw_owner_button(dis: &DRAWITEMSTRUCT, state: &SettingsThemeState) {
    let rc = dis.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let id = dis.CtlID as usize;
    let role = if id == ID_CLOSE {
        ButtonRole::Primary
    } else if id == ID_RESTORE_DEFAULTS {
        ButtonRole::Secondary
    } else {
        ButtonRole::Keycap
    };

    let item_state = dis.itemState.0;
    let visual = ButtonVisualState {
        hovered: state.interaction.hovered_button == Some(dis.hwndItem)
            || (item_state & ODS_HOTLIGHT.0) != 0,
        pressed: (item_state & ODS_SELECTED.0) != 0,
        focused: (item_state & ODS_FOCUS.0) != 0,
        show_focus_rect: (item_state & ODS_NOFOCUSRECT.0) == 0,
        capturing: state.interaction.capturing_hotkey == Some(dis.hwndItem),
    };

    let Some(mut pixmap) =
        render_button_pixmap(w as u32, h as u32, role, visual, state.render_theme())
    else {
        return;
    };

    let style = button_style(role, visual, state.mode, state.palette);
    let font = HFONT(SendMessageW(dis.hwndItem, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut _);
    let text = SettingsDialog::get_text(dis.hwndItem);
    let pad_x = (8.0 * state.dpi).round() as i32;
    let text_flags = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;

    let keycap_tokens = (role == ButtonRole::Keycap && !visual.capturing)
        .then(|| split_keycap_tokens(&text))
        .filter(|tokens| tokens.len() > 1);

    let transparent_mica_secondary =
        role == ButtonRole::Secondary && style.fill.is_none() && state.mica_active;

    let mut buf_dc = HDC::default();
    let hbp = BeginBufferedPaint(dis.hDC, &rc, BPBF_TOPDOWNDIB, None, &mut buf_dc);
    if hbp != 0 {
        if transparent_mica_secondary {
            let _ = BufferedPaintClear(hbp, None);
            if !text.is_empty() {
                let htheme = OpenThemeData(dis.hwndItem, w!("Window"));
                if !htheme.is_invalid() {
                    let old_font = if !font.0.is_null() {
                        Some(SelectObject(buf_dc, font))
                    } else {
                        None
                    };
                    let opts = DTTOPTS {
                        dwSize: std::mem::size_of::<DTTOPTS>() as u32,
                        dwFlags: DTT_COMPOSITED | DTT_TEXTCOLOR,
                        crText: rgb_to_colorref(style.text),
                        ..Default::default()
                    };
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let mut text_rc = rc;
                    let ok = DrawThemeTextEx(
                        htheme,
                        buf_dc,
                        0,
                        0,
                        &wide,
                        text_flags,
                        &mut text_rc,
                        Some(&opts),
                    );
                    if let Some(old) = old_font {
                        let _ = SelectObject(buf_dc, old);
                    }
                    let _ = CloseThemeData(htheme);
                    if ok.is_ok() {
                        let _ = EndBufferedPaint(hbp, true);
                        return;
                    }
                }
            } else {
                let _ = EndBufferedPaint(hbp, true);
                return;
            }
        }

        draw_pixmap_to_hdc(buf_dc, rc.left, rc.top, &pixmap);
        if let Some(tokens) = keycap_tokens {
            draw_keycap_tokens_on_dc(
                buf_dc,
                rc,
                font,
                &tokens,
                style.text,
                style.separator,
                pad_x,
            );
        } else if !text.is_empty() {
            let old_font = if !font.0.is_null() {
                Some(SelectObject(buf_dc, font))
            } else {
                None
            };
            SetBkMode(buf_dc, TRANSPARENT);
            SetTextColor(buf_dc, rgb_to_colorref(style.text));
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut text_rc = RECT {
                left: rc.left + pad_x,
                top: rc.top,
                right: (rc.right - pad_x).max(rc.left + pad_x),
                bottom: rc.bottom,
            };
            DrawTextW(buf_dc, &mut wide, &mut text_rc, text_flags);
            if let Some(old) = old_font {
                let _ = SelectObject(buf_dc, old);
            }
        }
        let _ = BufferedPaintSetAlpha(hbp, None, 255);
        let _ = EndBufferedPaint(hbp, true);
        return;
    }

    if let Some(tokens) = keycap_tokens {
        composite_keycap_tokens_on_pixmap(
            dis.hDC,
            &mut pixmap,
            font,
            &tokens,
            style.text,
            style.separator,
            pad_x,
        );
    } else {
        composite_single_text_on_pixmap(
            dis.hDC,
            &mut pixmap,
            font,
            &text,
            style.text,
            text_flags,
            pad_x,
        );
    }

    draw_pixmap_to_hdc(dis.hDC, rc.left, rc.top, &pixmap);
}

/// Visual colors for an owner-drawn ComboBox (closed face and dropdown rows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ComboStyle {
    pub(crate) fill: (u8, u8, u8),
    pub(crate) border: (u8, u8, u8),
    pub(crate) text: (u8, u8, u8),
    pub(crate) chevron: (u8, u8, u8),
}

/// Computes closed-face colors for an owner-drawn ComboBox.
pub(crate) fn combo_face_style(
    hovered: bool,
    focused: bool,
    mode: ThemeMode,
    palette: ThemePalette,
) -> ComboStyle {
    let high_contrast = mode == ThemeMode::HighContrast;
    ComboStyle {
        fill: if hovered && !high_contrast {
            palette.control_hover
        } else {
            palette.control_bg
        },
        border: if focused {
            palette.accent
        } else {
            palette.control_border
        },
        text: palette.text_fg,
        chevron: if high_contrast {
            palette.text_fg
        } else {
            palette.muted_fg
        },
    }
}

/// Computes `(background, foreground)` colors for a ComboBox dropdown list row.
pub(crate) fn combo_item_colors(
    selected: bool,
    palette: ThemePalette,
) -> ((u8, u8, u8), (u8, u8, u8)) {
    if selected {
        (palette.accent, palette.accent_text)
    } else {
        (palette.control_bg, palette.text_fg)
    }
}

/// Renders the closed owner-drawn ComboBox face (opaque `card_bg` backdrop,
/// rounded `control_bg`/`control_hover` fill, border, and right-aligned chevron).
pub(crate) fn render_combo_pixmap(
    width: u32,
    height: u32,
    hovered: bool,
    focused: bool,
    theme: RenderTheme<'_>,
) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width, height)?;
    let palette = *theme.palette;
    let dpi = theme.dpi;
    let style = combo_face_style(hovered, focused, theme.mode, palette);
    pixmap.fill(Color::from_rgba8(
        palette.card_bg.0,
        palette.card_bg.1,
        palette.card_bg.2,
        255,
    ));

    let w = width as f32;
    let h = height as f32;
    let radius = 4.0 * dpi;

    if let Some(path) = rounded_rect_path_at(0.0, 0.0, w, h, radius) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(style.fill.0, style.fill.1, style.fill.2, 255);
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::default(), None);
    }

    let bw = (1.0 * dpi).max(1.0);
    let inset = bw * 0.5;
    if let Some(path) = rounded_rect_path_at(
        inset,
        inset,
        (w - bw).max(0.0),
        (h - bw).max(0.0),
        (radius - inset).max(0.0),
    ) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(style.border.0, style.border.1, style.border.2, 255);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: bw,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::default(), None);
    }

    // Downward chevron centered near the right edge.
    let chev_w = 8.0 * dpi;
    let chev_h = 4.5 * dpi;
    let cx = w - 15.0 * dpi;
    let cy = h * 0.5;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - chev_w * 0.5, cy - chev_h * 0.45);
    pb.line_to(cx, cy + chev_h * 0.55);
    pb.line_to(cx + chev_w * 0.5, cy - chev_h * 0.45);
    if let Some(chev_path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(style.chevron.0, style.chevron.1, style.chevron.2, 255);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: (1.3 * dpi).max(1.2),
            ..Default::default()
        };
        pixmap.stroke_path(&chev_path, &paint, &stroke, Transform::default(), None);
    }

    Some(pixmap)
}

unsafe fn combo_item_text(combo: HWND, item_id: u32) -> String {
    if item_id == u32::MAX {
        return String::new();
    }
    let len = SendMessageW(combo, CB_GETLBTEXTLEN, WPARAM(item_id as usize), LPARAM(0)).0;
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let copied = SendMessageW(
        combo,
        CB_GETLBTEXT,
        WPARAM(item_id as usize),
        LPARAM(buf.as_mut_ptr() as isize),
    )
    .0;
    if copied <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

unsafe fn paint_combo_face(combo: HWND, hdc: HDC, rc: RECT, state: &SettingsThemeState) {
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let font = HFONT(SendMessageW(combo, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut _);
    let sel = SendMessageW(combo, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
    let text = if sel >= 0 {
        combo_item_text(combo, sel as u32)
    } else {
        String::new()
    };
    let hovered = state.interaction.hovered_button == Some(combo);
    let dropped = SendMessageW(combo, CB_GETDROPPEDSTATE, WPARAM(0), LPARAM(0)).0 != 0;
    let focused = GetFocus() == combo || dropped;
    let Some(pixmap) =
        render_combo_pixmap(w as u32, h as u32, hovered, focused, state.render_theme())
    else {
        return;
    };
    let style = combo_face_style(hovered, focused, state.mode, state.palette);
    let pad_left = (12.0 * state.dpi).round() as i32;
    let pad_right = (28.0 * state.dpi).round() as i32;
    let flags = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;

    let mut buf_dc = HDC::default();
    let hbp = BeginBufferedPaint(hdc, &rc, BPBF_TOPDOWNDIB, None, &mut buf_dc);
    let target_dc = if hbp != 0 { buf_dc } else { hdc };
    draw_pixmap_to_hdc(target_dc, rc.left, rc.top, &pixmap);
    if !text.is_empty() {
        let old_font = if !font.0.is_null() {
            Some(SelectObject(target_dc, font))
        } else {
            None
        };
        SetBkMode(target_dc, TRANSPARENT);
        SetTextColor(target_dc, rgb_to_colorref(style.text));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut text_rc = RECT {
            left: rc.left + pad_left,
            top: rc.top,
            right: (rc.right - pad_right).max(rc.left + pad_left),
            bottom: rc.bottom,
        };
        DrawTextW(target_dc, &mut wide, &mut text_rc, flags);
        if let Some(old) = old_font {
            let _ = SelectObject(target_dc, old);
        }
    }
    if hbp != 0 {
        let _ = BufferedPaintSetAlpha(hbp, None, 255);
        let _ = EndBufferedPaint(hbp, true);
    }
}

unsafe fn draw_owner_combo(dis: &DRAWITEMSTRUCT, state: &SettingsThemeState) {
    let rc = dis.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let item_state = dis.itemState.0;
    let is_face = (item_state & ODS_COMBOBOXEDIT.0) != 0 || dis.itemID == u32::MAX;
    if is_face {
        // `combo_hover_wnd_proc` owns full-client `WM_PAINT` so ComCtl32's native
        // frame and second chevron are never drawn underneath.
        let _ = InvalidateRect(dis.hwndItem, None, false);
        return;
    }

    let font = HFONT(SendMessageW(dis.hwndItem, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut _);
    let text = combo_item_text(dis.hwndItem, dis.itemID);
    let pad_left = (12.0 * state.dpi).round() as i32;
    let flags = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;

    let selected = (item_state & ODS_SELECTED.0) != 0;
    let (bg, fg) = combo_item_colors(selected, state.palette);
    let brush = CreateSolidBrush(rgb_to_colorref(bg));
    let _ = FillRect(dis.hDC, &rc, brush);
    let _ = DeleteObject(brush);
    if !text.is_empty() {
        let old_font = if !font.0.is_null() {
            Some(SelectObject(dis.hDC, font))
        } else {
            None
        };
        SetBkMode(dis.hDC, TRANSPARENT);
        SetTextColor(dis.hDC, rgb_to_colorref(fg));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut text_rc = RECT {
            left: rc.left + pad_left,
            top: rc.top,
            right: (rc.right - pad_left).max(rc.left + pad_left),
            bottom: rc.bottom,
        };
        DrawTextW(dis.hDC, &mut wide, &mut text_rc, flags);
        if let Some(old) = old_font {
            let _ = SelectObject(dis.hDC, old);
        }
    }
}

unsafe fn fill_and_draw_static_text(
    hdc: HDC,
    rc: RECT,
    bg_brush: HBRUSH,
    font: HFONT,
    text: &str,
    fg: (u8, u8, u8),
    flags: DRAW_TEXT_FORMAT,
) {
    let _ = FillRect(hdc, &rc, bg_brush);
    if text.is_empty() {
        return;
    }
    let old_font = if !font.0.is_null() {
        Some(SelectObject(hdc, font))
    } else {
        None
    };
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, rgb_to_colorref(fg));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut text_rc = rc;
    DrawTextW(hdc, &mut wide, &mut text_rc, flags);
    if let Some(old) = old_font {
        let _ = SelectObject(hdc, old);
    }
}

unsafe fn draw_owner_static(dis: &DRAWITEMSTRUCT, state: &SettingsThemeState) {
    let rc = dis.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let fg = static_text_color(dis.CtlID as usize, state.palette);
    let outside_card = state.outside_card_statics.contains(&dis.hwndItem);
    let font = HFONT(SendMessageW(dis.hwndItem, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut _);
    let text = SettingsDialog::get_text(dis.hwndItem);
    let flags = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;

    if outside_card && state.mica_active {
        let mut buf_dc = HDC::default();
        let hbp = BeginBufferedPaint(dis.hDC, &rc, BPBF_TOPDOWNDIB, None, &mut buf_dc);
        if hbp != 0 {
            let _ = BufferedPaintClear(hbp, None);
            if !text.is_empty() {
                let htheme = OpenThemeData(dis.hwndItem, w!("Window"));
                if !htheme.is_invalid() {
                    let old_font = if !font.0.is_null() {
                        Some(SelectObject(buf_dc, font))
                    } else {
                        None
                    };
                    let opts = DTTOPTS {
                        dwSize: std::mem::size_of::<DTTOPTS>() as u32,
                        dwFlags: DTT_COMPOSITED | DTT_TEXTCOLOR,
                        crText: rgb_to_colorref(fg),
                        ..Default::default()
                    };
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let mut text_rc = rc;
                    let ok = DrawThemeTextEx(
                        htheme,
                        buf_dc,
                        0,
                        0,
                        &wide,
                        flags,
                        &mut text_rc,
                        Some(&opts),
                    )
                    .is_ok();
                    if let Some(old) = old_font {
                        let _ = SelectObject(buf_dc, old);
                    }
                    let _ = CloseThemeData(htheme);
                    if ok {
                        let _ = EndBufferedPaint(hbp, true);
                        return;
                    }
                }
            } else {
                let _ = EndBufferedPaint(hbp, true);
                return;
            }
            let _ = EndBufferedPaint(hbp, false);
        }

        if let Some(mut pixmap) = Pixmap::new(w as u32, h as u32) {
            pixmap.fill(Color::TRANSPARENT);
            composite_single_text_on_pixmap(dis.hDC, &mut pixmap, font, &text, fg, flags, 0);
            draw_pixmap_to_hdc(dis.hDC, rc.left, rc.top, &pixmap);
        }
        return;
    }

    let bg_brush = if outside_card {
        state.bg_brush
    } else {
        state.card_brush
    };

    if state.mica_active {
        let mut buf_dc = HDC::default();
        let hbp = BeginBufferedPaint(dis.hDC, &rc, BPBF_TOPDOWNDIB, None, &mut buf_dc);
        if hbp != 0 {
            fill_and_draw_static_text(buf_dc, rc, bg_brush, font, &text, fg, flags);
            let _ = BufferedPaintSetAlpha(hbp, None, 255);
            let _ = EndBufferedPaint(hbp, true);
            return;
        }
    }

    fill_and_draw_static_text(dis.hDC, rc, bg_brush, font, &text, fg, flags);
}

type RawWndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

unsafe fn install_userdata_subclass(hwnd: HWND, proc: RawWndProc) {
    let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, proc as *const () as isize);
    if prev != 0 {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, prev);
    }
}

unsafe fn read_and_maybe_uninstall_subclass(hwnd: HWND, msg: u32) -> WNDPROC {
    let prev = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if msg == WM_NCDESTROY && prev != 0 {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, prev);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    if prev != 0 {
        Some(std::mem::transmute::<isize, RawWndProc>(prev))
    } else {
        None
    }
}

unsafe fn call_subclass_prev(
    prev_proc: WNDPROC,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if prev_proc.is_some() {
        CallWindowProcW(prev_proc, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn parent_mica_active(hwnd: HWND) -> bool {
    GetParent(hwnd)
        .ok()
        .map(|parent| {
            let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *const SettingsThemeState;
            !ptr.is_null() && (*ptr).mica_active
        })
        .unwrap_or(false)
}

unsafe fn track_control_hover(hwnd: HWND, msg: u32) {
    match msg {
        WM_MOUSEMOVE => {
            if let Ok(parent) = GetParent(hwnd) {
                let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut SettingsThemeState;
                if !ptr.is_null() && (*ptr).interaction.hovered_button != Some(hwnd) {
                    if let Some(old) = (*ptr).interaction.hovered_button.replace(hwnd) {
                        let _ = InvalidateRect(old, None, false);
                    }
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
        }
        WM_MOUSELEAVE => {
            if let Ok(parent) = GetParent(hwnd) {
                let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut SettingsThemeState;
                if !ptr.is_null() && (*ptr).interaction.hovered_button == Some(hwnd) {
                    (*ptr).interaction.hovered_button = None;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
        }
        WM_NCDESTROY => {
            if let Ok(parent) = GetParent(hwnd) {
                let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut SettingsThemeState;
                if !ptr.is_null() && (*ptr).interaction.hovered_button == Some(hwnd) {
                    (*ptr).interaction.hovered_button = None;
                }
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn button_hover_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    track_control_hover(hwnd, msg);

    let prev_proc = read_and_maybe_uninstall_subclass(hwnd, msg);
    call_subclass_prev(prev_proc, hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn combo_hover_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if let Ok(parent) = GetParent(hwnd) {
            let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *const SettingsThemeState;
            if !ptr.is_null() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                paint_combo_face(hwnd, hdc, rc, &*ptr);
            }
        }
        let _ = EndPaint(hwnd, &ps);
        return LRESULT(0);
    }
    track_control_hover(hwnd, msg);

    let prev_proc = read_and_maybe_uninstall_subclass(hwnd, msg);
    let result = call_subclass_prev(prev_proc, hwnd, msg, wparam, lparam);
    if matches!(
        msg,
        WM_SETFOCUS | WM_KILLFOCUS | WM_LBUTTONDOWN | WM_LBUTTONUP | CB_SETCURSEL
    ) {
        let _ = InvalidateRect(hwnd, None, false);
    }
    result
}

fn is_inside_any_card(y: i32) -> bool {
    CARD_SECTIONS
        .iter()
        .any(|section| y >= section.card_y && y < section.card_bottom())
}

/// Normalizes a trackbar position into `0.0..=1.0`, guarding degenerate and
/// out-of-range values.
pub(crate) fn trackbar_fill_ratio(pos: i32, min: i32, max: i32) -> f32 {
    if max <= min {
        return 0.0;
    }
    ((pos - min) as f32 / (max - min) as f32).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrackbarThumbState {
    pub(crate) hovered: bool,
    pub(crate) pressed: bool,
    pub(crate) focused: bool,
    pub(crate) show_focus_rect: bool,
}

fn trackbar_outer_radius(height: u32, dpi: f32) -> f32 {
    (8.5 * dpi).min((height as f32 - 2.0) * 0.5).max(4.0)
}

fn draw_trackbar_thumb_on_pixmap(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    outer_r: f32,
    state: TrackbarThumbState,
    theme: RenderTheme<'_>,
) {
    let dpi = theme.dpi;
    let palette = theme.palette;
    let high_contrast = theme.mode == ThemeMode::HighContrast;
    let stroke_w = (1.0 * dpi).max(1.0);
    let ring_r = (outer_r - stroke_w * 0.5).max(1.0);

    if let Some(outer_circle) = PathBuilder::from_circle(cx, cy, ring_r) {
        let mut fill = Paint::default();
        fill.set_color_rgba8(palette.card_bg.0, palette.card_bg.1, palette.card_bg.2, 255);
        fill.anti_alias = true;
        pixmap.fill_path(
            &outer_circle,
            &fill,
            FillRule::Winding,
            Transform::default(),
            None,
        );

        let ring_color = if high_contrast && state.focused {
            palette.text_fg
        } else {
            palette.accent
        };
        let mut border = Paint::default();
        border.set_color_rgba8(ring_color.0, ring_color.1, ring_color.2, 255);
        border.anti_alias = true;
        let stroke = Stroke {
            width: if state.focused {
                (1.5 * dpi).max(1.5)
            } else {
                stroke_w
            },
            ..Default::default()
        };
        pixmap.stroke_path(&outer_circle, &border, &stroke, Transform::default(), None);
    }

    let inner_ratio = if state.pressed {
        0.44
    } else if state.hovered {
        0.65
    } else {
        0.53
    };
    let inner_r = (outer_r * inner_ratio).max(2.0);
    let dot_color = if high_contrast {
        palette.accent
    } else if state.pressed {
        palette.accent_pressed
    } else if state.hovered {
        palette.accent_hover
    } else {
        palette.accent
    };
    if let Some(inner_circle) = PathBuilder::from_circle(cx, cy, inner_r) {
        let mut fill = Paint::default();
        fill.set_color_rgba8(dot_color.0, dot_color.1, dot_color.2, 255);
        fill.anti_alias = true;
        pixmap.fill_path(
            &inner_circle,
            &fill,
            FillRule::Winding,
            Transform::default(),
            None,
        );
    }
}

/// Renders the complete custom-drawn trackbar in a single pass (opaque
/// `card_bg` backdrop, rounded 4px channel + `accent` fill, circular thumb
/// aligned to `thumb_rect` when provided, and crisp opaque focus indicator)
/// with `alpha == 255` on every pixel.
pub(crate) fn render_trackbar_pixmap(
    width: u32,
    height: u32,
    ratio: f32,
    thumb_rect: Option<RECT>,
    state: TrackbarThumbState,
    theme: RenderTheme<'_>,
) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width, height)?;
    let dpi = theme.dpi;
    let palette = theme.palette;
    pixmap.fill(Color::from_rgba8(
        palette.card_bg.0,
        palette.card_bg.1,
        palette.card_bg.2,
        255,
    ));

    let w = width as f32;
    let h = height as f32;
    let outer_r = trackbar_outer_radius(height, dpi).min((w - 2.0) * 0.5);
    let track_h = (4.0 * dpi).round().max(2.0);
    let track_r = track_h * 0.5;
    let track_left = outer_r;
    let track_right = (w - outer_r).max(track_left);
    let track_w = track_right - track_left;
    let track_y = (h - track_h) * 0.5;

    let clamped_ratio = ratio.clamp(0.0, 1.0);
    let cx = thumb_rect
        .filter(|rc| rc.right > rc.left)
        .map(|rc| ((rc.left + rc.right) as f32 * 0.5).clamp(track_left, track_right))
        .unwrap_or_else(|| track_left + track_w * clamped_ratio);
    let cy = h * 0.5;

    if let Some(track_path) = rounded_rect_path_at(track_left, track_y, track_w, track_h, track_r) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(
            palette.track_bg.0,
            palette.track_bg.1,
            palette.track_bg.2,
            255,
        );
        paint.anti_alias = true;
        pixmap.fill_path(
            &track_path,
            &paint,
            FillRule::Winding,
            Transform::default(),
            None,
        );

        if theme.mode == ThemeMode::HighContrast {
            let mut border = Paint::default();
            border.set_color_rgba8(
                palette.control_border.0,
                palette.control_border.1,
                palette.control_border.2,
                255,
            );
            border.anti_alias = true;
            let stroke = Stroke {
                width: (1.0 * dpi).max(1.0),
                ..Default::default()
            };
            pixmap.stroke_path(&track_path, &border, &stroke, Transform::default(), None);
        }
    }

    let fill_w = if clamped_ratio <= 0.0 {
        0.0
    } else {
        (cx - track_left).clamp(0.0, track_w)
    };
    if fill_w > 0.5 {
        let seg_w = fill_w.max(track_h).min(track_w);
        if let Some(fill_path) = rounded_rect_path_at(track_left, track_y, seg_w, track_h, track_r)
        {
            let mut paint = Paint::default();
            paint.set_color_rgba8(palette.accent.0, palette.accent.1, palette.accent.2, 255);
            paint.anti_alias = true;
            pixmap.fill_path(
                &fill_path,
                &paint,
                FillRule::Winding,
                Transform::default(),
                None,
            );
        }
    }

    draw_trackbar_thumb_on_pixmap(&mut pixmap, cx, cy, outer_r, state, theme);

    if state.focused && state.show_focus_rect {
        let stroke_w = (1.0 * dpi).max(1.0);
        let inset = stroke_w * 0.5;
        let radius = (4.0 * dpi).min((h - stroke_w) * 0.5).max(1.0);
        if let Some(focus_path) = rounded_rect_path_at(
            inset,
            inset,
            (w - stroke_w).max(0.0),
            (h - stroke_w).max(0.0),
            radius,
        ) {
            let mut paint = Paint::default();
            paint.set_color_rgba8(palette.text_fg.0, palette.text_fg.1, palette.text_fg.2, 255);
            paint.anti_alias = true;
            let stroke = Stroke {
                width: stroke_w,
                ..Default::default()
            };
            pixmap.stroke_path(&focus_path, &paint, &stroke, Transform::default(), None);
        }
    }

    Some(pixmap)
}

unsafe fn handle_trackbar_custom_draw(
    nmcd: &NMCUSTOMDRAW,
    state: &SettingsThemeState,
) -> Option<LRESULT> {
    if nmcd.dwDrawStage != CDDS_PREPAINT {
        return None;
    }
    let slider = nmcd.hdr.hwndFrom;
    let mut client = RECT::default();
    let _ = GetClientRect(slider, &mut client);
    let w = client.right - client.left;
    let h = client.bottom - client.top;
    if w <= 0 || h <= 0 {
        return None;
    }

    let min = SendMessageW(slider, TBM_GETRANGEMIN, WPARAM(0), LPARAM(0)).0 as i32;
    let max = SendMessageW(slider, TBM_GETRANGEMAX, WPARAM(0), LPARAM(0)).0 as i32;
    let pos = SendMessageW(slider, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32;
    let ratio = trackbar_fill_ratio(pos, min, max);

    let mut thumb_rc = RECT::default();
    SendMessageW(
        slider,
        TBM_GETTHUMBRECT,
        WPARAM(0),
        LPARAM(&mut thumb_rc as *mut RECT as isize),
    );
    let thumb_rect =
        (thumb_rc.right > thumb_rc.left && thumb_rc.bottom > thumb_rc.top).then_some(thumb_rc);

    let mut cursor = POINT::default();
    let hovered = (nmcd.uItemState.0 & CDIS_HOT.0) != 0
        || (GetCursorPos(&mut cursor).is_ok()
            && ScreenToClient(slider, &mut cursor).as_bool()
            && cursor.x >= 0
            && cursor.x < w
            && cursor.y >= 0
            && cursor.y < h);
    let pressed = (nmcd.uItemState.0 & CDIS_SELECTED.0) != 0 || GetCapture() == slider;
    let focused = (nmcd.uItemState.0 & CDIS_FOCUS.0) != 0 || GetFocus() == slider;
    let ui_state = SendMessageW(slider, WM_QUERYUISTATE, WPARAM(0), LPARAM(0)).0 as u32;
    let show_focus_rect = (ui_state & UISF_HIDEFOCUS) == 0;

    let thumb_state = TrackbarThumbState {
        hovered,
        pressed,
        focused,
        show_focus_rect,
    };
    if let Some(pixmap) = render_trackbar_pixmap(
        w as u32,
        h as u32,
        ratio,
        thumb_rect,
        thumb_state,
        state.render_theme(),
    ) {
        draw_pixmap_to_hdc(nmcd.hdc, 0, 0, &pixmap);
    }
    Some(LRESULT(CDRF_SKIPDEFAULT as isize))
}

/// Whether a native `Edit` message can draw directly via `GetDC` outside
/// `WM_PAINT` (zeroing alpha over Mica) and therefore needs an immediate
/// `InvalidateRect` under Mica so buffered `WM_PAINT` restores `alpha = 255`.
pub(crate) fn is_edit_direct_dc_message(msg: u32) -> bool {
    matches!(
        msg,
        WM_CHAR
            | WM_KEYDOWN
            | WM_KEYUP
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_MOUSEMOVE
            | WM_SETFOCUS
            | WM_KILLFOCUS
            | WM_PASTE
            | WM_CUT
            | WM_UNDO
            | EM_SETSEL
    )
}

unsafe extern "system" fn edit_mica_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let prev_proc = read_and_maybe_uninstall_subclass(hwnd, msg);

    if msg == WM_PAINT && prev_proc.is_some() && parent_mica_active(hwnd) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let mut buf_dc = HDC::default();
        let hbp = BeginBufferedPaint(hdc, &client, BPBF_TOPDOWNDIB, None, &mut buf_dc);
        let target_dc = if hbp != 0 { buf_dc } else { hdc };
        CallWindowProcW(
            prev_proc,
            hwnd,
            WM_ERASEBKGND,
            WPARAM(target_dc.0 as usize),
            LPARAM(0),
        );
        CallWindowProcW(
            prev_proc,
            hwnd,
            WM_PRINTCLIENT,
            WPARAM(target_dc.0 as usize),
            LPARAM((PRF_CLIENT | PRF_ERASEBKGND) as isize),
        );
        if hbp != 0 {
            let _ = BufferedPaintSetAlpha(hbp, None, 255);
            let _ = EndBufferedPaint(hbp, true);
        }
        let _ = EndPaint(hwnd, &ps);
        return LRESULT(0);
    }

    let result = call_subclass_prev(prev_proc, hwnd, msg, wparam, lparam);
    if is_edit_direct_dc_message(msg) && parent_mica_active(hwnd) {
        let _ = InvalidateRect(hwnd, None, false);
    }
    result
}

pub(crate) unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
        if !ptr.is_null() {
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);
            (*ptr).paint_cards(HDC(wparam.0 as *mut _), rect, rect);
            return LRESULT(1);
        }
    }
    if msg == WM_PAINT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if !ptr.is_null() {
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            (*ptr).paint_cards(hdc, client, ps.rcPaint);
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
            let ctrl_id = GetDlgCtrlID(child);
            if msg == WM_CTLCOLOREDIT {
                SetTextColor(
                    hdc,
                    rgb_to_colorref(edit_text_color(state.mode, state.palette)),
                );
                SetBkColor(hdc, rgb_to_colorref(state.palette.card_bg));
                return LRESULT(state.card_brush.0 as isize);
            }
            if msg == WM_CTLCOLORSTATIC {
                let fg = static_text_color(ctrl_id as usize, state.palette);
                SetTextColor(hdc, rgb_to_colorref(fg));
                SetBkColor(hdc, rgb_to_colorref(state.palette.card_bg));
                SetBkMode(hdc, TRANSPARENT);
                return LRESULT(state.card_brush.0 as isize);
            }
            if msg == WM_CTLCOLORLISTBOX {
                SetTextColor(hdc, rgb_to_colorref(state.palette.text_fg));
                SetBkColor(hdc, rgb_to_colorref(state.palette.control_bg));
                return LRESULT(state.control_brush.0 as isize);
            }
            SetTextColor(hdc, rgb_to_colorref(state.palette.text_fg));
            SetBkColor(hdc, rgb_to_colorref(state.palette.window_bg));
            return LRESULT(state.bg_brush.0 as isize);
        }
    }
    if msg == WM_DRAWITEM && lparam.0 != 0 {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SettingsThemeState;
        if !ptr.is_null() {
            let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
            if dis.CtlType == ODT_BUTTON {
                draw_owner_button(dis, &*ptr);
                return LRESULT(1);
            }
            if dis.CtlType == ODT_COMBOBOX {
                draw_owner_combo(dis, &*ptr);
                return LRESULT(1);
            }
            if dis.CtlType == ODT_STATIC {
                draw_owner_static(dis, &*ptr);
                return LRESULT(1);
            }
        }
    }
    if msg == WM_NOTIFY && lparam.0 != 0 {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SettingsThemeState;
        if !ptr.is_null() {
            let nmhdr = &*(lparam.0 as *const NMHDR);
            if nmhdr.code == NM_CUSTOMDRAW
                && (nmhdr.idFrom == ID_SIZE_SLIDER || nmhdr.idFrom == ID_VOLUME_SLIDER)
            {
                let nmcd = &*(lparam.0 as *const NMCUSTOMDRAW);
                if let Some(result) = handle_trackbar_custom_draw(nmcd, &*ptr) {
                    return result;
                }
            }
        }
    }
    if msg == WM_DPICHANGED {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
        if let (false, Some(suggested)) = (ptr.is_null(), dpi_suggested_rect(lparam)) {
            (*ptr).pending_dpi = Some((dpi_from_wparam(wparam), suggested));
            let _ = PostMessageW(hwnd, WM_APP + WM_DPICHANGED, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
    }
    if msg == WM_HSCROLL && lparam.0 != 0 {
        let _ = InvalidateRect(HWND(lparam.0 as *mut _), None, false);
    }
    if msg == WM_COMMAND && ((wparam.0 >> 16) & 0xFFFF) == CBN_DROPDOWN as usize && lparam.0 != 0 {
        resize_combo_dropdown(HWND(lparam.0 as *mut _));
        return LRESULT(0);
    }
    if is_forwarded_dialog_message(msg, wparam.0) {
        let _ = PostMessageW(hwnd, WM_APP + msg, wparam, lparam);
        return LRESULT(0);
    }
    if matches!(
        msg,
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED
    ) {
        let _ = PostMessageW(hwnd, WM_APP + msg, WPARAM(0), LPARAM(0));
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// The suggested window rectangle a `WM_DPICHANGED` carries in `lparam`, or
/// `None` when `lparam` is null. Copied inside `settings_wnd_proc` because the
/// OS-owned `RECT` is only valid for the duration of the sent message.
pub(crate) fn dpi_suggested_rect(lparam: LPARAM) -> Option<RECT> {
    if lparam.0 == 0 {
        return None;
    }
    Some(unsafe { *(lparam.0 as *const RECT) })
}

/// The DPI scale a `WM_DPICHANGED` carries: `wparam`'s low word is the new DPI
/// in dots per inch, and 96 DPI is 100%.
pub(crate) fn dpi_from_wparam(wparam: WPARAM) -> f32 {
    (wparam.0 & 0xFFFF) as f32 / 96.0
}

/// A Settings control's rectangle from its 96-DPI design units: the layout is
/// authored at 100% and scaled as a whole when the window's DPI changes.
pub(crate) fn scaled_rect(x: i32, y: i32, width: i32, height: i32, dpi: f32) -> RECT {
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

/// Centers an outer window rectangle inside a monitor work area while clamping
/// the origin to `>= (work.left, work.top)` so high-DPI displays never push the
/// title bar above the top of the screen.
pub(crate) fn center_window_in_work_area(
    work: RECT,
    outer_width: i32,
    outer_height: i32,
) -> (i32, i32) {
    let x = (work.left + (work.right - work.left - outer_width) / 2).max(work.left);
    let y = (work.top + (work.bottom - work.top - outer_height) / 2).max(work.top);
    (x, y)
}

pub(crate) const SETTINGS_CLIENT_WIDTH: i32 = 640;
pub(crate) const SETTINGS_CLIENT_HEIGHT: i32 = 720;
pub(crate) const CARD_CORNER_RADIUS: i32 = 8;
pub(crate) const CARD_ROW_HEIGHT: i32 = 42;
const CARD_X: i32 = 24;
const CARD_WIDTH: i32 = 592;
const HEADER_X: i32 = 26;
const HEADER_WIDTH: i32 = 588;
const HEADER_HEIGHT: i32 = 20;

/// Single source of truth for one Settings card section's 96-DPI design
/// geometry, shared between control placement and card painting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CardSectionLayout {
    pub(crate) title: &'static str,
    pub(crate) header_x: i32,
    pub(crate) header_y: i32,
    pub(crate) header_width: i32,
    pub(crate) header_height: i32,
    pub(crate) card_x: i32,
    pub(crate) card_y: i32,
    pub(crate) card_width: i32,
    pub(crate) row_height: i32,
    pub(crate) row_count: usize,
}

impl CardSectionLayout {
    const fn new(title: &'static str, header_y: i32, card_y: i32, row_count: usize) -> Self {
        Self {
            title,
            header_x: HEADER_X,
            header_y,
            header_width: HEADER_WIDTH,
            header_height: HEADER_HEIGHT,
            card_x: CARD_X,
            card_y,
            card_width: CARD_WIDTH,
            row_height: CARD_ROW_HEIGHT,
            row_count,
        }
    }

    pub(crate) const fn card_height(&self) -> i32 {
        self.row_height * self.row_count as i32
    }

    pub(crate) const fn card_bottom(&self) -> i32 {
        self.card_y + self.card_height()
    }

    pub(crate) const fn row_top(&self, row: usize) -> i32 {
        self.card_y + self.row_height * row as i32
    }

    pub(crate) fn divider_ys(&self) -> impl Iterator<Item = i32> {
        let card_y = self.card_y;
        let row_height = self.row_height;
        (1..self.row_count).map(move |row| card_y + row_height * row as i32)
    }

    pub(crate) fn scaled_card_rect(&self, dpi: f32) -> RECT {
        scaled_rect(
            self.card_x,
            self.card_y,
            self.card_width,
            self.card_height(),
            dpi,
        )
    }
}

pub(crate) const CARD_SECTIONS: [CardSectionLayout; 4] = [
    CardSectionLayout::new("Hand", 60, 84, 2),
    CardSectionLayout::new("Tap Effect", 180, 204, 1),
    CardSectionLayout::new("Sound", 258, 282, 2),
    CardSectionLayout::new("Global Hotkeys", 378, 402, HOTKEYS_REGISTRY.len()),
];

pub(crate) const ID_CLOSE: usize = 2001;
pub(crate) const ID_RESTORE_DEFAULTS: usize = 2004;
pub(crate) const ID_STYLE_COMBO: usize = 2100;
pub(crate) const ID_SOUND_COMBO: usize = 2101;
pub(crate) const ID_EFFECT_COMBO: usize = 2102;
pub(crate) const ID_HOTKEY_BASE: usize = 2300;
pub(crate) const ID_SIZE_SLIDER: usize = 2401;
pub(crate) const ID_VOLUME_SLIDER: usize = 2402;
pub(crate) const ID_SIZE_LABEL: usize = 2501;
pub(crate) const ID_VOLUME_LABEL: usize = 2502;
pub(crate) const ID_WARNING: usize = 2503;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlKind {
    Static,
    ComboBox,
    Trackbar,
    Edit,
    Button,
}

impl ControlKind {
    fn class_name(self) -> PCWSTR {
        match self {
            Self::Static => w!("Static"),
            Self::ComboBox => w!("ComboBox"),
            Self::Trackbar => w!("msctls_trackbar32"),
            Self::Edit => w!("Edit"),
            Self::Button => w!("Button"),
        }
    }
}

/// Pure 96-DPI blueprint for one Settings dialog child control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ControlSpec {
    pub(crate) kind: ControlKind,
    pub(crate) text: String,
    pub(crate) style: u32,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) id: usize,
    pub(crate) font_role: FontRole,
}

impl ControlSpec {
    pub(crate) fn is_tab_stop(&self) -> bool {
        self.id != 0 && self.id != ID_WARNING
    }
}

/// Builds the ordered 96-DPI child control list for the four-section Settings
/// layout (`Hand`, `Tap Effect`, `Sound`, `Hotkeys`, warning, footer).
pub(crate) fn settings_control_specs() -> Vec<ControlSpec> {
    let mut specs = Vec::new();
    let mut push = |kind: ControlKind,
                    text: &str,
                    style: u32,
                    x: i32,
                    y: i32,
                    width: i32,
                    height: i32,
                    id: usize,
                    font_role: FontRole| {
        specs.push(ControlSpec {
            kind,
            text: text.to_string(),
            style,
            x,
            y,
            width,
            height,
            id,
            font_role,
        });
    };

    const LABEL_X: i32 = 40;
    const LABEL_W: i32 = 260;
    const LABEL_H: i32 = 22;
    const LABEL_OFFSET_Y: i32 = 11;
    const COMBO_X: i32 = 350;
    const COMBO_W: i32 = 250;
    const COMBO_H: i32 = 28;
    const COMBO_OFFSET_Y: i32 = 7;
    const SLIDER_X: i32 = 350;
    const SLIDER_W: i32 = 188;
    const SLIDER_H: i32 = 24;
    const SLIDER_OFFSET_Y: i32 = 9;
    const EDIT_X: i32 = 546;
    const EDIT_W: i32 = 54;
    const EDIT_H: i32 = 26;
    const EDIT_OFFSET_Y: i32 = 8;

    let edit_style = (ES_MULTILINE | ES_RIGHT | ES_AUTOHSCROLL) as u32;
    let combo_style = (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32;

    push(
        ControlKind::Static,
        "Settings",
        SS_OWNERDRAW,
        CARD_X,
        14,
        CARD_WIDTH,
        36,
        0,
        FontRole::Title,
    );

    // Section 1: Hand
    let hand = CARD_SECTIONS[0];
    push(
        ControlKind::Static,
        hand.title,
        SS_OWNERDRAW,
        hand.header_x,
        hand.header_y,
        hand.header_width,
        hand.header_height,
        0,
        FontRole::Section,
    );
    let style_row = hand.row_top(0);
    push(
        ControlKind::Static,
        "Hand Style",
        SS_OWNERDRAW,
        LABEL_X,
        style_row + LABEL_OFFSET_Y,
        LABEL_W,
        LABEL_H,
        0,
        FontRole::Body,
    );
    push(
        ControlKind::ComboBox,
        "",
        combo_style,
        COMBO_X,
        style_row + COMBO_OFFSET_Y,
        COMBO_W,
        COMBO_H,
        ID_STYLE_COMBO,
        FontRole::Body,
    );
    let size_row = hand.row_top(1);
    push(
        ControlKind::Static,
        "Hand Size",
        SS_OWNERDRAW,
        LABEL_X,
        size_row + LABEL_OFFSET_Y,
        LABEL_W,
        LABEL_H,
        0,
        FontRole::Body,
    );
    push(
        ControlKind::Trackbar,
        "",
        TBS_NOTICKS,
        SLIDER_X,
        size_row + SLIDER_OFFSET_Y,
        SLIDER_W,
        SLIDER_H,
        ID_SIZE_SLIDER,
        FontRole::Body,
    );
    push(
        ControlKind::Edit,
        "100%",
        edit_style,
        EDIT_X,
        size_row + EDIT_OFFSET_Y,
        EDIT_W,
        EDIT_H,
        ID_SIZE_LABEL,
        FontRole::Body,
    );

    // Section 2: Tap Effect
    let tap_effect = CARD_SECTIONS[1];
    push(
        ControlKind::Static,
        tap_effect.title,
        SS_OWNERDRAW,
        tap_effect.header_x,
        tap_effect.header_y,
        tap_effect.header_width,
        tap_effect.header_height,
        0,
        FontRole::Section,
    );
    let effect_row = tap_effect.row_top(0);
    push(
        ControlKind::Static,
        "Tap Effect",
        SS_OWNERDRAW,
        LABEL_X,
        effect_row + LABEL_OFFSET_Y,
        LABEL_W,
        LABEL_H,
        0,
        FontRole::Body,
    );
    push(
        ControlKind::ComboBox,
        "",
        combo_style,
        COMBO_X,
        effect_row + COMBO_OFFSET_Y,
        COMBO_W,
        COMBO_H,
        ID_EFFECT_COMBO,
        FontRole::Body,
    );

    // Section 3: Sound
    let sound = CARD_SECTIONS[2];
    push(
        ControlKind::Static,
        sound.title,
        SS_OWNERDRAW,
        sound.header_x,
        sound.header_y,
        sound.header_width,
        sound.header_height,
        0,
        FontRole::Section,
    );
    let sound_row = sound.row_top(0);
    push(
        ControlKind::Static,
        "Click Sound",
        SS_OWNERDRAW,
        LABEL_X,
        sound_row + LABEL_OFFSET_Y,
        LABEL_W,
        LABEL_H,
        0,
        FontRole::Body,
    );
    push(
        ControlKind::ComboBox,
        "",
        combo_style,
        COMBO_X,
        sound_row + COMBO_OFFSET_Y,
        COMBO_W,
        COMBO_H,
        ID_SOUND_COMBO,
        FontRole::Body,
    );
    let volume_row = sound.row_top(1);
    push(
        ControlKind::Static,
        "Volume",
        SS_OWNERDRAW,
        LABEL_X,
        volume_row + LABEL_OFFSET_Y,
        LABEL_W,
        LABEL_H,
        0,
        FontRole::Body,
    );
    push(
        ControlKind::Trackbar,
        "",
        TBS_NOTICKS,
        SLIDER_X,
        volume_row + SLIDER_OFFSET_Y,
        SLIDER_W,
        SLIDER_H,
        ID_VOLUME_SLIDER,
        FontRole::Body,
    );
    push(
        ControlKind::Edit,
        "100%",
        edit_style,
        EDIT_X,
        volume_row + EDIT_OFFSET_Y,
        EDIT_W,
        EDIT_H,
        ID_VOLUME_LABEL,
        FontRole::Body,
    );

    // Section 4: Hotkeys
    let hotkeys = CARD_SECTIONS[3];
    push(
        ControlKind::Static,
        hotkeys.title,
        SS_OWNERDRAW,
        hotkeys.header_x,
        hotkeys.header_y,
        hotkeys.header_width,
        hotkeys.header_height,
        0,
        FontRole::Section,
    );
    for (index, binding) in HOTKEYS_REGISTRY.iter().enumerate() {
        let row = hotkeys.row_top(index);
        push(
            ControlKind::Static,
            binding.plain_label(),
            SS_OWNERDRAW,
            LABEL_X,
            row + LABEL_OFFSET_Y,
            360,
            LABEL_H,
            0,
            FontRole::Body,
        );
        push(
            ControlKind::Button,
            "",
            BS_OWNERDRAW as u32,
            420,
            row + 6,
            180,
            30,
            ID_HOTKEY_BASE + index,
            FontRole::Body,
        );
    }

    // Warning and footer
    push(
        ControlKind::Static,
        "",
        SS_OWNERDRAW,
        HEADER_X,
        626,
        HEADER_WIDTH,
        22,
        ID_WARNING,
        FontRole::Body,
    );
    push(
        ControlKind::Button,
        "Restore defaults",
        BS_OWNERDRAW as u32,
        CARD_X,
        672,
        136,
        32,
        ID_RESTORE_DEFAULTS,
        FontRole::Body,
    );
    push(
        ControlKind::Button,
        "Close",
        BS_OWNERDRAW as u32,
        520,
        672,
        96,
        32,
        ID_CLOSE,
        FontRole::ButtonPrimary,
    );

    specs
}

pub(crate) enum SettingsMessage {
    Ignored,
    Handled,
    Event(Event),
}

/// A key event seen while a Global Hotkey capture is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureKey {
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
pub(crate) enum SettingsIntent {
    Close,
    RestoreDefaults,
    ResizeDropdown(usize),
    ReadControls,
    CommitEdit(usize),
    StartCapture(usize),
    CancelCapture,
    Ignore,
}

pub(crate) fn hotkey_index(id: usize) -> Option<usize> {
    id.checked_sub(ID_HOTKEY_BASE)
        .filter(|index| *index < HOTKEYS_REGISTRY.len())
}

/// True while a trackbar thumb moves: these notifications only preview.
/// Release (`TB_THUMBPOSITION`/`TB_ENDTRACK`) and discrete steps persist.
pub(crate) fn slider_previews(wparam: usize) -> bool {
    // The low word is the notification; for TB_THUMBTRACK the high word is
    // the thumb position.
    (wparam & 0xFFFF) as u32 == TB_THUMBTRACK
}

pub(crate) fn settings_intent(id: usize, notification: usize) -> SettingsIntent {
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

struct CachedCardSurface {
    hbitmap: HBITMAP,
    width: i32,
    height: i32,
    dpi_bits: u32,
    palette: ThemePalette,
    mica_active: bool,
}

impl Drop for CachedCardSurface {
    fn drop(&mut self) {
        if !self.hbitmap.0.is_null() {
            unsafe {
                let _ = DeleteObject(self.hbitmap);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ButtonInteractionState {
    hovered_button: Option<HWND>,
    capturing_hotkey: Option<HWND>,
}

impl ButtonInteractionState {
    fn clear_hover(&mut self) -> Option<HWND> {
        self.hovered_button.take()
    }

    fn clear_all(&mut self) -> (Option<HWND>, Option<HWND>) {
        (self.hovered_button.take(), self.capturing_hotkey.take())
    }
}

struct SettingsThemeState {
    mode: ThemeMode,
    palette: ThemePalette,
    bg_brush: HBRUSH,
    card_brush: HBRUSH,
    control_brush: HBRUSH,
    mica_active: bool,
    dpi: f32,
    interaction: ButtonInteractionState,
    outside_card_statics: Vec<HWND>,
    card_surface: Option<CachedCardSurface>,
    pending_dpi: Option<(f32, RECT)>,
}

impl Drop for SettingsThemeState {
    fn drop(&mut self) {
        self.card_surface = None;
        unsafe {
            if !self.bg_brush.0.is_null() {
                let _ = DeleteObject(self.bg_brush);
            }
            if !self.card_brush.0.is_null() {
                let _ = DeleteObject(self.card_brush);
            }
            if !self.control_brush.0.is_null() {
                let _ = DeleteObject(self.control_brush);
            }
        }
    }
}

impl SettingsThemeState {
    fn render_theme(&self) -> RenderTheme<'_> {
        RenderTheme {
            dpi: self.dpi,
            mode: self.mode,
            palette: &self.palette,
            mica_active: self.mica_active,
        }
    }

    unsafe fn background_brush(&self) -> HBRUSH {
        if self.mica_active {
            HBRUSH(GetStockObject(BLACK_BRUSH).0)
        } else {
            self.bg_brush
        }
    }

    unsafe fn ensure_card_bitmap(&mut self, hdc: HDC, width: i32, height: i32) -> Option<HBITMAP> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let dpi_bits = self.dpi.to_bits();
        let needs_rebuild = match &self.card_surface {
            Some(cached) => {
                cached.width != width
                    || cached.height != height
                    || cached.dpi_bits != dpi_bits
                    || cached.palette != self.palette
                    || cached.mica_active != self.mica_active
            }
            None => true,
        };
        if needs_rebuild {
            self.card_surface = None;
            let pixmap = render_cards_pixmap(width as u32, height as u32, self.render_theme())?;
            let mem_dc = CreateCompatibleDC(hdc);
            if mem_dc.is_invalid() {
                return None;
            }
            let dib = create_top_down_dib(mem_dc, width, height);
            let _ = DeleteDC(mem_dc);
            let (hbitmap, bits) = dib.ok()?;
            copy_pixmap_to_dib_bgra(&pixmap, bits);
            self.card_surface = Some(CachedCardSurface {
                hbitmap,
                width,
                height,
                dpi_bits,
                palette: self.palette,
                mica_active: self.mica_active,
            });
        }
        self.card_surface.as_ref().map(|c| c.hbitmap)
    }

    unsafe fn paint_cards(&mut self, hdc: HDC, client: RECT, dirty: RECT) {
        let width = client.right - client.left;
        let height = client.bottom - client.top;
        let dirty_w = dirty.right - dirty.left;
        let dirty_h = dirty.bottom - dirty.top;
        if dirty_w <= 0 || dirty_h <= 0 {
            return;
        }
        if let Some(hbitmap) = self.ensure_card_bitmap(hdc, width, height) {
            let mem_dc = CreateCompatibleDC(hdc);
            if !mem_dc.is_invalid() {
                let old = SelectObject(mem_dc, hbitmap);
                let _ = BitBlt(
                    hdc, dirty.left, dirty.top, dirty_w, dirty_h, mem_dc, dirty.left, dirty.top,
                    SRCCOPY,
                );
                let _ = SelectObject(mem_dc, old);
                let _ = DeleteDC(mem_dc);
                return;
            }
        }
        let _ = FillRect(hdc, &dirty, self.background_brush());
    }
}

/// One Settings child control and its 96-DPI design rectangle, kept so the
/// layout can be re-scaled when the window moves to a different-DPI monitor.
struct SettingsControl {
    hwnd: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    font_role: FontRole,
}

pub(crate) struct SettingsDialog {
    hwnd: HWND,
    draft: Settings,
    style_combo: HWND,
    sound_combo: HWND,
    effect_combo: HWND,
    hotkey_items: Vec<(Hotkey, HWND)>,
    tooltip: HWND,
    controls: Vec<SettingsControl>,
    child_hwnds: Vec<HWND>,
    tab_order: Vec<HWND>,
    size_slider: HWND,
    volume_slider: HWND,
    size_label: HWND,
    volume_label: HWND,
    warning: HWND,
    fonts: SettingsFonts,
    capturing: Option<Hotkey>,
    capture_mods: Modifiers,
}

impl SettingsDialog {
    pub(crate) fn new(
        class_name: PCWSTR,
        instance: HINSTANCE,
        original: Settings,
    ) -> Result<Self, String> {
        COMMON_CONTROLS.call_once(|| unsafe {
            let info = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_BAR_CLASSES | ICC_WIN95_CLASSES,
            };
            let _ = InitCommonControlsEx(&info);
        });

        unsafe {
            let mut pointer = POINT::default();
            let _ = GetCursorPos(&mut pointer);
            let (work, dpi) = pointer_monitor_placement(pointer)
                .ok_or_else(|| "Could not locate the pointer's display.".to_string())?;
            let scale = |value: i32| (value as f32 * dpi) as i32;
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
            let ex_style = WINDOW_EX_STYLE::default();
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: scale(SETTINGS_CLIENT_WIDTH),
                bottom: scale(SETTINGS_CLIENT_HEIGHT),
            };
            let dpi_u32 = (dpi * 96.0).round() as u32;
            AdjustWindowRectExForDpi(&mut rect, style, false, ex_style, dpi_u32)
                .map_err(|error| format!("Could not size Settings window: {error:?}"))?;
            let outer_width = rect.right - rect.left;
            let outer_height = rect.bottom - rect.top;
            let (x, y) = center_window_in_work_area(work, outer_width, outer_height);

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

            let mut fonts = SettingsFonts::new(dpi);

            let creation_error = RefCell::new(None::<String>);
            let mut controls = Vec::new();
            let mut child_hwnds = Vec::new();
            let mut tab_order = Vec::new();
            let mut style_combo = HWND::default();
            let mut sound_combo = HWND::default();
            let mut effect_combo = HWND::default();
            let mut size_slider = HWND::default();
            let mut volume_slider = HWND::default();
            let mut size_label = HWND::default();
            let mut volume_label = HWND::default();
            let mut warning = HWND::default();
            let mut hotkey_items = Vec::new();
            let mut tooltip_targets = Vec::new();
            let mut outside_card_statics = Vec::new();

            for spec in settings_control_specs() {
                let label = wide_text(&spec.text);
                let is_tab_stop = spec.is_tab_stop();
                let tab_stop = if is_tab_stop {
                    WS_TABSTOP
                } else {
                    WINDOW_STYLE::default()
                };
                let control = match CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    spec.kind.class_name(),
                    PCWSTR(label.as_ptr()),
                    WS_CHILD | WS_VISIBLE | tab_stop | WINDOW_STYLE(spec.style),
                    scale(spec.x),
                    scale(spec.y),
                    scale(spec.width),
                    scale(spec.height),
                    hwnd,
                    HMENU(spec.id as *mut _),
                    instance,
                    None,
                ) {
                    Ok(control) => {
                        let font = fonts.for_role(spec.font_role);
                        SendMessageW(control, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
                        if spec.kind == ControlKind::Button {
                            install_userdata_subclass(control, button_hover_wnd_proc);
                        } else if spec.kind == ControlKind::ComboBox {
                            install_userdata_subclass(control, combo_hover_wnd_proc);
                        } else if spec.kind == ControlKind::Edit {
                            install_userdata_subclass(control, edit_mica_wnd_proc);
                        } else if spec.kind == ControlKind::Static && !is_inside_any_card(spec.y) {
                            outside_card_statics.push(control);
                        }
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
                    x: spec.x,
                    y: spec.y,
                    width: spec.width,
                    height: spec.height,
                    font_role: spec.font_role,
                });
                child_hwnds.push(control);
                if is_tab_stop {
                    tab_order.push(control);
                }
                match spec.id {
                    ID_STYLE_COMBO => style_combo = control,
                    ID_SOUND_COMBO => sound_combo = control,
                    ID_EFFECT_COMBO => effect_combo = control,
                    ID_SIZE_SLIDER => size_slider = control,
                    ID_VOLUME_SLIDER => volume_slider = control,
                    ID_SIZE_LABEL => size_label = control,
                    ID_VOLUME_LABEL => volume_label = control,
                    ID_WARNING => warning = control,
                    id => {
                        if let Some(index) = hotkey_index(id) {
                            hotkey_items.push((HOTKEYS_REGISTRY[index].hotkey, control));
                        }
                    }
                }
                if let Some(tip) = control_tooltip_text(spec.id) {
                    tooltip_targets.push((control, tip));
                }
            }

            if let Some(error) = creation_error.borrow_mut().take() {
                let _ = DestroyWindow(hwnd);
                fonts.delete();
                return Err(error);
            }

            let _ = BufferedPaintInit();

            for style in HAND_STYLES {
                let label = wide_text(style.label);
                SendMessageW(
                    style_combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(label.as_ptr() as isize),
                );
            }
            for effect in TAP_EFFECTS {
                let label = wide_text(effect.label);
                SendMessageW(
                    effect_combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(label.as_ptr() as isize),
                );
            }
            for sound in CLICK_SOUNDS {
                let label = wide_text(sound.label);
                SendMessageW(
                    sound_combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(label.as_ptr() as isize),
                );
            }

            let initial_mode = resolve_theme_mode();
            let initial_palette = active_palette(initial_mode);
            let initial_brush = CreateSolidBrush(rgb_to_colorref(initial_palette.window_bg));
            let initial_card_brush = CreateSolidBrush(rgb_to_colorref(initial_palette.card_bg));
            let initial_control_brush =
                CreateSolidBrush(rgb_to_colorref(initial_palette.control_bg));
            let theme_state = Box::into_raw(Box::new(SettingsThemeState {
                mode: initial_mode,
                palette: initial_palette,
                bg_brush: initial_brush,
                card_brush: initial_card_brush,
                control_brush: initial_control_brush,
                mica_active: false,
                dpi,
                interaction: ButtonInteractionState::default(),
                outside_card_statics,
                card_surface: None,
                pending_dpi: None,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, theme_state as isize);

            let tooltip = CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                PCWSTR::null(),
                WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                hwnd,
                None,
                instance,
                None,
            )
            .unwrap_or_default();
            if !tooltip.0.is_null() {
                for (target_hwnd, tip) in &tooltip_targets {
                    let mut tip_text = wide_text(tip);
                    let ti = TTTOOLINFOW {
                        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                        uFlags: TTF_SUBCLASS | TTF_IDISHWND,
                        hwnd,
                        uId: target_hwnd.0 as usize,
                        hinst: instance,
                        lpszText: PWSTR(tip_text.as_mut_ptr()),
                        ..Default::default()
                    };
                    SendMessageW(
                        tooltip,
                        TTM_ADDTOOLW,
                        WPARAM(0),
                        LPARAM(&ti as *const TTTOOLINFOW as isize),
                    );
                }
            }

            let mut dialog = Self {
                hwnd,
                draft: original,
                style_combo,
                sound_combo,
                effect_combo,
                hotkey_items,
                tooltip,
                controls,
                child_hwnds,
                tab_order,
                size_slider,
                volume_slider,
                size_label,
                volume_label,
                warning,
                fonts,
                capturing: None,
                capture_mods: Modifiers::default(),
            };
            dialog.apply_combo_heights(dpi);
            for combo in [style_combo, effect_combo, sound_combo] {
                resize_combo_dropdown(combo);
            }
            dialog.set_theme(initial_mode);
            dialog.sync_controls();
            Ok(dialog)
        }
    }

    pub(crate) fn hotkey_control(&self, id: usize) -> Option<(Hotkey, HWND)> {
        let index = hotkey_index(id)?;
        Some((
            HOTKEYS_REGISTRY.get(index)?.hotkey,
            self.hotkey_items.get(index)?.1,
        ))
    }

    /// Whether `hwnd` is one of the hotkey buttons a capture takes keys from:
    /// key events for it belong to the capture, not to focus movement.
    pub(crate) fn is_capture_target(&self, hwnd: HWND) -> bool {
        self.capturing.is_some() && self.hotkey_items.iter().any(|(_, item)| *item == hwnd)
    }

    fn set_capturing_visual(&self, target: Option<HWND>) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            if !ptr.is_null() {
                let prev = (*ptr).interaction.capturing_hotkey;
                (*ptr).interaction.capturing_hotkey = target;
                if let Some(old) = prev {
                    if prev != target {
                        let _ = InvalidateRect(old, None, false);
                    }
                }
                if let Some(new_hwnd) = target {
                    let _ = InvalidateRect(new_hwnd, None, false);
                }
            }
        }
    }

    fn clear_interaction_visuals(&self, clear_capture: bool) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            if !ptr.is_null() {
                let (prev_hovered, prev_capturing) = if clear_capture {
                    (*ptr).interaction.clear_all()
                } else {
                    ((*ptr).interaction.clear_hover(), None)
                };
                if let Some(hwnd) = prev_hovered {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if let Some(hwnd) = prev_capturing {
                    if Some(hwnd) != prev_hovered {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
        }
    }

    fn set_warning(&self, text: &str) {
        Self::set_text(self.warning, text);
        unsafe {
            if !self.warning.0.is_null() {
                let _ = InvalidateRect(self.warning, None, true);
                let mut rc = RECT::default();
                if GetWindowRect(self.warning, &mut rc).is_ok() {
                    let mut pts = [
                        POINT {
                            x: rc.left,
                            y: rc.top,
                        },
                        POINT {
                            x: rc.right,
                            y: rc.bottom,
                        },
                    ];
                    let _ = MapWindowPoints(None, self.hwnd, &mut pts);
                    let parent_rc = RECT {
                        left: pts[0].x,
                        top: pts[0].y,
                        right: pts[1].x,
                        bottom: pts[1].y,
                    };
                    let _ = InvalidateRect(self.hwnd, Some(&parent_rc), true);
                }
            }
        }
    }

    pub(crate) fn start_capture(&mut self, id: usize) {
        let Some((hotkey, hwnd)) = self.hotkey_control(id) else {
            return;
        };
        if self.capturing.is_some() {
            self.sync_controls();
        }
        self.capturing = Some(hotkey);
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);
        self.set_capturing_visual(Some(hwnd));
        Self::set_text(hwnd, "Press a key…");
    }

    pub(crate) fn cancel_capture(&mut self) {
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        self.set_capturing_visual(None);
        self.sync_controls();
    }

    pub(crate) fn track_capture_key(&mut self, key: CaptureKey) -> bool {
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

    pub(crate) fn finish_capture(&mut self, vk: u32) -> Option<Event> {
        self.capturing?;
        let mut mods = self.capture_mods;
        unsafe {
            for (key, flag) in MODIFIER_KEYS {
                if GetKeyState(key as i32) < 0 {
                    mods.insert(flag);
                }
            }
        }
        self.finish_capture_spec(HotkeySpec::new(mods.bits(), vk))
    }

    pub(crate) fn finish_capture_spec(&mut self, spec: HotkeySpec) -> Option<Event> {
        let hotkey = self.capturing?;
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        self.set_capturing_visual(None);
        if let Some(other) = self.draft.hotkeys.conflicts(hotkey, spec) {
            self.set_warning(&conflict_warning_text(self.draft.hotkeys, other));
            self.sync_controls();
            return None;
        }
        self.set_warning(if spec.mods.is_empty() {
            "No modifier: this key may interfere with typing."
        } else {
            ""
        });
        self.draft.hotkeys.replace(hotkey, spec);
        self.sync_controls();
        Some(Event::SettingsChanged(self.draft))
    }

    pub(crate) fn restore_defaults(&mut self) -> Event {
        self.draft = Settings::default();
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        self.set_capturing_visual(None);
        self.set_warning("");
        self.sync_controls();
        Event::SettingsChanged(self.draft)
    }

    pub(crate) fn center_edit_vertically(&self, edit: HWND) {
        unsafe {
            let hdc = GetDC(edit);
            let old_font = SelectObject(hdc, self.fonts.body);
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
            let desired_top =
                edit_vertical_padding(client_height, tm.tmAscent, tm.tmInternalLeading);
            let set_rect = |top: i32| {
                let mut rect = RECT {
                    left: client.left + 4,
                    top,
                    right: client.right - 4,
                    bottom: client.bottom.max(top + tm.tmHeight + 2),
                };
                SendMessageW(
                    edit,
                    EM_SETRECT,
                    WPARAM(0),
                    LPARAM(&mut rect as *mut RECT as isize),
                );
            };
            set_rect(desired_top);
            // ComCtl32 v6 Edit controls with WS_BORDER automatically inset the
            // formatting rect passed to EM_SETRECT; read back EM_GETRECT and
            // compensate for any border inset so ink stays vertically centered.
            let mut actual = RECT::default();
            SendMessageW(
                edit,
                0x00B2, // EM_GETRECT
                WPARAM(0),
                LPARAM(&mut actual as *mut RECT as isize),
            );
            let inset = actual.top - desired_top;
            if inset > 0 {
                set_rect((desired_top - inset).max(0));
            }
        }
    }

    pub(crate) fn set_text(hwnd: HWND, text: &str) {
        let label = wide_text(text);
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(label.as_ptr()));
            if !hwnd.0.is_null() {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }

    pub(crate) fn get_text(hwnd: HWND) -> String {
        unsafe {
            let expected = GetWindowTextLengthW(hwnd);
            if expected <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; expected as usize + 1];
            let len = GetWindowTextW(hwnd, &mut buf) as usize;
            String::from_utf16_lossy(&buf[..len])
        }
    }

    pub(crate) fn commit_percentage_edit(&mut self, hwnd: HWND) -> Option<Event> {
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

    pub(crate) fn sync_controls(&mut self) {
        unsafe {
            SendMessageW(
                self.size_slider,
                TBM_SETRANGE,
                WPARAM(1),
                LPARAM((50u32 | (200u32 << 16)) as isize),
            );
            SendMessageW(
                self.volume_slider,
                TBM_SETRANGE,
                WPARAM(1),
                LPARAM((100u32 << 16) as isize),
            );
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
            let _ = InvalidateRect(self.size_slider, None, false);
            let _ = InvalidateRect(self.volume_slider, None, false);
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

    pub(crate) fn read_controls(&mut self) -> Event {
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
            let slider = SendMessageW(self.size_slider, TBM_GETPOS, WPARAM(0), LPARAM(0));
            self.draft.scale_pct = (slider.0 as u32).clamp(50, 200);
            let slider = SendMessageW(self.volume_slider, TBM_GETPOS, WPARAM(0), LPARAM(0));
            self.draft.volume = (slider.0 as u8).clamp(0, 100);
        }
        Self::set_text(self.size_label, &format!("{}%", self.draft.scale_pct));
        Self::set_text(self.volume_label, &format!("{}%", self.draft.volume));
        Event::SettingsChanged(self.draft)
    }

    pub(crate) fn advance_focus(&self, reverse: bool) {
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

    fn apply_combo_heights(&self, dpi: f32) {
        let face_height = ((26.0 * dpi).round() as isize).max(16);
        let item_height = ((30.0 * dpi).round() as isize).max(20);
        unsafe {
            for combo in [self.style_combo, self.sound_combo, self.effect_combo] {
                SendMessageW(
                    combo,
                    CB_SETITEMHEIGHT,
                    WPARAM((-1isize) as usize),
                    LPARAM(face_height),
                );
                SendMessageW(combo, CB_SETITEMHEIGHT, WPARAM(0), LPARAM(item_height));
            }
        }
    }

    pub(crate) fn set_theme(&self, mode: ThemeMode) {
        let dark = mode == ThemeMode::Dark;
        let palette = active_palette(mode);
        allow_dark_mode(self.hwnd, dark);
        set_title_bar_theme(self.hwnd, dark);
        let mica_active = apply_window_chrome(self.hwnd, mode);
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            if !ptr.is_null() {
                let state = &mut *ptr;
                let new_brush = CreateSolidBrush(rgb_to_colorref(palette.window_bg));
                if !state.bg_brush.0.is_null() {
                    let _ = DeleteObject(state.bg_brush);
                }
                let new_card_brush = CreateSolidBrush(rgb_to_colorref(palette.card_bg));
                if !state.card_brush.0.is_null() {
                    let _ = DeleteObject(state.card_brush);
                }
                let new_control_brush = CreateSolidBrush(rgb_to_colorref(palette.control_bg));
                if !state.control_brush.0.is_null() {
                    let _ = DeleteObject(state.control_brush);
                }
                state.mode = mode;
                state.palette = palette;
                state.bg_brush = new_brush;
                state.card_brush = new_card_brush;
                state.control_brush = new_control_brush;
                state.mica_active = mica_active;
                state.card_surface = None;
            }
        }

        let (standard_subapp, combo_subapp, subid) = match mode {
            ThemeMode::Dark => ("DarkMode_Explorer", "DarkMode_CFD", None),
            ThemeMode::Light => ("Explorer", "Explorer", None),
            ThemeMode::HighContrast => ("", "", Some("")),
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
            } else {
                set_window_theme(hwnd, standard_subapp, subid);
            }
        }
        if !self.tooltip.0.is_null() {
            allow_dark_mode(self.tooltip, dark);
            set_window_theme(self.tooltip, standard_subapp, subid);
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

    pub(crate) fn refresh(&mut self, settings: Settings) {
        if self.draft == settings {
            return;
        }
        self.draft = settings;
        self.sync_controls();
    }

    pub(crate) fn reset(&mut self, settings: Settings) {
        self.draft = settings;
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        self.clear_interaction_visuals(true);
        self.set_warning("");
        self.sync_controls();
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Routes a UI-loop window message belonging to the Settings dialog,
    /// returning an `Event` when user interaction changes state.
    pub(crate) fn handle_message(&mut self, raw: MSG) -> SettingsMessage {
        let msg = MSG {
            message: unwrap_forwarded_message(raw.message),
            ..raw
        };

        if msg.message == WM_COMMAND && msg.hwnd == self.hwnd {
            let id = msg.wParam.0 & 0xFFFF;
            let notification = (msg.wParam.0 >> 16) & 0xFFFF;
            match settings_intent(id, notification) {
                SettingsIntent::Close => {
                    return SettingsMessage::Event(self.commit_and_close());
                }
                SettingsIntent::RestoreDefaults => {
                    return SettingsMessage::Event(self.restore_defaults());
                }
                SettingsIntent::ResizeDropdown(id) => {
                    let combo = match id {
                        ID_STYLE_COMBO => self.style_combo,
                        ID_SOUND_COMBO => self.sound_combo,
                        ID_EFFECT_COMBO => self.effect_combo,
                        _ => unreachable!("ResizeDropdown only targets combo boxes"),
                    };
                    resize_combo_dropdown(combo);
                    return SettingsMessage::Handled;
                }
                SettingsIntent::ReadControls => {
                    return SettingsMessage::Event(self.read_controls());
                }
                SettingsIntent::CommitEdit(id) => {
                    let target = if id == ID_SIZE_LABEL {
                        self.size_label
                    } else {
                        self.volume_label
                    };
                    return match self.commit_percentage_edit(target) {
                        Some(event) => SettingsMessage::Event(event),
                        None => SettingsMessage::Handled,
                    };
                }
                SettingsIntent::StartCapture(id) => {
                    self.start_capture(id);
                    return SettingsMessage::Handled;
                }
                SettingsIntent::CancelCapture => {
                    if self.capturing.is_some() {
                        self.cancel_capture();
                    }
                    return SettingsMessage::Handled;
                }
                SettingsIntent::Ignore => {}
            }
        }

        if msg.message == WM_HSCROLL && msg.hwnd == self.hwnd {
            // Trackbars send one WM_HSCROLL per position while a thumb moves:
            // preview while dragging, persist on release or a discrete step.
            let event = self.read_controls();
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
            && msg.hwnd == self.hwnd
            && (msg.wParam.0 & 0xFFFF) == 0
            && self.capturing.is_some()
        {
            self.cancel_capture();
            return SettingsMessage::Handled;
        }

        if msg.message == WM_CLOSE && msg.hwnd == self.hwnd {
            return SettingsMessage::Event(self.commit_and_close());
        }

        if msg.message == WM_HOTKEY && self.capturing.is_some() {
            if let Some(pressed) = hotkey_from_id(msg.wParam.0 as i32) {
                let spec = self.draft.hotkeys.spec(pressed);
                return match self.finish_capture_spec(spec) {
                    Some(event) => SettingsMessage::Event(event),
                    None => SettingsMessage::Handled,
                };
            }
        }

        if msg.message == WM_KEYDOWN
            && (msg.hwnd == self.size_label || msg.hwnd == self.volume_label)
        {
            let vk = msg.wParam.0 as u32;
            if vk == VK_RETURN.0 as u32 {
                return match self.commit_percentage_edit(msg.hwnd) {
                    Some(event) => SettingsMessage::Event(event),
                    None => SettingsMessage::Handled,
                };
            }
            if vk == VK_ESCAPE.0 as u32 {
                self.sync_controls();
                return SettingsMessage::Handled;
            }
        }

        if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) && self.is_capture_target(msg.hwnd) {
            let vk = msg.wParam.0 as u32;
            if vk == VK_ESCAPE.0 as u32 {
                self.cancel_capture();
                return SettingsMessage::Handled;
            }
            if vk == VK_TAB.0 as u32 {
                // Cancel capture and let the Tab handler below advance focus.
                self.cancel_capture();
            } else if self.track_capture_key(CaptureKey::Down(vk)) {
                return SettingsMessage::Handled;
            } else {
                return match self.finish_capture(vk) {
                    Some(event) => SettingsMessage::Event(event),
                    None => SettingsMessage::Handled,
                };
            }
        }

        if matches!(msg.message, WM_KEYUP | WM_SYSKEYUP)
            && self.is_capture_target(msg.hwnd)
            && self.track_capture_key(CaptureKey::Up(msg.wParam.0 as u32))
        {
            return SettingsMessage::Handled;
        }

        if raw.message == WM_KEYDOWN && self.tab_order.contains(&raw.hwnd) {
            let vk = raw.wParam.0 as u32;
            if vk == VK_TAB.0 as u32 {
                let reverse = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
                self.advance_focus(reverse);
                return SettingsMessage::Handled;
            }
            if vk == VK_RETURN.0 as u32 {
                let id = unsafe { GetDlgCtrlID(raw.hwnd) } as usize;
                if id == ID_CLOSE || id == ID_RESTORE_DEFAULTS || self.hotkey_control(id).is_some()
                {
                    unsafe {
                        SendMessageW(raw.hwnd, BM_CLICK, WPARAM(0), LPARAM(0));
                    }
                } else {
                    self.close();
                }
                return SettingsMessage::Handled;
            }
        }

        SettingsMessage::Ignored
    }

    /// Takes the DPI and suggested rectangle stashed by `settings_wnd_proc` on
    /// `WM_DPICHANGED`, if any.
    pub(crate) fn take_pending_dpi(&self) -> Option<(f32, RECT)> {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            if ptr.is_null() {
                None
            } else {
                (*ptr).pending_dpi.take()
            }
        }
    }

    /// Re-lays out the dialog for a new monitor DPI: a fresh font applied to
    /// every control, every control re-scaled from its design rectangle, and
    /// the window resized to the suggested rectangle Windows sends with
    /// `WM_DPICHANGED`.
    pub(crate) fn relayout(&mut self, dpi: f32, suggested: RECT) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            if !ptr.is_null() {
                (*ptr).dpi = dpi;
                (*ptr).card_surface = None;
            }
            let mut fonts = SettingsFonts::new(dpi);
            if fonts.is_valid() {
                let mut old = std::mem::replace(&mut self.fonts, fonts);
                for control in &self.controls {
                    let font = self.fonts.for_role(control.font_role);
                    SendMessageW(control.hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
                }
                old.delete();
            } else {
                fonts.delete();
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
        self.apply_combo_heights(dpi);
        self.center_edit_vertically(self.size_label);
        self.center_edit_vertically(self.volume_label);
        self.sync_controls();
    }

    pub(crate) fn show(&mut self) {
        self.clear_interaction_visuals(false);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.style_combo);
        }
    }

    pub(crate) fn close(&mut self) {
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        self.clear_interaction_visuals(true);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Read the final control values and hide the dialog: the commit for both
    /// the Close button and the window's close box.
    pub(crate) fn commit_and_close(&mut self) -> Event {
        let event = self.read_controls();
        self.close();
        event
    }
}

impl Drop for SettingsDialog {
    fn drop(&mut self) {
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        unsafe {
            let ptr = if !self.hwnd.0.is_null() {
                let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
                ptr
            } else {
                std::ptr::null_mut()
            };
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
            self.fonts.delete();
            if !self.hwnd.0.is_null() {
                let _ = BufferedPaintUnInit();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MOD_CONTROL;
    use std::thread;
    use std::time::Duration;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;

    #[test]
    pub(crate) fn parse_percentage_trims_clamps_and_rejects_invalid_text() {
        assert_eq!(parse_percentage("100%", 50, 200), Some(100));
        assert_eq!(parse_percentage(" 75 ", 50, 200), Some(75));
        assert_eq!(parse_percentage("10%", 50, 200), Some(50));
        assert_eq!(parse_percentage("300", 50, 200), Some(200));
        assert_eq!(parse_percentage("0", 0, 100), Some(0));
        assert_eq!(parse_percentage("", 0, 100), None);
        assert_eq!(parse_percentage("abc%", 0, 100), None);
    }

    #[test]
    pub(crate) fn settings_buttons_act_only_on_clicks() {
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
    pub(crate) fn slider_dragging_previews_and_every_other_notification_persists() {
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
    pub(crate) fn settings_controls_route_by_notification() {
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
    pub(crate) fn capture_modifiers_follow_key_down_and_up() {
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
    pub(crate) fn capture_targets_are_the_hotkey_buttons_while_capturing() {
        let target = HWND(0x1234 as *mut _);
        let other = HWND(0x5678 as *mut _);
        // Built by hand: this only decides which window a capture takes keys from.
        let mut dialog = SettingsDialog {
            hwnd: HWND::default(),
            draft: Settings::default(),
            style_combo: HWND::default(),
            sound_combo: HWND::default(),
            effect_combo: HWND::default(),
            hotkey_items: vec![(Hotkey::ToggleActive, target)],
            tooltip: HWND::default(),
            controls: Vec::new(),
            child_hwnds: Vec::new(),
            tab_order: Vec::new(),
            size_slider: HWND::default(),
            volume_slider: HWND::default(),
            size_label: HWND::default(),
            volume_label: HWND::default(),
            warning: HWND::default(),
            fonts: SettingsFonts::default(),
            capturing: None,
            capture_mods: Modifiers::default(),
        };
        // No capture in progress: no window owns the keys.
        assert!(!dialog.is_capture_target(target));
        dialog.capturing = Some(Hotkey::ToggleActive);
        assert!(dialog.is_capture_target(target));
        assert!(!dialog.is_capture_target(other), "not a hotkey button");
        dialog.capturing = None;
        assert!(!dialog.is_capture_target(target));
    }

    #[test]
    fn interaction_state_clears_stale_hover_on_show_and_all_on_close_or_reset() {
        let close_btn = HWND(0x1001 as *mut _);
        let hotkey_btn = HWND(0x1002 as *mut _);
        let mut state = ButtonInteractionState {
            hovered_button: Some(close_btn),
            capturing_hotkey: Some(hotkey_btn),
        };

        // Re-showing clears any stale hover without touching capture state.
        assert_eq!(state.clear_hover(), Some(close_btn));
        assert_eq!(state.hovered_button, None);
        assert_eq!(state.capturing_hotkey, Some(hotkey_btn));

        // Closing or resetting clears both hover and capture visuals.
        state.hovered_button = Some(close_btn);
        assert_eq!(state.clear_all(), (Some(close_btn), Some(hotkey_btn)));
        assert_eq!(state.hovered_button, None);
        assert_eq!(state.capturing_hotkey, None);
    }

    #[test]
    fn edit_direct_dc_messages_trigger_mica_invalidation_while_lifecycle_messages_do_not() {
        for msg in [
            WM_CHAR,
            WM_KEYDOWN,
            WM_KEYUP,
            WM_LBUTTONDOWN,
            WM_LBUTTONUP,
            WM_MOUSEMOVE,
            WM_SETFOCUS,
            WM_KILLFOCUS,
            WM_PASTE,
            WM_CUT,
            WM_UNDO,
            EM_SETSEL,
        ] {
            assert!(
                is_edit_direct_dc_message(msg),
                "message {msg} can paint via direct GetDC and must trigger invalidation under Mica"
            );
        }
        for msg in [WM_PAINT, WM_ERASEBKGND, WM_NCDESTROY, WM_GETTEXT] {
            assert!(
                !is_edit_direct_dc_message(msg),
                "message {msg} must not trigger extra invalidation"
            );
        }
    }

    #[test]
    pub(crate) fn dpi_changed_unpacks_the_new_dpi_scale() {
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
    pub(crate) fn settings_controls_scale_from_96_dpi_design_units() {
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
    #[ignore = "desktop GUI probe"]
    pub(crate) fn settings_edit_vertical_centering_probe() {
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
            let old_font = SelectObject(hdc_edit, dialog.fonts.body);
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
    fn a_dpi_message_without_a_suggested_rect_is_not_dereferenced() {
        let suggested = RECT {
            left: 10,
            top: 20,
            right: 610,
            bottom: 640,
        };
        assert_eq!(
            dpi_suggested_rect(LPARAM(&suggested as *const RECT as isize)),
            Some(suggested)
        );
        assert_eq!(dpi_suggested_rect(LPARAM(0)), None);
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
    fn font_face_falls_back_to_segoe_ui_when_variable_is_unavailable() {
        assert_eq!(
            resolve_font_face(FontRole::Title, true, true),
            "Segoe UI Variable Display"
        );
        assert_eq!(
            resolve_font_face(FontRole::Section, true, true),
            "Segoe UI Variable Text"
        );
        assert_eq!(
            resolve_font_face(FontRole::ButtonPrimary, true, true),
            "Segoe UI Variable Text"
        );
        assert_eq!(
            resolve_font_face(FontRole::Body, true, true),
            "Segoe UI Variable Text"
        );

        assert_eq!(resolve_font_face(FontRole::Title, false, false), "Segoe UI");
        assert_eq!(
            resolve_font_face(FontRole::Section, false, false),
            "Segoe UI"
        );
        assert_eq!(
            resolve_font_face(FontRole::ButtonPrimary, false, false),
            "Segoe UI"
        );
        assert_eq!(resolve_font_face(FontRole::Body, false, false), "Segoe UI");

        assert_eq!(resolve_font_face(FontRole::Title, false, true), "Segoe UI");
        assert_eq!(
            resolve_font_face(FontRole::Body, false, true),
            "Segoe UI Variable Text"
        );
    }

    #[test]
    fn font_specs_scale_negative_em_heights_and_weights_by_role() {
        assert_eq!(font_spec(FontRole::Title, 1.0), (-24, 600));
        assert_eq!(font_spec(FontRole::Section, 1.0), (-13, 600));
        assert_eq!(font_spec(FontRole::ButtonPrimary, 1.0), (-14, 600));
        assert_eq!(font_spec(FontRole::Body, 1.0), (-14, 400));

        assert_eq!(font_spec(FontRole::Title, 1.5), (-36, 600));
        assert_eq!(font_spec(FontRole::Section, 1.5), (-20, 600));
        assert_eq!(font_spec(FontRole::ButtonPrimary, 1.5), (-21, 600));
        assert_eq!(font_spec(FontRole::Body, 1.5), (-21, 400));
    }

    #[test]
    fn edit_vertical_padding_centers_cap_height_inside_client_rect() {
        assert_eq!(edit_vertical_padding(22, 15, 5), 1);
        assert_eq!(edit_vertical_padding(24, 15, 5), 2);
        assert_eq!(edit_vertical_padding(18, 15, 5), 0);
    }

    #[test]
    fn window_centering_centers_when_fitting_and_clamps_to_work_area_origin() {
        // 1920x1080 @ 100% DPI (40px taskbar): window fits and centers cleanly.
        let work_100 = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(center_window_in_work_area(work_100, 656, 759), (632, 140));

        // 1920x1080 @ 150% DPI (48px taskbar): outer height exceeds work height,
        // so top must clamp to work.top rather than clipping the title bar above the screen.
        let work_150 = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        assert_eq!(center_window_in_work_area(work_150, 984, 1128), (468, 0));

        // Offset secondary monitor smaller than outer bounds clamps both x and y to work origin.
        let work_offset = RECT {
            left: 1920,
            top: 100,
            right: 2720,
            bottom: 700,
        };
        assert_eq!(
            center_window_in_work_area(work_offset, 984, 1128),
            (1920, 100)
        );
    }

    #[test]
    fn card_sections_define_four_non_overlapping_sections_within_640x720() {
        assert_eq!(SETTINGS_CLIENT_WIDTH, 640);
        assert_eq!(SETTINGS_CLIENT_HEIGHT, 720);
        assert_eq!(CARD_SECTIONS.len(), 4);

        let expected = [
            ("Hand", 2usize),
            ("Tap Effect", 1),
            ("Sound", 2),
            ("Global Hotkeys", HOTKEYS_REGISTRY.len()),
        ];
        for (section, (title, rows)) in CARD_SECTIONS.iter().zip(expected) {
            assert_eq!(section.title, title);
            assert_eq!(section.row_count, rows);
            assert!(
                (40..=44).contains(&section.row_height),
                "row height {} should be in ~40-44px range",
                section.row_height
            );
            assert!(section.header_y + section.header_height <= section.card_y);
            assert!(section.card_x > 0);
            assert!(section.card_x + section.card_width < SETTINGS_CLIENT_WIDTH);
            assert!(section.card_bottom() < SETTINGS_CLIENT_HEIGHT);

            let dividers: Vec<i32> = section.divider_ys().collect();
            assert_eq!(dividers.len(), rows - 1);
            for (idx, &div_y) in dividers.iter().enumerate() {
                assert_eq!(div_y, section.row_top(idx + 1));
                assert!(div_y > section.card_y && div_y < section.card_bottom());
            }
        }

        for pair in CARD_SECTIONS.windows(2) {
            assert!(
                pair[0].card_bottom() < pair[1].header_y,
                "section '{}' overlaps '{}'",
                pair[0].title,
                pair[1].title
            );
        }

        for dpi in [1.0f32, 1.5, 2.0] {
            let scaled_w = (SETTINGS_CLIENT_WIDTH as f32 * dpi) as i32;
            let scaled_h = (SETTINGS_CLIENT_HEIGHT as f32 * dpi) as i32;
            let mut prev_bottom = 0;
            for section in &CARD_SECTIONS {
                let rect = section.scaled_card_rect(dpi);
                assert!(rect.left >= 0 && rect.right <= scaled_w);
                assert!(rect.top >= prev_bottom && rect.bottom <= scaled_h);
                prev_bottom = rect.bottom;
            }
        }
    }

    #[test]
    fn dialog_layout_places_all_controls_without_overlap_or_groupboxes_across_dpis() {
        let specs = settings_control_specs();

        // No BS_GROUPBOX controls remain.
        assert!(specs
            .iter()
            .all(|spec| !(spec.kind == ControlKind::Button
                && (spec.style & 0xF) == BS_GROUPBOX as u32)));

        // Title and four plain Static section headers carry the right font roles.
        let title = specs
            .iter()
            .find(|spec| spec.kind == ControlKind::Static && spec.text == "Settings")
            .expect("Settings title control");
        assert_eq!(title.font_role, FontRole::Title);

        let section_headers: Vec<&str> = specs
            .iter()
            .filter(|spec| spec.kind == ControlKind::Static && spec.font_role == FontRole::Section)
            .map(|spec| spec.text.as_str())
            .collect();
        assert_eq!(
            section_headers,
            vec!["Hand", "Tap Effect", "Sound", "Global Hotkeys"]
        );

        // User-visible copy follows GLOSSARY.md (never says "shortcut").
        for required in [
            "Hand Style",
            "Hand Size",
            "Tap Effect",
            "Click Sound",
            "Volume",
        ] {
            assert!(
                specs.iter().any(|spec| spec.text == required),
                "missing expected label '{required}'"
            );
        }
        assert!(
            specs
                .iter()
                .all(|spec| spec.text != "Click a Global Hotkey to change it."),
            "Global Hotkey instructions belong in the hover tooltip, not a static label"
        );
        assert!(
            specs
                .iter()
                .all(|spec| !spec.text.to_ascii_lowercase().contains("shortcut")),
            "GLOSSARY.md avoids 'shortcut' for Global Hotkeys"
        );

        // Footer has Restore defaults on the left and Close on the right.
        let restore = specs
            .iter()
            .find(|spec| spec.id == ID_RESTORE_DEFAULTS)
            .unwrap();
        let close = specs.iter().find(|spec| spec.id == ID_CLOSE).unwrap();
        assert_eq!(restore.y, close.y);
        assert!(restore.x + restore.width < close.x);

        // Every control fits inside the scaled 640x720 client area with zero overlap.
        for dpi in [1.0f32, 1.5, 2.0] {
            let scaled_w = (SETTINGS_CLIENT_WIDTH as f32 * dpi) as i32;
            let scaled_h = (SETTINGS_CLIENT_HEIGHT as f32 * dpi) as i32;
            let rects: Vec<RECT> = specs
                .iter()
                .map(|s| scaled_rect(s.x, s.y, s.width, s.height, dpi))
                .collect();

            for (spec, rect) in specs.iter().zip(&rects) {
                assert!(
                    rect.right > rect.left && rect.bottom > rect.top,
                    "empty rect for {:?} at dpi {dpi}",
                    spec.text
                );
                assert!(
                    rect.left >= 0
                        && rect.top >= 0
                        && rect.right <= scaled_w
                        && rect.bottom <= scaled_h,
                    "control '{}' ({rect:?}) exceeds {scaled_w}x{scaled_h} at dpi {dpi}",
                    spec.text
                );
            }

            for i in 0..rects.len() {
                for j in (i + 1)..rects.len() {
                    let a = rects[i];
                    let b = rects[j];
                    let overlaps = a.left < b.right
                        && b.left < a.right
                        && a.top < b.bottom
                        && b.top < a.bottom;
                    assert!(
                        !overlaps,
                        "controls '{}' ({a:?}) and '{}' ({b:?}) overlap at dpi {dpi}",
                        specs[i].text, specs[j].text
                    );
                }
            }
        }
    }

    #[test]
    fn dialog_layout_preserves_all_control_ids_and_fourteen_item_tab_order() {
        let specs = settings_control_specs();
        let tab_ids: Vec<usize> = specs
            .iter()
            .filter(|spec| spec.is_tab_stop())
            .map(|spec| spec.id)
            .collect();
        assert_eq!(
            tab_ids,
            vec![
                ID_STYLE_COMBO,
                ID_SIZE_SLIDER,
                ID_SIZE_LABEL,
                ID_EFFECT_COMBO,
                ID_SOUND_COMBO,
                ID_VOLUME_SLIDER,
                ID_VOLUME_LABEL,
                ID_HOTKEY_BASE,
                ID_HOTKEY_BASE + 1,
                ID_HOTKEY_BASE + 2,
                ID_HOTKEY_BASE + 3,
                ID_HOTKEY_BASE + 4,
                ID_RESTORE_DEFAULTS,
                ID_CLOSE,
            ]
        );
        assert!(specs
            .iter()
            .any(|spec| spec.id == ID_WARNING && !spec.is_tab_stop()));
    }

    #[test]
    fn draw_and_notify_messages_are_handled_synchronously_and_not_forwarded() {
        assert!(is_forwarded_dialog_message(WM_COMMAND, 0));
        assert!(!is_forwarded_dialog_message(
            WM_COMMAND,
            (CBN_DROPDOWN as usize) << 16
        ));
        assert!(is_forwarded_dialog_message(WM_HSCROLL, 0));
        assert!(is_forwarded_dialog_message(WM_CLOSE, 0));
        assert!(is_forwarded_dialog_message(WM_ACTIVATE, 0));
        assert!(!is_forwarded_dialog_message(WM_ACTIVATE, 1));
        assert!(!is_forwarded_dialog_message(WM_DRAWITEM, 0));
        assert!(!is_forwarded_dialog_message(WM_NOTIFY, 0));
        assert!(!is_forwarded_dialog_message(WM_PAINT, 0));
        assert!(!is_forwarded_dialog_message(WM_ERASEBKGND, 0));

        assert_eq!(unwrap_forwarded_message(WM_APP + WM_COMMAND), WM_COMMAND);
        assert_eq!(unwrap_forwarded_message(WM_APP + WM_HSCROLL), WM_HSCROLL);
        assert_eq!(unwrap_forwarded_message(WM_APP + WM_CLOSE), WM_CLOSE);
        assert_eq!(unwrap_forwarded_message(WM_APP + WM_ACTIVATE), WM_ACTIVATE);
        assert_eq!(unwrap_forwarded_message(WM_DRAWITEM), WM_DRAWITEM);
        assert_eq!(unwrap_forwarded_message(WM_NOTIFY), WM_NOTIFY);
        assert_eq!(
            unwrap_forwarded_message(WM_APP + WM_DRAWITEM),
            WM_APP + WM_DRAWITEM
        );
        assert_eq!(
            unwrap_forwarded_message(WM_APP + WM_NOTIFY),
            WM_APP + WM_NOTIFY
        );
    }

    #[test]
    fn control_specs_use_owner_drawn_buttons_tickless_trackbars_and_borderless_edits() {
        let specs = settings_control_specs();

        for spec in specs.iter().filter(|s| s.kind == ControlKind::Button) {
            assert_eq!(
                spec.style & 0xF,
                BS_OWNERDRAW as u32,
                "button '{}' (id {}) must be pure BS_OWNERDRAW without BS_DEFPUSHBUTTON bits",
                spec.text,
                spec.id
            );
        }
        let close = specs.iter().find(|s| s.id == ID_CLOSE).unwrap();
        assert_eq!(close.font_role, FontRole::ButtonPrimary);

        for spec in specs.iter().filter(|s| s.kind == ControlKind::Trackbar) {
            assert_ne!(
                spec.style & TBS_NOTICKS,
                0,
                "trackbar id {} must use TBS_NOTICKS",
                spec.id
            );
            assert_eq!(
                spec.style & windows::Win32::UI::Controls::TBS_AUTOTICKS,
                0,
                "trackbar id {} must not use TBS_AUTOTICKS",
                spec.id
            );
        }

        for spec in specs.iter().filter(|s| s.kind == ControlKind::Edit) {
            assert_eq!(
                spec.style & WS_BORDER.0,
                0,
                "value edit id {} must be borderless",
                spec.id
            );
            assert_ne!(
                spec.style & (ES_RIGHT as u32),
                0,
                "value edit id {} must be right-aligned",
                spec.id
            );
        }

        for spec in specs.iter().filter(|s| s.kind == ControlKind::ComboBox) {
            assert_ne!(
                spec.style & (CBS_OWNERDRAWFIXED as u32),
                0,
                "combo id {} must use CBS_OWNERDRAWFIXED",
                spec.id
            );
            assert_ne!(
                spec.style & (CBS_HASSTRINGS as u32),
                0,
                "combo id {} must use CBS_HASSTRINGS",
                spec.id
            );
        }

        for spec in specs.iter().filter(|s| s.kind == ControlKind::Static) {
            assert_eq!(
                spec.style & 0x1F,
                SS_OWNERDRAW,
                "static '{}' must be owner-drawn so text alpha renders cleanly over Mica",
                spec.text
            );
        }
    }

    fn test_system_colors() -> crate::theme::SystemColors {
        crate::theme::SystemColors {
            window: (0, 0, 0),
            window_text: (255, 255, 0),
            btn_face: (16, 16, 16),
            btn_text: (0, 255, 255),
            highlight: (26, 235, 255),
            highlight_text: (0, 0, 0),
            gray_text: (63, 242, 63),
        }
    }

    #[test]
    fn static_text_color_maps_warning_and_standard_labels() {
        let light =
            crate::theme::palette_for_mode(ThemeMode::Light, test_system_colors(), (0, 103, 192));
        assert_eq!(static_text_color(ID_WARNING, light), light.warning_fg);
        assert_eq!(static_text_color(0, light), light.text_fg);
    }

    #[test]
    fn edit_text_color_is_muted_in_standard_themes_and_full_text_in_high_contrast() {
        let sys = test_system_colors();
        let light = crate::theme::palette_for_mode(ThemeMode::Light, sys, (0, 103, 192));
        let dark = crate::theme::palette_for_mode(ThemeMode::Dark, sys, (96, 205, 255));
        let hc = crate::theme::palette_for_mode(ThemeMode::HighContrast, sys, (0, 0, 0));

        assert_eq!(edit_text_color(ThemeMode::Light, light), light.muted_fg);
        assert_eq!(edit_text_color(ThemeMode::Dark, dark), dark.muted_fg);
        assert_eq!(edit_text_color(ThemeMode::HighContrast, hc), hc.text_fg);
    }

    fn pixmap_rgba(pixmap: &tiny_skia::Pixmap, x: u32, y: u32) -> (u8, u8, u8, u8) {
        let idx = ((y * pixmap.width() + x) * 4) as usize;
        let d = pixmap.data();
        (d[idx], d[idx + 1], d[idx + 2], d[idx + 3])
    }

    #[test]
    fn cards_pixmap_is_transparent_in_mica_margins_and_opaque_inside_cards() {
        let light =
            crate::theme::palette_for_mode(ThemeMode::Light, test_system_colors(), (0, 103, 192));
        let theme = RenderTheme {
            dpi: 1.0,
            mode: ThemeMode::Light,
            palette: &light,
            mica_active: true,
        };
        let pixmap = render_cards_pixmap(
            SETTINGS_CLIENT_WIDTH as u32,
            SETTINGS_CLIENT_HEIGHT as u32,
            theme,
        )
        .expect("card pixmap");

        // Margin outside every card must be pure transparent (alpha == 0) for Mica.
        assert_eq!(pixmap_rgba(&pixmap, 4, 4), (0, 0, 0, 0));
        assert_eq!(pixmap_rgba(&pixmap, 10, 100), (0, 0, 0, 0));
        // Rounded card corner exterior pixel (top-left of Card 0 at (24, 84)) stays transparent.
        assert_eq!(pixmap_rgba(&pixmap, 24, 84), (0, 0, 0, 0));

        // Every card interior is opaque card_bg, top border uses card_border, and dividers use row_border.
        for section in &CARD_SECTIONS {
            let cx = (section.card_x + section.card_width / 2) as u32;
            let cy = (section.card_y + 16) as u32;
            assert_eq!(
                pixmap_rgba(&pixmap, cx, cy),
                (light.card_bg.0, light.card_bg.1, light.card_bg.2, 255),
                "interior of '{}' card must be opaque card_bg",
                section.title
            );
            assert_eq!(
                pixmap_rgba(&pixmap, cx, section.card_y as u32),
                (
                    light.card_border.0,
                    light.card_border.1,
                    light.card_border.2,
                    255
                ),
                "top border of '{}' card must use card_border",
                section.title
            );
            for div_y in section.divider_ys() {
                assert_eq!(
                    pixmap_rgba(&pixmap, cx, div_y as u32),
                    (
                        light.row_border.0,
                        light.row_border.1,
                        light.row_border.2,
                        255
                    ),
                    "row divider in '{}' card at y={div_y} must use row_border",
                    section.title
                );
            }
        }
    }

    #[test]
    fn cards_pixmap_fills_solid_window_bg_when_mica_is_inactive_and_respects_high_contrast() {
        let sys = test_system_colors();
        let hc = crate::theme::palette_for_mode(ThemeMode::HighContrast, sys, (255, 0, 255));
        let theme = RenderTheme {
            dpi: 1.0,
            mode: ThemeMode::HighContrast,
            palette: &hc,
            mica_active: false,
        };
        let pixmap = render_cards_pixmap(
            SETTINGS_CLIENT_WIDTH as u32,
            SETTINGS_CLIENT_HEIGHT as u32,
            theme,
        )
        .expect("HC card pixmap");

        // Margins are opaque window_bg when Mica is inactive.
        assert_eq!(
            pixmap_rgba(&pixmap, 4, 4),
            (hc.window_bg.0, hc.window_bg.1, hc.window_bg.2, 255)
        );
        // Card border and row divider use High Contrast system colors (sys.window_text).
        let hand = CARD_SECTIONS[0];
        let cx = (hand.card_x + hand.card_width / 2) as u32;
        assert_eq!(
            pixmap_rgba(&pixmap, cx, hand.card_y as u32),
            (sys.window_text.0, sys.window_text.1, sys.window_text.2, 255)
        );
        let div_y = hand.divider_ys().next().unwrap() as u32;
        assert_eq!(
            pixmap_rgba(&pixmap, cx, div_y),
            (sys.window_text.0, sys.window_text.1, sys.window_text.2, 255)
        );
    }

    #[test]
    fn keycap_tokens_split_modifiers_while_preserving_plus_and_special_keys() {
        assert_eq!(
            split_keycap_tokens("Ctrl+Shift+P"),
            vec!["Ctrl", "Shift", "P"]
        );
        assert_eq!(
            split_keycap_tokens("Ctrl+Shift++"),
            vec!["Ctrl", "Shift", "+"]
        );
        assert_eq!(
            split_keycap_tokens("Ctrl+Shift+-"),
            vec!["Ctrl", "Shift", "-"]
        );
        assert_eq!(split_keycap_tokens("Ctrl+Num +"), vec!["Ctrl", "Num +"]);
        assert_eq!(split_keycap_tokens("Alt+Win+F4"), vec!["Alt", "Win", "F4"]);
        assert_eq!(split_keycap_tokens("+"), vec!["+"]);
        assert_eq!(split_keycap_tokens("F12"), vec!["F12"]);
        assert_eq!(split_keycap_tokens("Press a key…"), vec!["Press a key…"]);
        assert!(split_keycap_tokens("").is_empty());
    }

    #[test]
    fn button_style_selects_colors_across_roles_states_and_themes() {
        let sys = test_system_colors();
        let light = crate::theme::palette_for_mode(ThemeMode::Light, sys, (0, 103, 192));
        let dark = crate::theme::palette_for_mode(ThemeMode::Dark, sys, (96, 205, 255));
        let hc = crate::theme::palette_for_mode(ThemeMode::HighContrast, sys, (0, 0, 0));

        let normal = ButtonVisualState::default();
        let hovered = ButtonVisualState {
            hovered: true,
            ..Default::default()
        };
        let pressed = ButtonVisualState {
            pressed: true,
            ..Default::default()
        };
        let capturing = ButtonVisualState {
            capturing: true,
            ..Default::default()
        };
        let focused = ButtonVisualState {
            focused: true,
            show_focus_rect: true,
            ..Default::default()
        };
        let focused_hidden = ButtonVisualState {
            focused: true,
            show_focus_rect: false,
            ..Default::default()
        };

        // Primary Close button follows accent / hover / pressed and accent_text.
        let p_norm = button_style(ButtonRole::Primary, normal, ThemeMode::Light, light);
        let p_hov = button_style(ButtonRole::Primary, hovered, ThemeMode::Light, light);
        let p_prs = button_style(ButtonRole::Primary, pressed, ThemeMode::Light, light);
        assert_eq!(p_norm.fill, Some(light.accent));
        assert_eq!(p_norm.text, light.accent_text);
        assert_eq!(p_hov.fill, Some(light.accent_hover));
        assert_eq!(p_prs.fill, Some(light.accent_pressed));

        // Secondary Restore defaults is transparent at rest in Light/Dark, pill on hover, bordered in HC.
        let s_norm = button_style(ButtonRole::Secondary, normal, ThemeMode::Dark, dark);
        let s_hov = button_style(ButtonRole::Secondary, hovered, ThemeMode::Dark, dark);
        assert_eq!(s_norm.fill, None);
        assert_eq!(s_norm.text, dark.text_fg);
        assert_eq!(s_hov.fill, Some(dark.control_hover));
        let s_hc = button_style(ButtonRole::Secondary, normal, ThemeMode::HighContrast, hc);
        assert_eq!(s_hc.fill, Some(hc.control_bg));
        assert_eq!(s_hc.border, Some(hc.control_border));
        let s_hc_hov = button_style(ButtonRole::Secondary, hovered, ThemeMode::HighContrast, hc);
        assert_eq!(s_hc_hov.fill, Some(hc.accent));
        assert_eq!(s_hc_hov.text, hc.accent_text);

        // Keycap uses keycap_bg/keycap_border normally and accent border while capturing.
        let k_norm = button_style(ButtonRole::Keycap, normal, ThemeMode::Light, light);
        let k_cap = button_style(ButtonRole::Keycap, capturing, ThemeMode::Light, light);
        assert_eq!(k_norm.fill, Some(light.keycap_bg));
        assert_eq!(k_norm.border, Some(light.keycap_border));
        assert_eq!(k_norm.separator, light.muted_fg);
        assert_eq!(k_cap.border, Some(light.accent));
        let k_hc_cap = button_style(ButtonRole::Keycap, capturing, ThemeMode::HighContrast, hc);
        assert_eq!(k_hc_cap.fill, Some(hc.accent));
        assert_eq!(k_hc_cap.text, hc.accent_text);

        // Focus ring appears only when focused AND focus rects are not suppressed.
        assert!(
            button_style(ButtonRole::Keycap, focused, ThemeMode::Dark, dark)
                .focus_ring
                .is_some()
        );
        assert!(
            button_style(ButtonRole::Keycap, focused_hidden, ThemeMode::Dark, dark)
                .focus_ring
                .is_none()
        );
    }

    #[test]
    fn button_pixmap_preserves_alpha_over_mica_and_opaque_surfaces() {
        let light =
            crate::theme::palette_for_mode(ThemeMode::Light, test_system_colors(), (0, 103, 192));
        let theme = RenderTheme {
            dpi: 1.0,
            mode: ThemeMode::Light,
            palette: &light,
            mica_active: true,
        };

        // Secondary button at rest over Mica has fully transparent background.
        let sec_rest = render_button_pixmap(
            136,
            32,
            ButtonRole::Secondary,
            ButtonVisualState::default(),
            theme,
        )
        .unwrap();
        assert_eq!(pixmap_rgba(&sec_rest, 68, 16), (0, 0, 0, 0));

        // Secondary button hovered over Mica has opaque hover pill inside and transparent corners.
        let sec_hov = render_button_pixmap(
            136,
            32,
            ButtonRole::Secondary,
            ButtonVisualState {
                hovered: true,
                ..Default::default()
            },
            theme,
        )
        .unwrap();
        assert_eq!(
            pixmap_rgba(&sec_hov, 68, 16),
            (
                light.control_hover.0,
                light.control_hover.1,
                light.control_hover.2,
                255
            )
        );
        assert_eq!(pixmap_rgba(&sec_hov, 0, 0), (0, 0, 0, 0));

        // Primary Close button over Mica has opaque accent interior and transparent outer corner.
        let primary = render_button_pixmap(
            96,
            32,
            ButtonRole::Primary,
            ButtonVisualState::default(),
            theme,
        )
        .unwrap();
        assert_eq!(
            pixmap_rgba(&primary, 48, 16),
            (light.accent.0, light.accent.1, light.accent.2, 255)
        );
        assert_eq!(pixmap_rgba(&primary, 0, 0), (0, 0, 0, 0));

        // Keycap sits on an opaque card, so even its outer corner pixel is opaque card_bg.
        let keycap = render_button_pixmap(
            180,
            30,
            ButtonRole::Keycap,
            ButtonVisualState::default(),
            theme,
        )
        .unwrap();
        assert_eq!(
            pixmap_rgba(&keycap, 90, 15),
            (light.keycap_bg.0, light.keycap_bg.1, light.keycap_bg.2, 255)
        );
        assert_eq!(pixmap_rgba(&keycap, 0, 0).3, 255);
    }

    #[test]
    fn trackbar_fill_ratio_clamps_endpoints_and_degenerate_ranges() {
        assert_eq!(trackbar_fill_ratio(50, 50, 200), 0.0);
        assert_eq!(trackbar_fill_ratio(125, 50, 200), 0.5);
        assert_eq!(trackbar_fill_ratio(200, 50, 200), 1.0);
        assert_eq!(trackbar_fill_ratio(10, 50, 200), 0.0);
        assert_eq!(trackbar_fill_ratio(300, 50, 200), 1.0);
        assert_eq!(trackbar_fill_ratio(100, 100, 100), 0.0);
        assert_eq!(trackbar_fill_ratio(50, 200, 50), 0.0);
    }

    #[test]
    fn single_pass_trackbar_pixmap_draws_channel_accent_thumb_and_optional_focus_ring_opaquely() {
        let sys = test_system_colors();
        let dark = crate::theme::palette_for_mode(ThemeMode::Dark, sys, (96, 205, 255));
        let light = crate::theme::palette_for_mode(ThemeMode::Light, sys, (0, 103, 192));
        let hc = crate::theme::palette_for_mode(ThemeMode::HighContrast, sys, (0, 0, 0));

        let dark_theme = RenderTheme {
            dpi: 1.0,
            mode: ThemeMode::Dark,
            palette: &dark,
            mica_active: true,
        };
        let unfocused = render_trackbar_pixmap(
            188,
            24,
            0.5,
            None,
            TrackbarThumbState::default(),
            dark_theme,
        )
        .unwrap();

        // Every pixel must have opaque alpha == 255.
        assert!(unfocused
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255));
        // Top margin is opaque card_bg (no focus ring when unfocused).
        assert_eq!(
            pixmap_rgba(&unfocused, 94, 0),
            (dark.card_bg.0, dark.card_bg.1, dark.card_bg.2, 255)
        );
        // Channel left of thumb is accent; right of thumb is track_bg; thumb center is accent.
        assert_eq!(
            pixmap_rgba(&unfocused, 40, 12),
            (dark.accent.0, dark.accent.1, dark.accent.2, 255)
        );
        assert_eq!(
            pixmap_rgba(&unfocused, 148, 12),
            (dark.track_bg.0, dark.track_bg.1, dark.track_bg.2, 255)
        );
        assert_eq!(
            pixmap_rgba(&unfocused, 94, 12),
            (dark.accent.0, dark.accent.1, dark.accent.2, 255)
        );

        // When native TBM_GETTHUMBRECT is provided, thumb and accent fill align with its center.
        let thumb_rc = RECT {
            left: 115,
            top: 2,
            right: 125,
            bottom: 22,
        };
        let aligned = render_trackbar_pixmap(
            188,
            24,
            0.5,
            Some(thumb_rc),
            TrackbarThumbState::default(),
            dark_theme,
        )
        .unwrap();
        assert!(aligned
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255));
        assert_eq!(
            pixmap_rgba(&aligned, 120, 12),
            (dark.accent.0, dark.accent.1, dark.accent.2, 255)
        );
        // Pixel at x=104 (between old midpoint 94 and thumb left edge ~111.5) is now accent fill.
        assert_eq!(
            pixmap_rgba(&aligned, 104, 12),
            (dark.accent.0, dark.accent.1, dark.accent.2, 255)
        );

        // Focused with show_focus_rect draws crisp opaque focus indicator without zeroing alpha.
        let light_theme = RenderTheme {
            dpi: 1.0,
            mode: ThemeMode::Light,
            palette: &light,
            mica_active: true,
        };
        let focused = render_trackbar_pixmap(
            188,
            24,
            0.5,
            None,
            TrackbarThumbState {
                focused: true,
                show_focus_rect: true,
                ..Default::default()
            },
            light_theme,
        )
        .unwrap();
        assert!(focused
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255));
        assert_eq!(
            pixmap_rgba(&focused, 94, 0),
            (light.text_fg.0, light.text_fg.1, light.text_fg.2, 255)
        );
        assert_eq!(
            pixmap_rgba(&focused, 0, 0),
            (light.card_bg.0, light.card_bg.1, light.card_bg.2, 255)
        );

        // Focused with UISF_HIDEFOCUS suppressed does not draw the outer focus rectangle.
        let focused_hidden = render_trackbar_pixmap(
            188,
            24,
            0.5,
            None,
            TrackbarThumbState {
                focused: true,
                show_focus_rect: false,
                ..Default::default()
            },
            light_theme,
        )
        .unwrap();
        assert_eq!(
            pixmap_rgba(&focused_hidden, 94, 0),
            (light.card_bg.0, light.card_bg.1, light.card_bg.2, 255)
        );

        // High Contrast keeps opaque pixels and maps thumb/focus to system colors.
        let hc_theme = RenderTheme {
            dpi: 1.0,
            mode: ThemeMode::HighContrast,
            palette: &hc,
            mica_active: false,
        };
        let hc_thumb = render_trackbar_pixmap(
            188,
            24,
            0.5,
            None,
            TrackbarThumbState {
                focused: true,
                show_focus_rect: true,
                ..Default::default()
            },
            hc_theme,
        )
        .unwrap();
        assert!(hc_thumb
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255));
        assert_eq!(
            pixmap_rgba(&hc_thumb, 94, 12),
            (sys.highlight.0, sys.highlight.1, sys.highlight.2, 255)
        );
        assert_eq!(
            pixmap_rgba(&hc_thumb, 94, 0),
            (sys.window_text.0, sys.window_text.1, sys.window_text.2, 255)
        );
    }

    #[test]
    fn owner_drawn_combos_use_contrasting_selection_and_opaque_rounded_faces() {
        let sys = test_system_colors();
        let light = crate::theme::palette_for_mode(ThemeMode::Light, sys, (0, 103, 192));
        let dark = crate::theme::palette_for_mode(ThemeMode::Dark, sys, (96, 205, 255));
        let hc = crate::theme::palette_for_mode(ThemeMode::HighContrast, sys, (0, 0, 0));

        assert_eq!(
            combo_item_colors(true, light),
            (light.accent, light.accent_text)
        );
        assert_eq!(
            combo_item_colors(false, light),
            (light.control_bg, light.text_fg)
        );
        assert_eq!(
            combo_item_colors(true, dark),
            (dark.accent, dark.accent_text)
        );
        assert_eq!(
            combo_item_colors(false, dark),
            (dark.control_bg, dark.text_fg)
        );
        assert_eq!(
            combo_item_colors(true, hc),
            (sys.highlight, sys.highlight_text)
        );

        let dark_hover = combo_face_style(true, false, ThemeMode::Dark, dark);
        assert_eq!(dark_hover.fill, dark.control_hover);
        let dark_focused = combo_face_style(false, true, ThemeMode::Dark, dark);
        assert_eq!(dark_focused.border, dark.accent);

        let theme = RenderTheme {
            dpi: 1.0,
            mode: ThemeMode::Dark,
            palette: &dark,
            mica_active: true,
        };
        let face = render_combo_pixmap(250, 28, false, false, theme).unwrap();
        assert!(face.data().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert_eq!(
            pixmap_rgba(&face, 125, 14),
            (dark.control_bg.0, dark.control_bg.1, dark.control_bg.2, 255)
        );
    }

    #[test]
    fn every_tab_stop_control_has_a_glossary_compliant_tooltip() {
        for spec in settings_control_specs()
            .into_iter()
            .filter(ControlSpec::is_tab_stop)
        {
            let tip = control_tooltip_text(spec.id)
                .unwrap_or_else(|| panic!("missing tooltip for control id {}", spec.id));
            assert!(!tip.is_empty());
            assert!(
                !tip.to_ascii_lowercase().contains("shortcut"),
                "tooltip '{tip}' must follow GLOSSARY.md"
            );
        }
        assert_eq!(control_tooltip_text(0), None);
        assert_eq!(control_tooltip_text(ID_WARNING), None);
    }

    #[test]
    fn wm_hotkey_during_capture_finishes_instead_of_getting_stuck() {
        let mut dialog = SettingsDialog {
            hwnd: HWND::default(),
            draft: Settings::default(),
            style_combo: HWND::default(),
            sound_combo: HWND::default(),
            effect_combo: HWND::default(),
            hotkey_items: Vec::new(),
            tooltip: HWND::default(),
            controls: Vec::new(),
            child_hwnds: Vec::new(),
            tab_order: Vec::new(),
            size_slider: HWND::default(),
            volume_slider: HWND::default(),
            size_label: HWND::default(),
            volume_label: HWND::default(),
            warning: HWND::default(),
            fonts: SettingsFonts::default(),
            capturing: None,
            capture_mods: Modifiers::default(),
        };

        // Outside capture, WM_HOTKEY is ignored by the dialog.
        let toggle_id = HOTKEYS_REGISTRY[0].id as usize;
        let hotkey_msg = MSG {
            message: WM_HOTKEY,
            wParam: WPARAM(toggle_id),
            ..Default::default()
        };
        assert!(matches!(
            dialog.handle_message(hotkey_msg),
            SettingsMessage::Ignored
        ));

        // Re-capturing the same hotkey via WM_HOTKEY commits and clears capture.
        dialog.capturing = Some(Hotkey::ToggleActive);
        HOTKEY_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);
        assert!(matches!(
            dialog.handle_message(hotkey_msg),
            SettingsMessage::Event(Event::SettingsChanged(_))
        ));
        assert_eq!(dialog.capturing, None);
        assert!(!HOTKEY_CAPTURE_ACTIVE.load(Ordering::SeqCst));

        // Pressing a different registered hotkey via WM_HOTKEY exits capture with Handled (conflict).
        let pres_id = HOTKEYS_REGISTRY[1].id as usize;
        let conflict_msg = MSG {
            message: WM_HOTKEY,
            wParam: WPARAM(pres_id),
            ..Default::default()
        };
        dialog.capturing = Some(Hotkey::ToggleActive);
        HOTKEY_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);
        assert!(matches!(
            dialog.handle_message(conflict_msg),
            SettingsMessage::Handled
        ));
        assert_eq!(dialog.capturing, None);
        assert!(!HOTKEY_CAPTURE_ACTIVE.load(Ordering::SeqCst));
    }
}
