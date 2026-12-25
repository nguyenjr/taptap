//! 96-DPI design geometry, typography roles, control IDs, and tooltip copy
//! for the Settings dialog.

use crate::platform::HOTKEYS_REGISTRY;
use crate::theme::wide_text;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, EnumFontFamiliesExW, GetDC, ReleaseDC, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, FF_DONTCARE, FW_REGULAR, FW_SEMIBOLD, HFONT,
    LOGFONTW, OUT_DEFAULT_PRECIS, TEXTMETRICW,
};
use windows::Win32::UI::Controls::TBS_NOTICKS;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_OWNERDRAW, CBS_DROPDOWNLIST, CBS_HASSTRINGS, CBS_OWNERDRAWFIXED, ES_AUTOHSCROLL,
    ES_MULTILINE, ES_RIGHT,
};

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
    pub(super) fn new(dpi: f32) -> Self {
        Self {
            title: create_font_for_role(FontRole::Title, dpi),
            section: create_font_for_role(FontRole::Section, dpi),
            button_primary: create_font_for_role(FontRole::ButtonPrimary, dpi),
            body: create_font_for_role(FontRole::Body, dpi),
        }
    }

    pub(super) fn for_role(&self, role: FontRole) -> HFONT {
        match role {
            FontRole::Title => self.title,
            FontRole::Section => self.section,
            FontRole::ButtonPrimary => self.button_primary,
            FontRole::Body => self.body,
        }
    }

    pub(super) fn is_valid(&self) -> bool {
        !self.title.0.is_null()
            && !self.section.0.is_null()
            && !self.button_primary.0.is_null()
            && !self.body.0.is_null()
    }

    pub(super) fn delete(&mut self) {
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

pub(crate) const SS_OWNERDRAW: u32 = 0x000D;
pub(super) const TBM_GETPOS: u32 = 1024;

/// Hover tooltip copy for interactive Settings controls, aligned with
/// `GLOSSARY.md`.
pub(crate) fn control_tooltip_text(id: usize) -> Option<&'static str> {
    match id {
        ID_SHOW_HAND_TOGGLE => Some("Show the Hand instead of the System Cursor while Active."),
        ID_STYLE_COMBO => Some("Choose the Hand appearance shown by the Overlay."),
        ID_SIZE_SLIDER => Some("Adjust how large the Hand appears (50%\u{2013}200%)."),
        ID_SIZE_LABEL => Some("Type a Hand Size percentage (50%\u{2013}200%) and press Enter."),
        ID_EFFECT_COMBO => {
            Some("Choose the Impact visual drawn around the fingertip during a Tap.")
        }
        ID_INTENSITY_SLIDER => Some("Adjust Impact Intensity: Off, Low, Medium, or High."),
        ID_SOUND_COMBO => Some("Choose the sound played when the Hand Taps."),
        ID_VOLUME_SLIDER => Some("Adjust Click Sound loudness (0%\u{2013}100%)."),
        ID_VOLUME_LABEL => Some("Type a Volume percentage (0%\u{2013}100%) and press Enter."),
        ID_RESTORE_DEFAULTS => Some("Reset all settings and Global Hotkeys to their defaults."),
        ID_CLOSE => Some("Save changes and close Settings."),
        _ if hotkey_index(id).is_some() => Some("Click a Global Hotkey to change it."),
        _ => None,
    }
}

pub(super) fn is_inside_any_card(x: i32, y: i32) -> bool {
    CARD_SECTIONS.iter().any(|section| {
        x >= section.card_x
            && x < section.card_x + section.card_width
            && y >= section.card_y
            && y < section.card_bottom()
    })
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

pub(crate) const SETTINGS_CLIENT_WIDTH: i32 = 920;
pub(crate) const SETTINGS_CLIENT_HEIGHT: i32 = 544;
pub(crate) const CARD_CORNER_RADIUS: i32 = 8;
pub(crate) const CARD_ROW_HEIGHT: i32 = 42;
const LEFT_CARD_X: i32 = 24;
const RIGHT_CARD_X: i32 = 468;
const CARD_WIDTH: i32 = 428;
const HEADER_INSET_X: i32 = 2;
const HEADER_WIDTH: i32 = CARD_WIDTH - HEADER_INSET_X * 2;
const HEADER_HEIGHT: i32 = 20;
const FULL_CONTENT_WIDTH: i32 = SETTINGS_CLIENT_WIDTH - LEFT_CARD_X * 2;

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
    const fn new(
        title: &'static str,
        card_x: i32,
        header_y: i32,
        card_y: i32,
        row_count: usize,
    ) -> Self {
        Self {
            title,
            header_x: card_x + HEADER_INSET_X,
            header_y,
            header_width: HEADER_WIDTH,
            header_height: HEADER_HEIGHT,
            card_x,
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
    CardSectionLayout::new("Hand", LEFT_CARD_X, 60, 84, 3),
    CardSectionLayout::new("Tap Effect", LEFT_CARD_X, 226, 250, 2),
    CardSectionLayout::new("Sound", LEFT_CARD_X, 350, 374, 2),
    CardSectionLayout::new(
        "Global Hotkeys",
        RIGHT_CARD_X,
        60,
        84,
        HOTKEYS_REGISTRY.len(),
    ),
];

pub(crate) const ID_CLOSE: usize = 2001;
pub(crate) const ID_RESTORE_DEFAULTS: usize = 2004;
pub(crate) const ID_STYLE_COMBO: usize = 2100;
pub(crate) const ID_SOUND_COMBO: usize = 2101;
pub(crate) const ID_EFFECT_COMBO: usize = 2102;
pub(crate) const ID_SHOW_HAND_TOGGLE: usize = 2200;
pub(crate) const ID_HOTKEY_BASE: usize = 2300;
pub(crate) const ID_SIZE_SLIDER: usize = 2401;
pub(crate) const ID_VOLUME_SLIDER: usize = 2402;
pub(crate) const ID_INTENSITY_SLIDER: usize = 2403;
pub(crate) const ID_SIZE_LABEL: usize = 2501;
pub(crate) const ID_VOLUME_LABEL: usize = 2502;
pub(crate) const ID_WARNING: usize = 2503;
pub(crate) const ID_INTENSITY_LABEL: usize = 2504;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlKind {
    Static,
    ComboBox,
    Trackbar,
    Edit,
    Button,
}

impl ControlKind {
    pub(super) fn class_name(self) -> PCWSTR {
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
        self.id != 0 && self.id != ID_WARNING && self.id != ID_INTENSITY_LABEL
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

    const LABEL_X: i32 = LEFT_CARD_X + 16;
    const LABEL_W: i32 = 136;
    const LABEL_H: i32 = 22;
    const LABEL_OFFSET_Y: i32 = 11;
    const COMBO_X: i32 = 206;
    const COMBO_W: i32 = 230;
    const COMBO_H: i32 = 28;
    const COMBO_OFFSET_Y: i32 = 7;
    const SLIDER_X: i32 = 206;
    const SLIDER_W: i32 = 168;
    const SLIDER_H: i32 = 24;
    const SLIDER_OFFSET_Y: i32 = 9;
    const INTENSITY_SLIDER_W: i32 = 162;
    const INTENSITY_LABEL_X: i32 = 376;
    const INTENSITY_LABEL_W: i32 = 60;
    const EDIT_X: i32 = 382;
    const EDIT_W: i32 = 54;
    const EDIT_H: i32 = 26;
    const EDIT_OFFSET_Y: i32 = 8;
    const TOGGLE_X: i32 = 388;
    const TOGGLE_W: i32 = 48;
    const TOGGLE_H: i32 = 22;
    const TOGGLE_OFFSET_Y: i32 = 10;
    const HOTKEY_LABEL_X: i32 = RIGHT_CARD_X + 16;
    const HOTKEY_LABEL_W: i32 = 208;
    const HOTKEY_BUTTON_X: i32 = 700;
    const HOTKEY_BUTTON_W: i32 = 180;

    let edit_style = (ES_MULTILINE | ES_RIGHT | ES_AUTOHSCROLL) as u32;
    let combo_style = (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32;

    push(
        ControlKind::Static,
        "Settings",
        SS_OWNERDRAW,
        LEFT_CARD_X,
        14,
        FULL_CONTENT_WIDTH,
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
    let show_hand_row = hand.row_top(0);
    push(
        ControlKind::Static,
        "Show Hand",
        SS_OWNERDRAW,
        LABEL_X,
        show_hand_row + LABEL_OFFSET_Y,
        LABEL_W,
        LABEL_H,
        0,
        FontRole::Body,
    );
    push(
        ControlKind::Button,
        "",
        BS_OWNERDRAW as u32,
        TOGGLE_X,
        show_hand_row + TOGGLE_OFFSET_Y,
        TOGGLE_W,
        TOGGLE_H,
        ID_SHOW_HAND_TOGGLE,
        FontRole::Body,
    );
    let style_row = hand.row_top(1);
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
    let size_row = hand.row_top(2);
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
    let intensity_row = tap_effect.row_top(1);
    push(
        ControlKind::Static,
        "Intensity",
        SS_OWNERDRAW,
        LABEL_X,
        intensity_row + LABEL_OFFSET_Y,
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
        intensity_row + SLIDER_OFFSET_Y,
        INTENSITY_SLIDER_W,
        SLIDER_H,
        ID_INTENSITY_SLIDER,
        FontRole::Body,
    );
    push(
        ControlKind::Static,
        "Medium",
        SS_OWNERDRAW,
        INTENSITY_LABEL_X,
        intensity_row + LABEL_OFFSET_Y,
        INTENSITY_LABEL_W,
        LABEL_H,
        ID_INTENSITY_LABEL,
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
            HOTKEY_LABEL_X,
            row + LABEL_OFFSET_Y,
            HOTKEY_LABEL_W,
            LABEL_H,
            0,
            FontRole::Body,
        );
        push(
            ControlKind::Button,
            "",
            BS_OWNERDRAW as u32,
            HOTKEY_BUTTON_X,
            row + 6,
            HOTKEY_BUTTON_W,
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
        LEFT_CARD_X + HEADER_INSET_X,
        466,
        FULL_CONTENT_WIDTH - HEADER_INSET_X * 2,
        22,
        ID_WARNING,
        FontRole::Body,
    );
    push(
        ControlKind::Button,
        "Restore defaults",
        BS_OWNERDRAW as u32,
        LEFT_CARD_X,
        496,
        136,
        32,
        ID_RESTORE_DEFAULTS,
        FontRole::Body,
    );
    push(
        ControlKind::Button,
        "Close",
        BS_OWNERDRAW as u32,
        RIGHT_CARD_X + CARD_WIDTH - 96,
        496,
        96,
        32,
        ID_CLOSE,
        FontRole::ButtonPrimary,
    );

    specs
}

pub(crate) fn hotkey_index(id: usize) -> Option<usize> {
    id.checked_sub(ID_HOTKEY_BASE)
        .filter(|index| *index < HOTKEYS_REGISTRY.len())
}
