use crate::hand_art::HandStyle;
use crate::settings::{HotkeyMap, HotkeySpec, Settings, SoundPreset, MOD_CONTROL, MOD_SHIFT};
use crate::tap_effect::TapEffect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    ToggleActive,
    TogglePresentation,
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
        default: HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x50),
    },
    HotkeyBinding {
        hotkey: Hotkey::TogglePresentation,
        id: 2,
        file_key: "hotkey_toggle_presentation",
        label: "Presentation Mode ({})",
        menu_label: "Presentation Mode ({})",
        default: HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x4D),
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

const fn project_hotkeys() -> [Hotkey; HOTKEYS_REGISTRY.len()] {
    let mut hotkeys = [Hotkey::ToggleActive; HOTKEYS_REGISTRY.len()];
    let mut index = 0;
    while index < HOTKEYS_REGISTRY.len() {
        hotkeys[index] = HOTKEYS_REGISTRY[index].hotkey;
        index += 1;
    }
    hotkeys
}

pub const HOTKEYS: [Hotkey; HOTKEYS_REGISTRY.len()] = project_hotkeys();

const fn project_hotkey_ids() -> [i32; HOTKEYS_REGISTRY.len()] {
    let mut ids = [0; HOTKEYS_REGISTRY.len()];
    let mut index = 0;
    while index < HOTKEYS_REGISTRY.len() {
        ids[index] = HOTKEYS_REGISTRY[index].id;
        index += 1;
    }
    ids
}

pub const HOTKEY_IDS: [i32; HOTKEYS_REGISTRY.len()] = project_hotkey_ids();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    ToggleActive,
    TogglePresentation,
    ScaleUp,
    ScaleDown,
    SetScale(u32),
    SetHand(HandStyle),
    SetTapEffect(TapEffect),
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
    HideSystemCursors,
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
