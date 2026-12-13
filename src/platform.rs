use crate::hand_art::HandStyle;
use crate::settings::{HotkeyMap, Settings, SoundPreset};
use crate::tap_effect::TapEffect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    ToggleActive,
    TogglePresentation,
    ScaleUp,
    ScaleDown,
    Quit,
}

impl Hotkey {
    pub fn index(self) -> usize {
        HOTKEYS
            .iter()
            .position(|&hotkey| hotkey == self)
            .expect("every hotkey is in HOTKEYS")
    }
}

pub const HOTKEYS: [Hotkey; 5] = [
    Hotkey::ToggleActive,
    Hotkey::TogglePresentation,
    Hotkey::Quit,
    Hotkey::ScaleUp,
    Hotkey::ScaleDown,
];

pub const HOTKEY_IDS: [i32; 5] = [1, 2, 3, 4, 5];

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
