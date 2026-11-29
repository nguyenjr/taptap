use crate::hand_art::HandStyle;
use crate::settings::{HotkeyMap, Settings, SoundPreset};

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
        match self {
            Self::ToggleActive => 0,
            Self::TogglePresentation => 1,
            Self::ScaleUp => 2,
            Self::ScaleDown => 3,
            Self::Quit => 4,
        }
    }
}

pub const HOTKEYS: [Hotkey; 5] = [
    Hotkey::ToggleActive,
    Hotkey::TogglePresentation,
    Hotkey::ScaleUp,
    Hotkey::ScaleDown,
    Hotkey::Quit,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    ToggleActive,
    TogglePresentation,
    ScaleUp,
    ScaleDown,
    SetScale(u32),
    SetHand(HandStyle),
    SetSound(SoundPreset),
    SetVolume(u8),
    OpenSettings,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButtonEvent {
    LeftDown,
    LeftUp,
    Right,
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
    MouseButton(MouseButtonEvent),
    RenderFailed(String),
    StartupFailed(Vec<String>),
    MessageLoopFailed,
    SettingsLoaded(Settings),
    SettingsChanged(Settings),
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
    PostQuit,
    Notify { kind: NotifyKind, text: String },
    LoadSettings,
    SaveSettings(Settings),
    PreviewSound(SoundPreset),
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
