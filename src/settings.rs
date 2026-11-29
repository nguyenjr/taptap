use crate::hand_art::HandStyle;
use crate::platform::Hotkey;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const MOD_ALT: u32 = 1;
pub const MOD_CONTROL: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeySpec {
    pub mods: u32,
    pub vk: u32,
}

impl HotkeySpec {
    pub const fn new(mods: u32, vk: u32) -> Self {
        Self { mods, vk }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeyMap {
    pub toggle_active: HotkeySpec,
    pub toggle_presentation: HotkeySpec,
    pub scale_up: HotkeySpec,
    pub scale_down: HotkeySpec,
    pub quit: HotkeySpec,
}

impl Default for HotkeyMap {
    fn default() -> Self {
        let mods = MOD_CONTROL | MOD_SHIFT;
        Self {
            toggle_active: HotkeySpec::new(mods, 0x50),
            toggle_presentation: HotkeySpec::new(mods, 0x4D),
            scale_up: HotkeySpec::new(mods, 0xBB),
            scale_down: HotkeySpec::new(mods, 0xBD),
            quit: HotkeySpec::new(mods, 0x51),
        }
    }
}

impl HotkeyMap {
    pub fn spec(self, hotkey: Hotkey) -> HotkeySpec {
        match hotkey {
            Hotkey::ToggleActive => self.toggle_active,
            Hotkey::TogglePresentation => self.toggle_presentation,
            Hotkey::ScaleUp => self.scale_up,
            Hotkey::ScaleDown => self.scale_down,
            Hotkey::Quit => self.quit,
        }
    }

    pub fn replace(&mut self, hotkey: Hotkey, spec: HotkeySpec) {
        match hotkey {
            Hotkey::ToggleActive => self.toggle_active = spec,
            Hotkey::TogglePresentation => self.toggle_presentation = spec,
            Hotkey::ScaleUp => self.scale_up = spec,
            Hotkey::ScaleDown => self.scale_down = spec,
            Hotkey::Quit => self.quit = spec,
        }
    }

    pub fn conflicts(self, hotkey: Hotkey, spec: HotkeySpec) -> Option<Hotkey> {
        [
            Hotkey::ToggleActive,
            Hotkey::TogglePresentation,
            Hotkey::ScaleUp,
            Hotkey::ScaleDown,
            Hotkey::Quit,
        ]
        .into_iter()
        .find(|&other| other != hotkey && self.spec(other) == spec)
    }
}

fn key_name(vk: u32) -> String {
    match vk {
        0x08 => "Backspace".to_string(),
        0x09 => "Tab".to_string(),
        0x0D => "Enter".to_string(),
        0x10 => "Shift".to_string(),
        0x11 => "Ctrl".to_string(),
        0x12 => "Alt".to_string(),
        0x1B => "Esc".to_string(),
        0x20 => "Space".to_string(),
        0x41..=0x5A => ((b'A' + (vk - 0x41) as u8) as char).to_string(),
        0x30..=0x39 => ((b'0' + (vk - 0x30) as u8) as char).to_string(),
        0x5B | 0x5C => "Win".to_string(),
        0xBB => "+".to_string(),
        0xBC => ",".to_string(),
        0xBD => "-".to_string(),
        0xBE => ".".to_string(),
        _ => format!("VK{vk}"),
    }
}

pub fn format_modifiers(mods: u32) -> String {
    let mut parts = Vec::new();
    if mods & MOD_CONTROL != 0 {
        parts.push("Ctrl");
    }
    if mods & MOD_SHIFT != 0 {
        parts.push("Shift");
    }
    if mods & MOD_ALT != 0 {
        parts.push("Alt");
    }
    if mods & MOD_WIN != 0 {
        parts.push("Win");
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("{}+", parts.join("+"))
    }
}

pub fn format_hotkey_spec(spec: HotkeySpec) -> String {
    format!("{}{}", format_modifiers(spec.mods), key_name(spec.vk))
}

#[cfg(test)]
pub fn hotkey_spec(vk: u32, ctrl: bool, shift: bool, alt: bool, win: bool) -> HotkeySpec {
    let mut mods = 0;
    if ctrl {
        mods |= MOD_CONTROL;
    }
    if shift {
        mods |= MOD_SHIFT;
    }
    if alt {
        mods |= MOD_ALT;
    }
    if win {
        mods |= MOD_WIN;
    }
    HotkeySpec::new(mods, vk)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundPreset {
    Wood,
    Click,
    Bell,
    Pop,
    JingleBell,
}

impl SoundPreset {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Wood => 0,
            Self::Click => 1,
            Self::Bell => 2,
            Self::Pop => 3,
            Self::JingleBell => 4,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Click,
            2 => Self::Bell,
            3 => Self::Pop,
            4 => Self::JingleBell,
            _ => Self::Wood,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub scale_pct: u32,
    pub hand_style: HandStyle,
    pub sound: SoundPreset,
    pub volume: u8,
    pub hotkeys: HotkeyMap,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scale_pct: 100,
            hand_style: HandStyle::default(),
            sound: SoundPreset::Wood,
            volume: 100,
            hotkeys: HotkeyMap::default(),
        }
    }
}

struct Field {
    key: &'static str,
    parse: fn(&str, &mut Settings),
    format: fn(&Settings) -> String,
}

fn parse_scale_pct(value: &str, settings: &mut Settings) {
    if let Ok(pct) = value.trim().parse::<u32>() {
        settings.scale_pct = pct.clamp(50, 200);
    }
}

fn format_scale_pct(settings: &Settings) -> String {
    settings.scale_pct.to_string()
}

fn parse_hand_style(value: &str, settings: &mut Settings) {
    if let Some(style) = HandStyle::from_id(value.trim()) {
        settings.hand_style = style;
    }
}

fn format_hand_style(settings: &Settings) -> String {
    settings.hand_style.binding().id.to_string()
}

fn parse_sound(value: &str, settings: &mut Settings) {
    settings.sound = match value.trim().to_ascii_lowercase().as_str() {
        "click" => SoundPreset::Click,
        "bell" => SoundPreset::Bell,
        "pop" => SoundPreset::Pop,
        "jingle" => SoundPreset::JingleBell,
        "wood" => SoundPreset::Wood,
        _ => return,
    };
}

fn format_sound(settings: &Settings) -> String {
    match settings.sound {
        SoundPreset::Wood => "wood",
        SoundPreset::Click => "click",
        SoundPreset::Bell => "bell",
        SoundPreset::Pop => "pop",
        SoundPreset::JingleBell => "jingle",
    }
    .to_string()
}

fn parse_volume(value: &str, settings: &mut Settings) {
    if let Ok(volume) = value.trim().parse::<u8>() {
        settings.volume = volume.clamp(0, 100);
    }
}

fn format_volume(settings: &Settings) -> String {
    settings.volume.to_string()
}

fn parse_hotkey(value: &str, map: &mut HotkeyMap, hotkey: Hotkey) {
    let Some((mods, vk)) = value.trim().split_once(':') else {
        return;
    };
    let (Ok(mods), Ok(vk)) = (mods.trim().parse::<u32>(), vk.trim().parse::<u32>()) else {
        return;
    };
    if vk == 0 || vk > 255 {
        return;
    }
    map.replace(hotkey, HotkeySpec::new(mods & 0x0F, vk));
}

fn format_hotkey_field(settings: &Settings, hotkey: Hotkey) -> String {
    let spec = settings.hotkeys.spec(hotkey);
    format!("{}:{}", spec.mods, spec.vk)
}

macro_rules! hotkey_field {
    ($key:literal, $hotkey:expr) => {
        Field {
            key: $key,
            parse: |value, settings| parse_hotkey(value, &mut settings.hotkeys, $hotkey),
            format: |settings| format_hotkey_field(settings, $hotkey),
        }
    };
}

const FIELDS: &[Field] = &[
    Field {
        key: "scale_pct",
        parse: parse_scale_pct,
        format: format_scale_pct,
    },
    Field {
        key: "hand_style",
        parse: parse_hand_style,
        format: format_hand_style,
    },
    Field {
        key: "sound",
        parse: parse_sound,
        format: format_sound,
    },
    Field {
        key: "volume",
        parse: parse_volume,
        format: format_volume,
    },
    hotkey_field!("hotkey_toggle_active", Hotkey::ToggleActive),
    hotkey_field!("hotkey_toggle_presentation", Hotkey::TogglePresentation),
    hotkey_field!("hotkey_scale_up", Hotkey::ScaleUp),
    hotkey_field!("hotkey_scale_down", Hotkey::ScaleDown),
    hotkey_field!("hotkey_quit", Hotkey::Quit),
];

impl Settings {
    pub fn load() -> Result<Self, String> {
        Self::load_from(&Self::path())
    }

    fn load_from(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!(
                "Failed to read settings from {}: {error}",
                path.display()
            )),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }

    fn save_to(&self, path: &Path) -> Result<(), String> {
        let directory = path.parent().unwrap_or_else(|| Path::new("."));
        if let Err(error) = fs::create_dir_all(directory) {
            return Err(format!(
                "Failed to create settings directory {}: {error}",
                directory.display()
            ));
        }

        let temporary = path.with_extension("txt.tmp");
        if let Err(error) = fs::write(&temporary, self.serialize()) {
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "Failed to write settings to {}: {error}",
                temporary.display()
            ));
        }
        if let Err(error) = fs::rename(&temporary, path) {
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "Failed to replace settings at {}: {error}",
                path.display()
            ));
        }
        Ok(())
    }

    fn path() -> PathBuf {
        match std::env::var_os("APPDATA") {
            Some(appdata) if !appdata.is_empty() => {
                PathBuf::from(appdata).join("taptap").join("settings.txt")
            }
            _ => PathBuf::from("settings.txt"),
        }
    }

    fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            if let Some(field) = FIELDS.iter().find(|field| field.key == key) {
                (field.parse)(value, &mut settings);
            }
        }
        settings
    }

    fn serialize(&self) -> String {
        let mut text = String::new();
        for field in FIELDS {
            text.push_str(field.key);
            text.push('=');
            text.push_str(&(field.format)(self));
            text.push('\n');
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::{
        format_hotkey_spec, hotkey_spec, HotkeyMap, HotkeySpec, Settings, SoundPreset, MOD_ALT,
        MOD_CONTROL, MOD_SHIFT, MOD_WIN,
    };
    use crate::hand_art::HandStyle;
    use crate::platform::Hotkey;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "taptap-settings-test-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::SeqCst)
            ));
            Self { path }
        }

        fn file(&self) -> PathBuf {
            self.path.join("nested").join("settings.txt")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn hotkey_formatting_and_conflict_detection() {
        let spec = hotkey_spec(0x50, true, true, false, false);
        assert_eq!(format_hotkey_spec(spec), "Ctrl+Shift+P");
        assert_eq!(
            format_hotkey_spec(hotkey_spec(0xBB, false, false, false, true)),
            "Win++"
        );
        assert_eq!(
            format_hotkey_spec(hotkey_spec(0x41, false, false, false, false)),
            "A"
        );
        assert_eq!(
            format_hotkey_spec(HotkeySpec::new(MOD_SHIFT, 0x10)),
            "Shift+Shift"
        );

        let map = HotkeyMap::default();
        assert_eq!(
            map.conflicts(Hotkey::Quit, map.toggle_active),
            Some(Hotkey::ToggleActive)
        );
        let unique = hotkey_spec(0x41, true, false, true, false);
        assert_eq!(map.conflicts(Hotkey::Quit, unique), None);
        assert_eq!(MOD_CONTROL | MOD_SHIFT, 6);
    }

    #[test]
    fn hotkeys_round_trip_and_invalid_values_fall_back() {
        let dir = TempDir::new();
        let file = dir.file();
        let hotkeys = HotkeyMap {
            quit: HotkeySpec::new(MOD_ALT | MOD_WIN, 0x41),
            ..Default::default()
        };
        let settings = Settings {
            hotkeys,
            ..Default::default()
        };
        settings.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), settings);

        fs::write(&file, "hotkey_quit=99:300\nhotkey_quit=bogus\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap().hotkeys,
            HotkeyMap::default()
        );
    }

    #[test]
    fn missing_file_loads_defaults() {
        let dir = TempDir::new();
        assert_eq!(
            Settings::load_from(&dir.file()).unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn save_creates_parent_directory_and_round_trips() {
        let dir = TempDir::new();
        let file = dir.file();
        let settings = Settings {
            scale_pct: 175,
            hand_style: HandStyle::GINGERBREAD,
            sound: SoundPreset::Bell,
            volume: 25,
            ..Default::default()
        };
        settings.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), settings);
        assert!(!file.with_extension("txt.tmp").exists());
    }

    #[test]
    fn save_overwrites_existing_file() {
        let dir = TempDir::new();
        let file = dir.file();
        Settings {
            scale_pct: 75,
            ..Default::default()
        }
        .save_to(&file)
        .unwrap();
        let settings = Settings {
            scale_pct: 135,
            sound: SoundPreset::Pop,
            volume: 0,
            ..Default::default()
        };
        settings.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), settings);
    }

    #[test]
    fn invalid_values_fall_back_to_defaults() {
        let dir = TempDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "scale_pct=abc\nvolume=maybe\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), Settings::default());
    }

    #[test]
    fn scale_is_clamped_on_load() {
        let dir = TempDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "scale_pct=999\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap(),
            Settings {
                scale_pct: 200,
                ..Default::default()
            }
        );
        fs::write(&file, "scale_pct=1\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap().scale_pct, 50);
    }

    #[test]
    fn unknown_keys_blank_lines_and_comments_are_ignored() {
        let dir = TempDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "\n# a comment\nunknown=1\nscale_pct=135\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap(),
            Settings {
                scale_pct: 135,
                ..Default::default()
            }
        );
    }

    #[test]
    fn sound_and_volume_round_trip_and_clamp() {
        let dir = TempDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "sound=Bell\nvolume=250\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap(),
            Settings {
                sound: SoundPreset::Bell,
                volume: 100,
                ..Default::default()
            }
        );
        fs::write(&file, "sound=unknown\nvolume=abc\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), Settings::default());
        assert_eq!(SoundPreset::from_u8(3), SoundPreset::Pop);
        assert_eq!(SoundPreset::Wood.as_u8(), 0);
    }

    #[test]
    fn hand_style_and_jingle_sound_round_trip() {
        let dir = TempDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "hand_style=gingerbread\nsound=jingle\n").unwrap();
        let settings = Settings::load_from(&file).unwrap();
        assert_eq!(settings.hand_style, HandStyle::GINGERBREAD);
        assert_eq!(settings.sound, SoundPreset::JingleBell);
        settings.save_to(&file).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "scale_pct=100\nhand_style=gingerbread\nsound=jingle\nvolume=100\nhotkey_toggle_active=6:80\nhotkey_toggle_presentation=6:77\nhotkey_scale_up=6:187\nhotkey_scale_down=6:189\nhotkey_quit=6:81\n"
        );
        fs::write(&file, "hand_style=unknown\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), Settings::default());
        assert_eq!(SoundPreset::from_u8(4), SoundPreset::JingleBell);
    }

    #[test]
    fn unreadable_file_is_reported() {
        let dir = TempDir::new();
        let file = dir.file();
        fs::create_dir_all(&file).unwrap();
        let error = Settings::load_from(&file).unwrap_err();
        assert!(error.starts_with("Failed to read settings from "));
    }
}
