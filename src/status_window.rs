//! The Presentation Mode status pill: a layered, click-through window that
//! draws the current Presentation Mode line, placed on the pointer's monitor.

use crate::platform::Hotkey;
use crate::settings::{format_hotkey_spec, HotkeyMap};
use crate::theme::{active_palette, allow_dark_mode, resolve_theme_mode, ThemeMode};
use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HINSTANCE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GetDC,
    GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD, HBITMAP, HDC, HFONT, HGDIOBJ,
    HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

fn status_text(hotkeys: HotkeyMap) -> String {
    format!(
        "Presentation Mode — clicks suppressed · {} to exit",
        format_hotkey_spec(hotkeys.spec(Hotkey::TogglePresentation))
    )
}

pub(crate) fn query_monitor_dpi_scale(x: i32, y: i32) -> f32 {
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    monitor_dpi_scale(monitor)
}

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

pub(crate) struct RenderResources {
    pub(crate) screen_dc: HDC,
    pub(crate) mem_dc: HDC,
    pub(crate) hbitmap: HBITMAP,
    pub(crate) old_obj: HGDIOBJ,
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

    pub(crate) fn set_hotkeys(&mut self, hotkeys: HotkeyMap) {
        self.hotkeys = hotkeys;
    }

    pub(crate) fn set_theme(&mut self, theme: ThemeMode) {
        self.theme = theme;
        allow_dark_mode(self.hwnd, theme == ThemeMode::Dark);
        self.render();
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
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

    pub(crate) fn render(&mut self) {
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

    pub(crate) fn show(&mut self) {
        self.place_on_pointer_monitor();
        self.render();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub(crate) fn hide(&mut self) {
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

    #[test]
    fn status_text_names_the_state_and_exit_hotkey() {
        let map = HotkeyMap::default();
        let text = status_text(map);
        assert!(text.contains("Presentation Mode"));
        assert!(!text.contains("Presentation Mode On"));
        assert!(text.contains("clicks suppressed"));
        assert!(text.contains(&format_hotkey_spec(map.spec(Hotkey::TogglePresentation))));
        // The exact user-visible line: an em dash and a middle dot, not
        // mojibake from a mis-decoded source file.
        assert!(
            text.starts_with("Presentation Mode — clicks suppressed · "),
            "{text}"
        );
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
}
