use crate::hand_art::HandStyle;
use crate::settings::{
    format_hotkey_spec, HotkeyMap, HotkeySpec, Settings, SoundPreset, MOD_CONTROL, MOD_SHIFT,
};
use crate::tap_effect::{ImpactIntensity, TapEffect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    ToggleActive,
    TogglePresentation,
    ToggleHand,
    ScaleUp,
    ScaleDown,
    Quit,
}

pub struct HotkeyBinding {
    pub hotkey: Hotkey,
    pub id: i32,
    pub file_key: &'static str,
    pub label: &'static str,
    pub menu_label: &'static str,
    pub default: HotkeySpec,
}

impl HotkeyBinding {
    pub(crate) fn display_label(&self, map: HotkeyMap) -> String {
        self.label
            .replacen("{}", &format_hotkey_spec(map.spec(self.hotkey)), 1)
    }

    pub(crate) fn plain_label(&self) -> &str {
        self.label.trim_end_matches(" ({})")
    }

    pub(crate) fn display_menu_label(&self, map: HotkeyMap) -> String {
        self.menu_label
            .replacen("{}", &format_hotkey_spec(map.spec(self.hotkey)), 1)
    }
}

/// The single declaration of each Global Hotkey. Every per-hotkey table is
/// derived from these rows, so a new hotkey is one row here (plus its command
/// mapping in `app.rs` and the README table).
pub const HOTKEYS_REGISTRY: &[HotkeyBinding] = &[
    HotkeyBinding {
        hotkey: Hotkey::ToggleActive,
        id: 1,
        file_key: "hotkey_toggle_active",
        label: "Active ({})",
        menu_label: "Active ({})",
        default: HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x4D),
    },
    HotkeyBinding {
        hotkey: Hotkey::TogglePresentation,
        id: 2,
        file_key: "hotkey_toggle_presentation",
        label: "Presentation Mode ({})",
        menu_label: "Presentation Mode ({})",
        default: HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x50),
    },
    HotkeyBinding {
        hotkey: Hotkey::ToggleHand,
        id: 6,
        file_key: "hotkey_toggle_hand",
        label: "Show Hand ({})",
        menu_label: "Show Hand ({})",
        default: HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x48),
    },
    HotkeyBinding {
        hotkey: Hotkey::Quit,
        id: 3,
        file_key: "hotkey_quit",
        label: "Quit ({})",
        menu_label: "Quit ({})",
        default: HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x51),
    },
    HotkeyBinding {
        hotkey: Hotkey::ScaleUp,
        id: 4,
        file_key: "hotkey_scale_up",
        label: "Increase Size ({})",
        menu_label: "Increase Size (+10%) [{}]",
        default: HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0xBB),
    },
    HotkeyBinding {
        hotkey: Hotkey::ScaleDown,
        id: 5,
        file_key: "hotkey_scale_down",
        label: "Decrease Size ({})",
        menu_label: "Decrease Size (-10%) [{}]",
        default: HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0xBD),
    },
];

impl Hotkey {
    pub fn index(self) -> usize {
        HOTKEYS_REGISTRY
            .iter()
            .position(|binding| binding.hotkey == self)
            .expect("every hotkey is in HOTKEYS_REGISTRY")
    }
}

/// Projects one field of every registry row into a fixed-size array, so the
/// array length always matches the registry.
macro_rules! project_hotkey_field {
    ($name:ident: $type:ty = $field:ident) => {
        pub const $name: [$type; HOTKEYS_REGISTRY.len()] = {
            let mut values: [$type; HOTKEYS_REGISTRY.len()] =
                [HOTKEYS_REGISTRY[0].$field; HOTKEYS_REGISTRY.len()];
            let mut index = 0;
            while index < HOTKEYS_REGISTRY.len() {
                values[index] = HOTKEYS_REGISTRY[index].$field;
                index += 1;
            }
            values
        };
    };
}

project_hotkey_field!(HOTKEYS: Hotkey = hotkey);
project_hotkey_field!(HOTKEY_IDS: i32 = id);

pub(crate) fn hotkey_binding(hotkey: Hotkey) -> &'static HotkeyBinding {
    HOTKEYS_REGISTRY
        .iter()
        .find(|binding| binding.hotkey == hotkey)
        .expect("every hotkey has a binding")
}

pub(crate) fn hotkey_from_id(id: i32) -> Option<Hotkey> {
    HOTKEY_IDS
        .iter()
        .position(|&entry| entry == id)
        .map(|index| HOTKEYS[index])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    ToggleActive,
    TogglePresentation,
    ToggleHand,
    ScaleUp,
    ScaleDown,
    SetScale(u32),
    SetHand(HandStyle),
    SetTapEffect(TapEffect),
    SetImpactIntensity(ImpactIntensity),
    SetSound(SoundPreset),
    SetVolume(u8),
    OpenSettings,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyKind {
    Failure,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Start,
    Hotkey(Hotkey),
    Menu(MenuAction),
    PresentationUnavailable,
    RenderFailed(String),
    StartupFailed(Vec<String>),
    MessageLoopFailed,
    SettingsLoaded(Settings),
    SettingsChanged(Settings),
    SettingsPreview(Settings),
    OpenSettings,
    SettingsLoadFailed(String),
    SettingsSaveFailed(String),
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    InstallMouseHook,
    RegisterHotkeys(HotkeyMap),
    RemoveMouseHook,
    StartRenderThread,
    StopRenderThread,
    RestoreSystemCursors,
    StateChanged,
    /// The Overlay State changed while a control previews a value (e.g. a
    /// slider drag): wake the render thread only, with no tray or dialog resync.
    PreviewChanged,
    PostQuit,
    Notify {
        kind: NotifyKind,
        text: String,
    },
    LoadSettings,
    SaveSettings(Settings),
    PreviewClickSound(SoundPreset),
    PreviewImpact(TapEffect, ImpactIntensity),
    OpenSettings,
}

pub trait Platform {
    fn next_event(&mut self) -> Option<Event>;
    fn emit(&mut self, effect: Effect);
}

#[cfg(test)]
#[derive(Default)]
pub struct FakePlatform {
    pub events: std::collections::VecDeque<Event>,
    pub effects: Vec<Effect>,
}

#[cfg(test)]
impl FakePlatform {
    pub fn new(events: Vec<Event>) -> Self {
        Self {
            events: events.into(),
            effects: Vec::new(),
        }
    }
}

#[cfg(test)]
impl Platform for FakePlatform {
    fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn emit(&mut self, effect: Effect) {
        self.effects.push(effect);
    }
}
