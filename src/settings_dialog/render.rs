//! `tiny-skia`, GDI, UxTheme, and DIB rendering for Settings cards, owner-drawn
//! controls, custom-drawn trackbars, and Mica-aware subclasses.

use super::layout::*;
use super::SettingsDialog;
use crate::status_window::create_top_down_dib;
use crate::theme::{rgb_to_colorref, ThemeMode, ThemePalette};
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW,
    EndPaint, FillRect, GetStockObject, InvalidateRect, ScreenToClient, SelectObject, SetBkMode,
    SetTextColor, BLACK_BRUSH, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBITMAP, HBRUSH, HDC, HFONT, PAINTSTRUCT,
    SRCCOPY, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    BeginBufferedPaint, BufferedPaintClear, BufferedPaintSetAlpha, CloseThemeData, DrawThemeTextEx,
    EndBufferedPaint, OpenThemeData, BPBF_TOPDOWNDIB, CDDS_PREPAINT, CDIS_FOCUS, CDIS_HOT,
    CDIS_SELECTED, CDRF_SKIPDEFAULT, DRAWITEMSTRUCT, DTTOPTS, DTT_COMPOSITED, DTT_TEXTCOLOR,
    EM_SETSEL, NMCUSTOMDRAW, ODS_COMBOBOXEDIT, ODS_FOCUS, ODS_HOTLIGHT, ODS_NOFOCUSRECT,
    ODS_SELECTED, TBM_GETRANGEMAX, TBM_GETRANGEMIN, TBM_GETTHUMBRECT, WM_MOUSELEAVE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Foreground color for Settings `Static` labels (`ID_WARNING`,
/// `ID_INTENSITY_LABEL`, and standard labels), shared by owner-draw and
/// `WM_CTLCOLORSTATIC`.
pub(crate) fn static_text_color(
    ctrl_id: usize,
    mode: ThemeMode,
    palette: ThemePalette,
) -> (u8, u8, u8) {
    match ctrl_id {
        ID_WARNING => palette.warning_fg,
        ID_INTENSITY_LABEL => edit_text_color(mode, palette),
        _ => palette.text_fg,
    }
}

/// Horizontal text alignment for Settings `Static` labels.
pub(crate) fn static_text_align(ctrl_id: usize) -> DRAW_TEXT_FORMAT {
    match ctrl_id {
        ID_INTENSITY_LABEL => DT_RIGHT,
        _ => DT_LEFT,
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

fn render_toggle_pixmap(
    width: u32,
    height: u32,
    checked: bool,
    visual: ButtonVisualState,
    theme: RenderTheme<'_>,
) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width, height)?;
    let (bg_r, bg_g, bg_b) = theme.palette.card_bg;
    pixmap.fill(tiny_skia::Color::from_rgba8(bg_r, bg_g, bg_b, 255));

    let dpi = theme.dpi;
    let w = width as f32;
    let h = height as f32;
    let pad = (2.0 * dpi).max(1.0);
    let track_h = (h - pad * 2.0).max(8.0);
    let track_w = (w - pad * 2.0).max(track_h + 4.0);
    let track_x = (w - track_w) * 0.5;
    let track_y = (h - track_h) * 0.5;
    let radius = track_h * 0.5;

    let track_path = rounded_rect_path_at(track_x, track_y, track_w, track_h, radius)?;
    if checked {
        let fill = if visual.pressed {
            theme.palette.accent_pressed
        } else if visual.hovered {
            theme.palette.accent_hover
        } else {
            theme.palette.accent
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(fill.0, fill.1, fill.2, 255);
        paint.anti_alias = true;
        pixmap.fill_path(
            &track_path,
            &paint,
            FillRule::Winding,
            Transform::default(),
            None,
        );
    } else {
        let fill = if visual.hovered || visual.pressed {
            theme.palette.control_hover
        } else {
            theme.palette.control_bg
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(fill.0, fill.1, fill.2, 255);
        paint.anti_alias = true;
        pixmap.fill_path(
            &track_path,
            &paint,
            FillRule::Winding,
            Transform::default(),
            None,
        );

        let border = if theme.mode == ThemeMode::HighContrast {
            theme.palette.text_fg
        } else {
            theme.palette.control_border
        };
        let bw = (1.0 * dpi).max(1.0);
        let inset = bw * 0.5;
        if let Some(border_path) = rounded_rect_path_at(
            track_x + inset,
            track_y + inset,
            (track_w - bw).max(0.0),
            (track_h - bw).max(0.0),
            (radius - inset).max(0.0),
        ) {
            let mut stroke_paint = Paint::default();
            stroke_paint.set_color_rgba8(border.0, border.1, border.2, 255);
            stroke_paint.anti_alias = true;
            let stroke = Stroke {
                width: bw,
                ..Default::default()
            };
            pixmap.stroke_path(
                &border_path,
                &stroke_paint,
                &stroke,
                Transform::default(),
                None,
            );
        }
    }

    let thumb_inset = (3.0 * dpi).max(2.0);
    let thumb_d = (track_h - thumb_inset * 2.0).max(4.0);
    let thumb_r = thumb_d * 0.5;
    let thumb_x = if checked {
        track_x + track_w - thumb_inset - thumb_d
    } else {
        track_x + thumb_inset
    };
    let thumb_y = track_y + (track_h - thumb_d) * 0.5;
    if let Some(thumb_path) = rounded_rect_path_at(thumb_x, thumb_y, thumb_d, thumb_d, thumb_r) {
        let thumb_color = if checked {
            theme.palette.accent_text
        } else {
            theme.palette.text_fg
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(thumb_color.0, thumb_color.1, thumb_color.2, 255);
        paint.anti_alias = true;
        pixmap.fill_path(
            &thumb_path,
            &paint,
            FillRule::Winding,
            Transform::default(),
            None,
        );
    }

    if visual.focused && visual.show_focus_rect {
        let inset = 0.5;
        if let Some(focus_path) = rounded_rect_path_at(
            inset,
            inset,
            (w - 1.0).max(0.0),
            (h - 1.0).max(0.0),
            h * 0.5,
        ) {
            let fg = theme.palette.text_fg;
            let mut paint = Paint::default();
            paint.set_color_rgba8(fg.0, fg.1, fg.2, 255);
            paint.anti_alias = true;
            let stroke = Stroke {
                width: (1.0 * dpi).max(1.0),
                ..Default::default()
            };
            pixmap.stroke_path(&focus_path, &paint, &stroke, Transform::default(), None);
        }
    }

    Some(pixmap)
}

unsafe fn draw_toggle_button(dis: &DRAWITEMSTRUCT, state: &SettingsThemeState) {
    let rc = dis.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let item_state = dis.itemState.0;
    let visual = ButtonVisualState {
        hovered: state.interaction.hovered_button == Some(dis.hwndItem)
            || (item_state & ODS_HOTLIGHT.0) != 0,
        pressed: (item_state & ODS_SELECTED.0) != 0,
        focused: (item_state & ODS_FOCUS.0) != 0,
        show_focus_rect: (item_state & ODS_NOFOCUSRECT.0) == 0,
        capturing: false,
    };
    let Some(pixmap) = render_toggle_pixmap(
        w as u32,
        h as u32,
        state.show_hand,
        visual,
        state.render_theme(),
    ) else {
        return;
    };
    let mut buf_dc = HDC::default();
    let hbp = BeginBufferedPaint(dis.hDC, &rc, BPBF_TOPDOWNDIB, None, &mut buf_dc);
    if hbp != 0 {
        draw_pixmap_to_hdc(buf_dc, rc.left, rc.top, &pixmap);
        let _ = BufferedPaintSetAlpha(hbp, None, 255);
        let _ = EndBufferedPaint(hbp, true);
    } else {
        draw_pixmap_to_hdc(dis.hDC, rc.left, rc.top, &pixmap);
    }
}

pub(super) unsafe fn draw_owner_button(dis: &DRAWITEMSTRUCT, state: &SettingsThemeState) {
    let rc = dis.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let id = dis.CtlID as usize;
    if id == ID_SHOW_HAND_TOGGLE {
        draw_toggle_button(dis, state);
        return;
    }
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

pub(super) unsafe fn draw_owner_combo(dis: &DRAWITEMSTRUCT, state: &SettingsThemeState) {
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

pub(super) unsafe fn draw_owner_static(dis: &DRAWITEMSTRUCT, state: &SettingsThemeState) {
    let rc = dis.rcItem;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        return;
    }

    let fg = static_text_color(dis.CtlID as usize, state.mode, state.palette);
    let outside_card = state.outside_card_statics.contains(&dis.hwndItem);
    let font = HFONT(SendMessageW(dis.hwndItem, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut _);
    let text = SettingsDialog::get_text(dis.hwndItem);
    let flags = static_text_align(dis.CtlID as usize)
        | DT_VCENTER
        | DT_SINGLELINE
        | DT_NOPREFIX
        | DT_END_ELLIPSIS;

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

pub(super) unsafe fn install_userdata_subclass(hwnd: HWND, proc: RawWndProc) {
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

pub(super) unsafe extern "system" fn button_hover_wnd_proc(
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

pub(super) unsafe extern "system" fn combo_hover_wnd_proc(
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

pub(crate) fn trackbar_outer_radius(height: u32, dpi: f32) -> f32 {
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
    tick_stops: Option<usize>,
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

    if let Some(stops) = tick_stops.filter(|&stops| stops >= 2) {
        let tick_w = (1.0 * dpi).max(1.0);
        let tick_h = (4.0 * dpi).round().max(2.0);
        let tick_y = (track_y + track_h + 2.0 * dpi).min(h - tick_h);
        let tick_color = if theme.mode == ThemeMode::HighContrast {
            palette.text_fg
        } else {
            palette.muted_fg
        };
        let mut tick_paint = Paint::default();
        tick_paint.set_color_rgba8(tick_color.0, tick_color.1, tick_color.2, 255);
        tick_paint.anti_alias = false;
        let last = (stops - 1) as f32;
        for index in 0..stops {
            let t = index as f32 / last;
            let tx = (track_left + track_w * t - tick_w * 0.5).clamp(0.0, w - tick_w);
            let mut pb = PathBuilder::new();
            pb.move_to(tx, tick_y);
            pb.line_to(tx + tick_w, tick_y);
            pb.line_to(tx + tick_w, tick_y + tick_h);
            pb.line_to(tx, tick_y + tick_h);
            pb.close();
            if let Some(tick_path) = pb.finish() {
                pixmap.fill_path(
                    &tick_path,
                    &tick_paint,
                    FillRule::Winding,
                    Transform::default(),
                    None,
                );
            }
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

pub(super) unsafe fn handle_trackbar_custom_draw(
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
    let tick_stops = (nmcd.hdr.idFrom == ID_INTENSITY_SLIDER)
        .then_some(crate::tap_effect::IMPACT_INTENSITIES.len());
    if let Some(pixmap) = render_trackbar_pixmap(
        w as u32,
        h as u32,
        ratio,
        thumb_rect,
        tick_stops,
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

pub(super) unsafe extern "system" fn edit_mica_wnd_proc(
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

pub(super) struct CachedCardSurface {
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
pub(super) struct ButtonInteractionState {
    pub(super) hovered_button: Option<HWND>,
    pub(super) capturing_hotkey: Option<HWND>,
}

impl ButtonInteractionState {
    pub(super) fn clear_hover(&mut self) -> Option<HWND> {
        self.hovered_button.take()
    }

    pub(super) fn clear_all(&mut self) -> (Option<HWND>, Option<HWND>) {
        (self.hovered_button.take(), self.capturing_hotkey.take())
    }
}

pub(super) struct SettingsThemeState {
    pub(super) mode: ThemeMode,
    pub(super) palette: ThemePalette,
    pub(super) bg_brush: HBRUSH,
    pub(super) card_brush: HBRUSH,
    pub(super) control_brush: HBRUSH,
    pub(super) mica_active: bool,
    pub(super) dpi: f32,
    pub(super) show_hand: bool,
    pub(super) interaction: ButtonInteractionState,
    pub(super) outside_card_statics: Vec<HWND>,
    pub(super) card_surface: Option<CachedCardSurface>,
    pub(super) pending_dpi: Option<(f32, RECT)>,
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

    pub(super) unsafe fn background_brush(&self) -> HBRUSH {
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

    pub(super) unsafe fn paint_cards(&mut self, hdc: HDC, client: RECT, dirty: RECT) {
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
