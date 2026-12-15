//! The Presentation Mode status pill: a layered, click-through window that
//! draws the current Presentation Mode line, placed on the pointer's monitor.

use crate::platform::Hotkey;
use crate::settings::{format_hotkey_spec, HotkeyMap};
use crate::theme::{
    active_palette, allow_dark_mode, resolve_theme_mode, ui_text_font_face, wide_text, ThemeMode,
};
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HINSTANCE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GetDC,
    GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS,
    DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_SEMIBOLD,
    HBITMAP, HDC, HFONT, HGDIOBJ, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

const LEAD_TEXT: &str = "Presentation Mode";
const MID_TEXT: &str = " · ";
const TRAIL_TEXT: &str = " to exit";

pub(crate) fn monitor_dpi_scale(monitor: HMONITOR) -> f32 {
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

/// Design height and screen-edge margin of the Presentation Mode status pill,
/// in 96-DPI units. Width is sized dynamically to fit the text and hotkey.
const STATUS_PILL_HEIGHT: f32 = 42.0;
const STATUS_PILL_MARGIN: f32 = 18.0;
const STATUS_PILL_PAD_X: f32 = 14.0;
const STATUS_DOT_DIAMETER: f32 = 8.0;
const STATUS_DOT_GAP: f32 = 8.0;
const STATUS_KEYCAP_PAD_X: f32 = 8.0;
const STATUS_KEYCAP_HEIGHT: f32 = 26.0;
const STATUS_KEYCAP_RADIUS: f32 = 5.0;
/// Overall capsule opacity (0-255) in Light/Dark modes (~40%) so it stays unobtrusive.
const STATUS_PILL_OPACITY: u8 = 102;

struct PillLayout {
    width: i32,
    dot_d: f32,
    dot_cx: f32,
    dot_cy: f32,
    lead_x: f32,
    lead_w: f32,
    mid_x: f32,
    mid_w: f32,
    keycap_x: f32,
    keycap_y: f32,
    keycap_w: f32,
    keycap_h: f32,
    keycap_radius: f32,
    key_text_x: f32,
    key_text_w: f32,
    trail_x: f32,
    trail_w: f32,
}

unsafe fn measure_text_width(hdc: HDC, text: &str) -> f32 {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rc = RECT::default();
    DrawTextW(
        hdc,
        &mut wide,
        &mut rc,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    (rc.right - rc.left) as f32
}

unsafe fn measure_pill_layout(hdc: HDC, dpi: f32, height: usize, hotkey_label: &str) -> PillLayout {
    let lead_w = measure_text_width(hdc, LEAD_TEXT);
    let mid_w = measure_text_width(hdc, MID_TEXT);
    let key_text_w = measure_text_width(hdc, hotkey_label);
    let trail_w = measure_text_width(hdc, TRAIL_TEXT);

    let pad_x = STATUS_PILL_PAD_X * dpi;
    let dot_d = STATUS_DOT_DIAMETER * dpi;
    let dot_gap = STATUS_DOT_GAP * dpi;
    let keycap_pad_x = STATUS_KEYCAP_PAD_X * dpi;
    let keycap_w = key_text_w + keycap_pad_x * 2.0;
    let keycap_h = STATUS_KEYCAP_HEIGHT * dpi;
    let keycap_radius = STATUS_KEYCAP_RADIUS * dpi;

    let content_w = dot_d + dot_gap + lead_w + mid_w + keycap_w + trail_w;
    let width = (content_w + pad_x * 2.0).ceil() as i32;
    let start_x = ((width as f32 - content_w) * 0.5).max(pad_x);
    let dot_cx = start_x + dot_d * 0.5;
    let dot_cy = (height as f32) * 0.5;
    let lead_x = start_x + dot_d + dot_gap;
    let mid_x = lead_x + lead_w;
    let keycap_x = mid_x + mid_w;
    let keycap_y = ((height as f32) - keycap_h) * 0.5;
    let key_text_x = keycap_x + keycap_pad_x;
    let trail_x = keycap_x + keycap_w;

    PillLayout {
        width,
        dot_d,
        dot_cx,
        dot_cy,
        lead_x,
        lead_w,
        mid_x,
        mid_w,
        keycap_x,
        keycap_y,
        keycap_w,
        keycap_h,
        keycap_radius,
        key_text_x,
        key_text_w,
        trail_x,
        trail_w,
    }
}

/// The pill rectangle (top-left position and far edges) for a monitor's work
/// area at a DPI scale: bottom-right corner, scaled and clear of the taskbar.
fn status_pill_rect(work: RECT, width: i32, dpi: f32) -> RECT {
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

/// The work area of the display containing `pointer`, nearest one if it is
/// outside every display, with that display's DPI scale.
pub(crate) fn pointer_monitor_placement(pointer: POINT) -> Option<(RECT, f32)> {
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

/// Creates a 32-bit top-down DIB section and returns it with its pixel pointer.
pub(crate) fn create_top_down_dib(
    mem_dc: HDC,
    width: i32,
    height: i32,
) -> Result<(HBITMAP, *mut u8), windows::core::Error> {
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
}

/// Creates the 32-bit DIB section for the status pill and returns it with its
/// pixel pointer.
fn create_status_dib(mem_dc: HDC, width: i32, height: i32) -> Result<(HBITMAP, *mut u8), String> {
    create_top_down_dib(mem_dc, width, height)
        .map_err(|error| format!("Could not allocate the status surface: {error:?}"))
}

fn create_status_font(dpi: f32) -> HFONT {
    let face = wide_text(ui_text_font_face());
    unsafe {
        CreateFontW(
            -(14.0 * dpi).round() as i32,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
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

fn rounded_rect_path_at(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    radius: f32,
    inset: f32,
) -> Option<Path> {
    let l = left + inset;
    let t = top + inset;
    let r = (left + width - inset).max(l);
    let b = (top + height - inset).max(t);
    let rad = (radius - inset).max(0.0);
    let mut builder = PathBuilder::new();
    builder.move_to(l + rad, t);
    builder.line_to(r - rad, t);
    builder.quad_to(r, t, r, t + rad);
    builder.line_to(r, b - rad);
    builder.quad_to(r, b, r - rad, b);
    builder.line_to(l + rad, b);
    builder.quad_to(l, b, l, b - rad);
    builder.line_to(l, t + rad);
    builder.quad_to(l, t, l + rad, t);
    builder.close();
    builder.finish()
}

fn rounded_rect_path(width: f32, height: f32, radius: f32) -> Option<Path> {
    rounded_rect_path_at(0.0, 0.0, width, height, radius, 0.0)
}

fn rounded_rect_path_inset(width: f32, height: f32, radius: f32, inset: f32) -> Option<Path> {
    rounded_rect_path_at(0.0, 0.0, width, height, radius, inset)
}

pub(crate) struct StatusWindow {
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
    visible: bool,
}

impl StatusWindow {
    pub(crate) fn new(
        class_name: PCWSTR,
        instance: HINSTANCE,
        hotkeys: HotkeyMap,
    ) -> Result<Self, String> {
        unsafe {
            let mut pointer = POINT::default();
            let _ = GetCursorPos(&mut pointer);
            let (work, dpi) = pointer_monitor_placement(pointer)
                .ok_or_else(|| "Could not locate the pointer's display.".to_string())?;
            let height = (STATUS_PILL_HEIGHT * dpi) as i32;

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                class_name,
                w!("TapTapStatus"),
                WS_POPUP,
                work.right,
                work.bottom,
                1,
                height,
                None,
                None,
                instance,
                None,
            )
            .map_err(|error| format!("Could not create the status window: {error:?}"))?;

            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let font = create_status_font(dpi);
            if font.0.is_null() {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                let _ = DestroyWindow(hwnd);
                return Err("Could not create the status font.".to_string());
            }
            let old_font = SelectObject(mem_dc, font);

            let hotkey_label = format_hotkey_spec(hotkeys.spec(Hotkey::TogglePresentation));
            let layout = measure_pill_layout(mem_dc, dpi, height as usize, &hotkey_label);
            let width = layout.width;
            let pill = status_pill_rect(work, width, dpi);
            let dst_pt = POINT {
                x: pill.left,
                y: pill.top,
            };
            let size = SIZE {
                cx: width,
                cy: height,
            };

            let (hbitmap, bits_ptr) = match create_status_dib(mem_dc, width, height) {
                Ok(surface) => surface,
                Err(error) => {
                    let _ = SelectObject(mem_dc, old_font);
                    let _ = DeleteObject(font);
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    let _ = DestroyWindow(hwnd);
                    return Err(error);
                }
            };
            let old_bitmap = SelectObject(mem_dc, hbitmap);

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
                visible: false,
            })
        }
    }

    pub(crate) fn set_hotkeys(&mut self, hotkeys: HotkeyMap) {
        self.hotkeys = hotkeys;
        if self.visible {
            self.place_on_pointer_monitor();
            self.render();
        }
    }

    pub(crate) fn set_theme(&mut self, theme: ThemeMode) {
        self.theme = theme;
        allow_dark_mode(self.hwnd, theme == ThemeMode::Dark);
        self.render();
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visible
    }

    /// A monitor DPI change: the pill re-places and re-scales on the pointer's
    /// new monitor, then redraws. Only the genuine OS message reaches this
    /// (the suggested rectangle is never read here).
    pub(crate) fn dpi_changed(&mut self) {
        self.place_on_pointer_monitor();
        self.render();
    }

    /// Follows the pointer to its display: repositions the pill and, when that
    /// display's DPI differs from the current one, recreates the font and the
    /// drawing surface at the new scale.
    pub(crate) fn place_on_pointer_monitor(&mut self) {
        let mut pointer = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pointer);
        }
        let Some((work, dpi)) = pointer_monitor_placement(pointer) else {
            return;
        };
        let height = (STATUS_PILL_HEIGHT * dpi) as i32;
        let hotkey_label = format_hotkey_spec(self.hotkeys.spec(Hotkey::TogglePresentation));

        unsafe {
            if dpi != self.dpi {
                let font = create_status_font(dpi);
                if !font.0.is_null() {
                    let _ = SelectObject(self.mem_dc, font);
                    let _ = DeleteObject(self.font);
                    self.font = font;
                }
            }
            let layout = measure_pill_layout(self.mem_dc, dpi, height as usize, &hotkey_label);
            let width = layout.width;
            if dpi != self.dpi || width != self.width as i32 {
                if let Ok((hbitmap, bits_ptr)) = create_status_dib(self.mem_dc, width, height) {
                    let _ = SelectObject(self.mem_dc, self.old_bitmap);
                    let _ = DeleteObject(self.hbitmap);
                    self.hbitmap = hbitmap;
                    self.bits_ptr = bits_ptr;
                    let _ = SelectObject(self.mem_dc, hbitmap);
                    self.width = width as usize;
                    self.height = height as usize;
                    self.dpi = dpi;
                }
            }
        }

        let pill = status_pill_rect(work, self.width as i32, dpi);
        self.dst_pt = POINT {
            x: pill.left,
            y: pill.top,
        };
        // Keep `self.size` aligned with the allocated DIB dimensions even if
        // recreating the surface for a new DPI failed above.
        self.size = SIZE {
            cx: self.width as i32,
            cy: self.height as i32,
        };
    }

    pub(crate) fn render(&mut self) {
        let palette = active_palette(self.theme);
        let pixel_count = self.width * self.height;
        let byte_count = pixel_count * 4;
        let hotkey_label = format_hotkey_spec(self.hotkeys.spec(Hotkey::TogglePresentation));

        unsafe {
            let layout = measure_pill_layout(self.mem_dc, self.dpi, self.height, &hotkey_label);
            let dot_d = layout.dot_d;
            let dot_cx = layout.dot_cx;
            let dot_cy = layout.dot_cy;
            let lead_x = layout.lead_x;
            let lead_w = layout.lead_w;
            let mid_x = layout.mid_x;
            let mid_w = layout.mid_w;
            let keycap_x = layout.keycap_x;
            let keycap_y = layout.keycap_y;
            let keycap_w = layout.keycap_w;
            let keycap_h = layout.keycap_h;
            let keycap_radius = layout.keycap_radius;
            let key_text_x = layout.key_text_x;
            let key_text_w = layout.key_text_w;
            let trail_x = layout.trail_x;
            let trail_w = layout.trail_w;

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

            if let Some(dot_path) = PathBuilder::from_circle(dot_cx, dot_cy, dot_d * 0.5) {
                let mut paint = Paint::default();
                let (r, g, b) = palette.accent;
                paint.set_color_rgba8(r, g, b, 255);
                paint.anti_alias = true;
                pixmap.fill_path(
                    &dot_path,
                    &paint,
                    FillRule::Winding,
                    Transform::default(),
                    None,
                );
            }

            if let Some(keycap_path) =
                rounded_rect_path_at(keycap_x, keycap_y, keycap_w, keycap_h, keycap_radius, 0.0)
            {
                let mut paint = Paint::default();
                let (r, g, b) = palette.keycap_bg;
                paint.set_color_rgba8(r, g, b, 255);
                paint.anti_alias = true;
                pixmap.fill_path(
                    &keycap_path,
                    &paint,
                    FillRule::Winding,
                    Transform::default(),
                    None,
                );
            }
            if let Some(keycap_border) =
                rounded_rect_path_at(keycap_x, keycap_y, keycap_w, keycap_h, keycap_radius, 0.5)
            {
                let mut paint = Paint::default();
                let (r, g, b) = palette.keycap_border;
                paint.set_color_rgba8(r, g, b, 255);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: 1.0,
                    ..Default::default()
                };
                pixmap.stroke_path(&keycap_border, &paint, &stroke, Transform::default(), None);
            }

            SetTextColor(self.mem_dc, COLORREF(0x00FF_FFFF));
            SetBkMode(self.mem_dc, TRANSPARENT);
            let h = self.height as i32;
            let draw_segment = |text: &str, left: f32, w: f32| {
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                let mut rc = RECT {
                    left: left.round() as i32,
                    top: 0,
                    right: (left + w).ceil() as i32 + 2,
                    bottom: h,
                };
                DrawTextW(
                    self.mem_dc,
                    &mut wide,
                    &mut rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            };
            let flush_mask = |pixmap: &mut Pixmap, color: (u8, u8, u8)| {
                let mask = std::slice::from_raw_parts(self.bits_ptr, byte_count);
                let coverage: Vec<u8> = mask
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| pixel[2])
                    .collect();
                composite_status_text(pixmap.data_mut(), &coverage, color);
            };

            std::ptr::write_bytes(self.bits_ptr, 0, byte_count);
            draw_segment(LEAD_TEXT, lead_x, lead_w);
            draw_segment(&hotkey_label, key_text_x, key_text_w);
            flush_mask(&mut pixmap, palette.pill_text);

            let secondary_fg = if self.theme == ThemeMode::HighContrast {
                palette.pill_text
            } else {
                palette.muted_fg
            };
            std::ptr::write_bytes(self.bits_ptr, 0, byte_count);
            draw_segment(MID_TEXT, mid_x, mid_w);
            draw_segment(TRAIL_TEXT, trail_x, trail_w);
            flush_mask(&mut pixmap, secondary_fg);

            std::ptr::copy_nonoverlapping(pixmap.data().as_ptr(), self.bits_ptr, byte_count);
            for pixel in std::slice::from_raw_parts_mut(self.bits_ptr, byte_count)
                .as_chunks_mut::<4>()
                .0
            {
                pixel.swap(0, 2);
            }

            self.blend.SourceConstantAlpha = if self.theme == ThemeMode::HighContrast {
                255
            } else {
                STATUS_PILL_OPACITY
            };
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

    pub(crate) fn show(&mut self) {
        self.visible = true;
        self.place_on_pointer_monitor();
        self.render();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub(crate) fn hide(&mut self) {
        self.visible = false;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn status_text(hotkeys: HotkeyMap) -> String {
        format!(
            "{LEAD_TEXT}{MID_TEXT}{}{TRAIL_TEXT}",
            format_hotkey_spec(hotkeys.spec(Hotkey::TogglePresentation))
        )
    }

    #[test]
    fn status_text_names_the_state_and_exit_hotkey() {
        let map = HotkeyMap::default();
        let text = status_text(map);
        assert!(text.contains("Presentation Mode"));
        assert!(!text.contains("Presentation Mode On"));
        assert!(text.contains(&format_hotkey_spec(map.spec(Hotkey::TogglePresentation))));
        // The exact user-visible line: a middle dot, not mojibake from a
        // mis-decoded source file.
        assert!(text.starts_with("Presentation Mode · "), "{text}");
        assert!(text.ends_with(" to exit"), "{text}");
        assert!(!text.contains('\u{FFFD}'), "{text}");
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
            status_pill_rect(primary, 300, 1.0),
            RECT {
                left: 1602,
                top: 1020,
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
            status_pill_rect(second, 450, 1.5),
            RECT {
                left: 3363,
                top: 1150,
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
}
