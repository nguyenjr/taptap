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
            if notification == CBN_SELCHANGE as usize =>
        {
            SettingsIntent::ReadControls
        }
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

    fn is_open_combo(&self, hwnd: HWND) -> bool {
        (hwnd == self.style_combo || hwnd == self.sound_combo || hwnd == self.effect_combo)
            && !hwnd.0.is_null()
            && unsafe { SendMessageW(hwnd, CB_GETDROPPEDSTATE, WPARAM(0), LPARAM(0)).0 != 0 }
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
                if self.is_open_combo(raw.hwnd) {
                    return SettingsMessage::Ignored;
                }
                return SettingsMessage::Event(self.commit_and_close());
            }
            if vk == VK_TAB.0 as u32 {
                let reverse = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
                self.advance_focus(reverse);
                return SettingsMessage::Handled;
            }
            if vk == VK_RETURN.0 as u32 {
                if self.is_open_combo(raw.hwnd) {
                    return SettingsMessage::Ignored;
                }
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
        let focused = unsafe { GetFocus() };
        if !focused.0.is_null() && (focused == self.size_label || focused == self.volume_label) {
            let _ = self.commit_percentage_edit(focused);
        }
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
mod tests;
