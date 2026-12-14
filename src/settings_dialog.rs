//! The Settings dialog: window, native child controls, hotkey capture and the
//! message routing that turns them into `Event`s.

use crate::hand_art::{HandStyle, HAND_STYLES};
use crate::platform::{hotkey_binding, Event, Hotkey, HOTKEYS_REGISTRY};
use crate::settings::{
    format_hotkey_spec, format_modifiers, modifier_flag_for_key, HotkeyMap, HotkeySpec, Modifiers,
    Settings, SoundPreset, CLICK_SOUNDS, MODIFIER_KEYS,
};
use crate::status_window::pointer_monitor_placement;
use crate::tap_effect::{TapEffect, TAP_EFFECTS};
use crate::theme::{
    active_palette, allow_dark_mode, apply_window_chrome, resolve_theme_mode, rgb_to_colorref,
    set_title_bar_theme, set_window_theme, wide_text, ThemeMode, ThemePalette,
};
use crate::{COMMON_CONTROLS, HOTKEY_CAPTURE_ACTIVE};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, EnumFontFamiliesExW,
    FillRect, GetDC, GetStockObject, GetTextMetricsW, InvalidateRect, RedrawWindow, ReleaseDC,
    SelectObject, SetBkColor, SetBkMode, SetTextColor, BLACK_BRUSH, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, FF_DONTCARE, FW_REGULAR, FW_SEMIBOLD, HBRUSH,
    HDC, HFONT, LOGFONTW, OUT_DEFAULT_PRECIS, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE,
    RDW_INVALIDATE, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    GetComboBoxInfo, InitCommonControlsEx, COMBOBOXINFO, EM_SETRECT, ICC_BAR_CLASSES,
    INITCOMMONCONTROLSEX, TBM_SETPOS, TBM_SETRANGE, TBM_SETTICFREQ, TBS_AUTOTICKS, TB_THUMBTRACK,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, SetFocus, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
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
        FontRole::Section | FontRole::Body if has_variable_text => "Segoe UI Variable Text",
        _ => "Segoe UI",
    }
}

/// Returns `(height, weight)` for `CreateFontW` using negative character em
/// heights scaled by `dpi`.
pub(crate) fn font_spec(role: FontRole, dpi: f32) -> (i32, i32) {
    let (px, weight) = match role {
        FontRole::Title => (24.0, FW_SEMIBOLD.0 as i32),
        FontRole::Section => (13.0, FW_SEMIBOLD.0 as i32),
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
    pub(crate) body: HFONT,
}

impl SettingsFonts {
    fn new(dpi: f32) -> Self {
        Self {
            title: create_font_for_role(FontRole::Title, dpi),
            section: create_font_for_role(FontRole::Section, dpi),
            body: create_font_for_role(FontRole::Body, dpi),
        }
    }

    fn for_role(&self, role: FontRole) -> HFONT {
        match role {
            FontRole::Title => self.title,
            FontRole::Section => self.section,
            FontRole::Body => self.body,
        }
    }

    fn is_valid(&self) -> bool {
        !self.title.0.is_null() && !self.section.0.is_null() && !self.body.0.is_null()
    }

    fn delete(&mut self) {
        unsafe {
            for font in [&mut self.title, &mut self.section, &mut self.body] {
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

pub(crate) unsafe extern "system" fn settings_wnd_proc(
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
            let _ = FillRect(HDC(wparam.0 as *mut _), &rect, (*ptr).background_brush());
            return LRESULT(1);
        }
    }
    if msg == WM_PAINT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SettingsThemeState;
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if !ptr.is_null() {
            let _ = FillRect(hdc, &ps.rcPaint, (*ptr).background_brush());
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
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
        if let (false, Some(suggested)) = (ptr.is_null(), dpi_suggested_rect(lparam)) {
            (*ptr).pending_dpi = Some((dpi_from_wparam(wparam), suggested));
            let _ = PostMessageW(hwnd, WM_APP + WM_DPICHANGED, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
    }
    if matches!(msg, WM_COMMAND | WM_HSCROLL | WM_CLOSE)
        || (msg == WM_ACTIVATE && (wparam.0 & 0xFFFF) == 0)
    {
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

struct SettingsThemeState {
    palette: ThemePalette,
    bg_brush: HBRUSH,
    mica_active: bool,
    pending_dpi: Option<(f32, RECT)>,
}

impl SettingsThemeState {
    unsafe fn background_brush(&self) -> HBRUSH {
        if self.mica_active {
            HBRUSH(GetStockObject(BLACK_BRUSH).0)
        } else {
            self.bg_brush
        }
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
    controls: Vec<SettingsControl>,
    child_hwnds: Vec<HWND>,
    groupbox_hwnds: Vec<HWND>,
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
                dwICC: ICC_BAR_CLASSES,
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

            let mut fonts = SettingsFonts::new(dpi);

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
                let is_groupbox =
                    class.as_wide() == w!("Button").as_wide() && style.0 == BS_GROUPBOX as u32;
                let font_role = if is_groupbox {
                    FontRole::Section
                } else {
                    FontRole::Body
                };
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
                        let font = fonts.for_role(font_role);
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
                    font_role,
                });
                child_hwnds.push(control);
                if is_groupbox {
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
                fonts.delete();
                let _ = DestroyWindow(hwnd);
                return Err(error);
            }

            let initial_mode = resolve_theme_mode();
            let initial_palette = active_palette(initial_mode);
            let initial_brush = CreateSolidBrush(rgb_to_colorref(initial_palette.window_bg));
            let theme_state = Box::into_raw(Box::new(SettingsThemeState {
                palette: initial_palette,
                bg_brush: initial_brush,
                mica_active: false,
                pending_dpi: None,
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
                fonts,
                capturing: None,
                capture_mods: Modifiers::default(),
            };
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
        Self::set_text(hwnd, "Press a key…");
    }

    pub(crate) fn cancel_capture(&mut self) {
        self.capturing = None;
        self.capture_mods = Modifiers::default();
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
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

    pub(crate) fn restore_defaults(&mut self) -> Event {
        self.draft = Settings::default();
        Self::set_text(self.warning, "");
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
            let top_pad = edit_vertical_padding(client_height, tm.tmAscent, tm.tmInternalLeading);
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

    pub(crate) fn set_text(hwnd: HWND, text: &str) {
        let label = wide_text(text);
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(label.as_ptr()));
        }
    }

    pub(crate) fn get_text(hwnd: HWND) -> String {
        let mut buf = [0u16; 64];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
        String::from_utf16_lossy(&buf[..len])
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
            let slider = SendMessageW(self.size_slider, 1024u32, WPARAM(0), LPARAM(0));
            self.draft.scale_pct = (slider.0 as u32).clamp(50, 200);
            let slider = SendMessageW(self.volume_slider, 1024u32, WPARAM(0), LPARAM(0));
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
                state.palette = palette;
                state.bg_brush = new_brush;
                state.mica_active = mica_active;
            }
        }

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
        Self::set_text(self.warning, "");
        self.sync_controls();
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Routes a UI-loop window message belonging to the Settings dialog,
    /// returning an `Event` when user interaction changes state.
    pub(crate) fn handle_message(&mut self, raw: MSG) -> SettingsMessage {
        let msg = if raw.message > WM_APP && raw.message < WM_APP + 0x1000 {
            MSG {
                message: raw.message - WM_APP,
                ..raw
            }
        } else {
            raw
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
        self.center_edit_vertically(self.size_label);
        self.center_edit_vertically(self.volume_label);
        self.sync_controls();
    }

    pub(crate) fn show(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.style_combo);
        }
    }

    pub(crate) fn close(&self) {
        HOTKEY_CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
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
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if !ptr.is_null() {
                let state = Box::from_raw(ptr);
                if !state.bg_brush.0.is_null() {
                    let _ = DeleteObject(state.bg_brush);
                }
            }
            self.fonts.delete();
            let _ = DestroyWindow(self.hwnd);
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
            controls: Vec::new(),
            child_hwnds: Vec::new(),
            groupbox_hwnds: Vec::new(),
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
            resolve_font_face(FontRole::Body, true, true),
            "Segoe UI Variable Text"
        );

        assert_eq!(resolve_font_face(FontRole::Title, false, false), "Segoe UI");
        assert_eq!(
            resolve_font_face(FontRole::Section, false, false),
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
        assert_eq!(font_spec(FontRole::Body, 1.0), (-14, 400));

        assert_eq!(font_spec(FontRole::Title, 1.5), (-36, 600));
        assert_eq!(font_spec(FontRole::Section, 1.5), (-20, 600));
        assert_eq!(font_spec(FontRole::Body, 1.5), (-21, 400));
    }

    #[test]
    fn edit_vertical_padding_centers_cap_height_inside_client_rect() {
        assert_eq!(edit_vertical_padding(22, 15, 5), 1);
        assert_eq!(edit_vertical_padding(24, 15, 5), 2);
        assert_eq!(edit_vertical_padding(18, 15, 5), 0);
    }
}
