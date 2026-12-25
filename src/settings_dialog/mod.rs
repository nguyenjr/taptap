//! The Settings dialog: window lifecycle, native child controls, Global Hotkey
//! capture, and message routing that turns interactions into `Event`s.

mod layout;
mod render;

pub(crate) use layout::*;
pub(crate) use render::*;

use crate::hand_art::{HandStyle, HAND_STYLES};
use crate::platform::{hotkey_binding, hotkey_from_id, Event, Hotkey, HOTKEYS_REGISTRY};
use crate::settings::{
    format_hotkey_spec, format_modifiers, modifier_flag_for_key, HotkeyMap, HotkeySpec, Modifiers,
    Settings, SoundPreset, CLICK_SOUNDS, MODIFIER_KEYS,
};
use crate::status_window::pointer_monitor_placement;
use crate::tap_effect::{ImpactIntensity, TapEffect, IMPACT_INTENSITIES, TAP_EFFECTS};
use crate::theme::{
    active_palette, allow_dark_mode, apply_window_chrome, resolve_theme_mode, rgb_to_colorref,
    set_title_bar_theme, set_window_theme, wide_text, ThemeMode,
};
use crate::{COMMON_CONTROLS, HOTKEY_CAPTURE_ACTIVE};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, GetDC, GetTextMetricsW, InvalidateRect,
    MapWindowPoints, RedrawWindow, ReleaseDC, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    HDC, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    BufferedPaintInit, BufferedPaintUnInit, GetComboBoxInfo, InitCommonControlsEx, COMBOBOXINFO,
    DRAWITEMSTRUCT, EM_SETRECT, ICC_BAR_CLASSES, ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX,
    NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW, ODT_BUTTON, ODT_COMBOBOX, ODT_STATIC, TBM_SETPOS,
    TBM_SETRANGE, TB_THUMBTRACK, TOOLTIPS_CLASSW, TTF_IDISHWND, TTF_SUBCLASS, TTM_ADDTOOLW,
    TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW,
};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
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

fn conflict_warning_text(map: HotkeyMap, other: Hotkey) -> String {
    let label = hotkey_binding(other).display_label(map);
    format!("Already assigned to {label}. Choose another combination.")
}

fn parse_percentage(text: &str, min: i32, max: i32) -> Option<i32> {
    let trimmed = text.trim().trim_end_matches('%').trim();
    let value = trimmed.parse::<i32>().ok()?;
    Some(value.clamp(min, max))
}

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
                let fg = static_text_color(ctrl_id as usize, state.mode, state.palette);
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
                && (nmhdr.idFrom == ID_SIZE_SLIDER
                    || nmhdr.idFrom == ID_VOLUME_SLIDER
                    || nmhdr.idFrom == ID_INTENSITY_SLIDER)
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
        "Press a key\u{2026}".to_string()
    } else {
        format!("{prefix}\u{2026}")
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsIntent {
    Close,
    RestoreDefaults,
    ToggleHand,
    ResizeDropdown(usize),
    ReadControls,
    CommitEdit(usize),
    StartCapture(usize),
    CancelCapture,
    Ignore,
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
        ID_SHOW_HAND_TOGGLE if notification == BN_CLICKED as usize => SettingsIntent::ToggleHand,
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
    show_hand_toggle: HWND,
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
    intensity_slider: HWND,
    size_label: HWND,
    volume_label: HWND,
    intensity_label: HWND,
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
            let mut show_hand_toggle = HWND::default();
            let mut style_combo = HWND::default();
            let mut sound_combo = HWND::default();
            let mut effect_combo = HWND::default();
            let mut size_slider = HWND::default();
            let mut volume_slider = HWND::default();
            let mut intensity_slider = HWND::default();
            let mut size_label = HWND::default();
            let mut volume_label = HWND::default();
            let mut intensity_label = HWND::default();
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
                        } else if spec.kind == ControlKind::Static
                            && !is_inside_any_card(spec.x, spec.y)
                        {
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
                    ID_SHOW_HAND_TOGGLE => show_hand_toggle = control,
                    ID_STYLE_COMBO => style_combo = control,
                    ID_SOUND_COMBO => sound_combo = control,
                    ID_EFFECT_COMBO => effect_combo = control,
                    ID_SIZE_SLIDER => size_slider = control,
                    ID_VOLUME_SLIDER => volume_slider = control,
                    ID_INTENSITY_SLIDER => intensity_slider = control,
                    ID_SIZE_LABEL => size_label = control,
                    ID_VOLUME_LABEL => volume_label = control,
                    ID_INTENSITY_LABEL => intensity_label = control,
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
                show_hand: original.show_hand,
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
                show_hand_toggle,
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
                intensity_slider,
                size_label,
                volume_label,
                intensity_label,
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
        Self::set_text(hwnd, "Press a key\u{2026}");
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

    fn sync_show_hand_toggle(&self) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsThemeState;
            if !ptr.is_null() {
                (*ptr).show_hand = self.draft.show_hand;
            }
            let _ = InvalidateRect(self.show_hand_toggle, None, false);
        }
    }

    pub(crate) fn sync_controls(&mut self) {
        self.sync_show_hand_toggle();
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
                self.intensity_slider,
                TBM_SETRANGE,
                WPARAM(1),
                LPARAM((((IMPACT_INTENSITIES.len() - 1) as u32) << 16) as isize),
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
            SendMessageW(
                self.intensity_slider,
                TBM_SETPOS,
                WPARAM(1),
                LPARAM(self.draft.impact_intensity.as_index() as isize),
            );
            let _ = InvalidateRect(self.size_slider, None, false);
            let _ = InvalidateRect(self.volume_slider, None, false);
            let _ = InvalidateRect(self.intensity_slider, None, false);
        }
        Self::set_text(self.size_label, &format!("{}%", self.draft.scale_pct));
        Self::set_text(self.volume_label, &format!("{}%", self.draft.volume));
        Self::set_text(
            self.intensity_label,
            self.draft.impact_intensity.binding().label,
        );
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
            let slider = SendMessageW(self.intensity_slider, TBM_GETPOS, WPARAM(0), LPARAM(0));
            self.draft.impact_intensity = ImpactIntensity::from_index(slider.0 as u8);
        }
        Self::set_text(self.size_label, &format!("{}%", self.draft.scale_pct));
        Self::set_text(self.volume_label, &format!("{}%", self.draft.volume));
        Self::set_text(
            self.intensity_label,
            self.draft.impact_intensity.binding().label,
        );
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
                SettingsIntent::ToggleHand => {
                    self.draft.show_hand = !self.draft.show_hand;
                    self.sync_show_hand_toggle();
                    return SettingsMessage::Event(Event::SettingsChanged(self.draft));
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

        if raw.message == WM_KEYDOWN
            && (raw.hwnd == self.hwnd || self.tab_order.contains(&raw.hwnd))
        {
            let vk = raw.wParam.0 as u32;
            if vk == VK_ESCAPE.0 as u32 {
                return SettingsMessage::Event(self.commit_and_close());
            }
            if vk == VK_TAB.0 as u32 {
                let reverse = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
                self.advance_focus(reverse);
                return SettingsMessage::Handled;
            }
            if vk == VK_RETURN.0 as u32 {
                let id = unsafe { GetDlgCtrlID(raw.hwnd) } as usize;
                if id == ID_CLOSE
                    || id == ID_RESTORE_DEFAULTS
                    || id == ID_SHOW_HAND_TOGGLE
                    || self.hotkey_control(id).is_some()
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
    use windows::Win32::UI::Controls::{EM_SETSEL, TBS_NOTICKS};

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
            settings_intent(ID_SHOW_HAND_TOGGLE, BN_CLICKED as usize),
            SettingsIntent::ToggleHand
        );
        assert_eq!(
            settings_intent(ID_SHOW_HAND_TOGGLE, BN_SETFOCUS as usize),
            SettingsIntent::Ignore
        );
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
            Some("Ctrl+\u{2026}".to_string())
        );
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Down(0x10)),
            Some("Ctrl+Shift+\u{2026}".to_string())
        );
        // Auto-repeat of a held modifier changes nothing.
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Down(0x11)),
            Some("Ctrl+Shift+\u{2026}".to_string())
        );
        // Releasing a modifier drops it from the set and from the label.
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Up(0x10)),
            Some("Ctrl+\u{2026}".to_string())
        );
        assert_eq!(mods, Modifiers::from_bits(MOD_CONTROL));
        assert_eq!(
            fold_capture_modifier(&mut mods, CaptureKey::Up(0x11)),
            Some("Press a key\u{2026}".to_string())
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
            show_hand_toggle: HWND::default(),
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
            intensity_slider: HWND::default(),
            size_label: HWND::default(),
            volume_label: HWND::default(),
            intensity_label: HWND::default(),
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
    fn card_sections_define_four_non_overlapping_sections_within_920x544() {
        assert_eq!(SETTINGS_CLIENT_WIDTH, 920);
        assert_eq!(SETTINGS_CLIENT_HEIGHT, 544);
        assert_eq!(CARD_SECTIONS.len(), 4);

        let expected = [
            ("Hand", 3usize),
            ("Tap Effect", 2),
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

            // Section header sits outside all cards in 2D even when another column's card shares its y.
            assert!(
                !is_inside_any_card(section.header_x, section.header_y),
                "header '{}' must not be classified as inside a card",
                section.title
            );
            assert!(
                is_inside_any_card(section.card_x + 16, section.row_top(0) + 11),
                "row label in '{}' must be classified as inside its card",
                section.title
            );

            let dividers: Vec<i32> = section.divider_ys().collect();
            assert_eq!(dividers.len(), rows - 1);
            for (idx, &div_y) in dividers.iter().enumerate() {
                assert_eq!(div_y, section.row_top(idx + 1));
                assert!(div_y > section.card_y && div_y < section.card_bottom());
            }
        }

        // No two card sections (including their headers) overlap in 2D.
        for (i, a) in CARD_SECTIONS.iter().enumerate() {
            for b in &CARD_SECTIONS[i + 1..] {
                let overlaps = a.card_x < b.card_x + b.card_width
                    && b.card_x < a.card_x + a.card_width
                    && a.header_y < b.card_bottom()
                    && b.header_y < a.card_bottom();
                assert!(!overlaps, "section '{}' overlaps '{}'", a.title, b.title);
            }
        }

        // Fits comfortably within standard laptop work areas at 100%, 125%, and 150% DPI
        // (with ~40 logical px allowance for title bar and window frame).
        for (label, work_w, work_h) in [
            ("1366x768 @ 100%", 1366, 720),
            ("1920x1080 @ 125%", 1536, 816),
            ("1920x1080 @ 150%", 1280, 672),
        ] {
            assert!(
                SETTINGS_CLIENT_WIDTH + 16 <= work_w,
                "Settings width exceeds {label}"
            );
            assert!(
                SETTINGS_CLIENT_HEIGHT + 44 <= work_h,
                "Settings height exceeds {label}"
            );
        }

        for dpi in [1.0f32, 1.25, 1.5, 2.0] {
            let scaled_w = (SETTINGS_CLIENT_WIDTH as f32 * dpi) as i32;
            let scaled_h = (SETTINGS_CLIENT_HEIGHT as f32 * dpi) as i32;
            let rects: Vec<RECT> = CARD_SECTIONS
                .iter()
                .map(|section| section.scaled_card_rect(dpi))
                .collect();
            for rect in &rects {
                assert!(rect.left >= 0 && rect.right <= scaled_w);
                assert!(rect.top >= 0 && rect.bottom <= scaled_h);
            }
            for i in 0..rects.len() {
                for j in (i + 1)..rects.len() {
                    let a = rects[i];
                    let b = rects[j];
                    let overlaps = a.left < b.right
                        && b.left < a.right
                        && a.top < b.bottom
                        && b.top < a.bottom;
                    assert!(!overlaps, "scaled cards {i} and {j} overlap at dpi {dpi}");
                }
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
                ID_SHOW_HAND_TOGGLE,
                ID_STYLE_COMBO,
                ID_SIZE_SLIDER,
                ID_SIZE_LABEL,
                ID_EFFECT_COMBO,
                ID_INTENSITY_SLIDER,
                ID_SOUND_COMBO,
                ID_VOLUME_SLIDER,
                ID_VOLUME_LABEL,
                ID_HOTKEY_BASE,
                ID_HOTKEY_BASE + 1,
                ID_HOTKEY_BASE + 2,
                ID_HOTKEY_BASE + 3,
                ID_HOTKEY_BASE + 4,
                ID_HOTKEY_BASE + 5,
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
        let sys = test_system_colors();
        let light = crate::theme::palette_for_mode(ThemeMode::Light, sys, (0, 103, 192));
        let dark = crate::theme::palette_for_mode(ThemeMode::Dark, sys, (96, 205, 255));
        let hc = crate::theme::palette_for_mode(ThemeMode::HighContrast, sys, (0, 0, 0));
        assert_eq!(
            static_text_color(ID_WARNING, ThemeMode::Light, light),
            light.warning_fg
        );
        assert_eq!(static_text_color(0, ThemeMode::Light, light), light.text_fg);
        assert_eq!(
            static_text_color(ID_INTENSITY_LABEL, ThemeMode::Light, light),
            edit_text_color(ThemeMode::Light, light)
        );
        assert_eq!(
            static_text_color(ID_INTENSITY_LABEL, ThemeMode::Dark, dark),
            edit_text_color(ThemeMode::Dark, dark)
        );
        assert_eq!(
            static_text_color(ID_INTENSITY_LABEL, ThemeMode::HighContrast, hc),
            edit_text_color(ThemeMode::HighContrast, hc)
        );
        assert_eq!(
            static_text_align(ID_INTENSITY_LABEL),
            windows::Win32::Graphics::Gdi::DT_RIGHT
        );
        assert_eq!(static_text_align(0), windows::Win32::Graphics::Gdi::DT_LEFT);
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
        assert_eq!(
            split_keycap_tokens("Press a key\u{2026}"),
            vec!["Press a key\u{2026}"]
        );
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
            None,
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
    fn discrete_trackbar_paints_opaque_stop_ticks_below_channel() {
        let sys = test_system_colors();
        let dark = crate::theme::palette_for_mode(ThemeMode::Dark, sys, (96, 205, 255));
        let theme = RenderTheme {
            dpi: 1.0,
            mode: ThemeMode::Dark,
            palette: &dark,
            mica_active: true,
        };
        let without_ticks = render_trackbar_pixmap(
            182,
            24,
            0.0,
            None,
            None,
            TrackbarThumbState::default(),
            theme,
        )
        .unwrap();
        let with_ticks_at_start = render_trackbar_pixmap(
            182,
            24,
            0.0,
            None,
            Some(4),
            TrackbarThumbState::default(),
            theme,
        )
        .unwrap();
        let with_ticks_at_end = render_trackbar_pixmap(
            182,
            24,
            1.0,
            None,
            Some(4),
            TrackbarThumbState::default(),
            theme,
        )
        .unwrap();

        assert!(with_ticks_at_start
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255));
        assert!(with_ticks_at_end
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255));

        let outer_r = trackbar_outer_radius(24, 1.0);
        let track_left = outer_r;
        let track_right = 182.0 - outer_r;
        let tick_y = 18;
        let expected_tick = (dark.muted_fg.0, dark.muted_fg.1, dark.muted_fg.2, 255);
        let expected_bg = (dark.card_bg.0, dark.card_bg.1, dark.card_bg.2, 255);
        for index in 0..4 {
            let t = index as f32 / 3.0;
            let tx = (track_left + (track_right - track_left) * t - 0.5).clamp(0.0, 181.0) as u32;
            let with_ticks = if index == 0 {
                &with_ticks_at_end
            } else {
                &with_ticks_at_start
            };
            assert_eq!(
                pixmap_rgba(with_ticks, tx, tick_y),
                expected_tick,
                "tick {index} missing at ({tx}, {tick_y})"
            );
            if index != 0 {
                assert_eq!(
                    pixmap_rgba(&without_ticks, tx, tick_y),
                    expected_bg,
                    "continuous trackbar should not paint tick {index}"
                );
            }
        }
        let without_ticks_at_end = render_trackbar_pixmap(
            182,
            24,
            1.0,
            None,
            None,
            TrackbarThumbState::default(),
            theme,
        )
        .unwrap();
        let tx0 = (track_left - 0.5).clamp(0.0, 181.0) as u32;
        assert_eq!(pixmap_rgba(&without_ticks_at_end, tx0, tick_y), expected_bg);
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
    fn escape_outside_capture_or_edit_closes_settings() {
        let dialog_hwnd = HWND(0x2001 as *mut _);
        let focus_ctrl = HWND(0x2002 as *mut _);
        let mut dialog = SettingsDialog {
            hwnd: dialog_hwnd,
            draft: Settings::default(),
            show_hand_toggle: HWND::default(),
            style_combo: HWND::default(),
            sound_combo: HWND::default(),
            effect_combo: HWND::default(),
            hotkey_items: Vec::new(),
            tooltip: HWND::default(),
            controls: Vec::new(),
            child_hwnds: Vec::new(),
            tab_order: vec![focus_ctrl],
            size_slider: HWND::default(),
            volume_slider: HWND::default(),
            intensity_slider: HWND::default(),
            size_label: HWND::default(),
            volume_label: HWND::default(),
            intensity_label: HWND::default(),
            warning: HWND::default(),
            fonts: SettingsFonts::default(),
            capturing: None,
            capture_mods: Modifiers::default(),
        };

        let esc_from_child = MSG {
            hwnd: focus_ctrl,
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_ESCAPE.0 as usize),
            ..Default::default()
        };
        assert!(matches!(
            dialog.handle_message(esc_from_child),
            SettingsMessage::Event(Event::SettingsChanged(_))
        ));

        let esc_from_dialog = MSG {
            hwnd: dialog_hwnd,
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_ESCAPE.0 as usize),
            ..Default::default()
        };
        assert!(matches!(
            dialog.handle_message(esc_from_dialog),
            SettingsMessage::Event(Event::SettingsChanged(_))
        ));
    }

    #[test]
    fn wm_hotkey_during_capture_finishes_instead_of_getting_stuck() {
        let mut dialog = SettingsDialog {
            hwnd: HWND::default(),
            draft: Settings::default(),
            show_hand_toggle: HWND::default(),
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
            intensity_slider: HWND::default(),
            size_label: HWND::default(),
            volume_label: HWND::default(),
            intensity_label: HWND::default(),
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
