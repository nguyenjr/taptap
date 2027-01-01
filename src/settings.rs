use crate::fs_util::{app_data_dir, atomic_write};
use crate::hand_art::HandStyle;
use crate::platform::{Hotkey, HOTKEYS, HOTKEYS_REGISTRY};
use crate::tap_effect::{ImpactIntensity, TapEffect};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyNameTextW, MapVirtualKeyW, MAPVK_VK_TO_VSC,
};

pub const MOD_ALT: u32 = 1;
pub const MOD_CONTROL: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;

pub const MODIFIER_KEYS: [(u32, Modifiers); 5] = [
    (0x10, Modifiers::from_bits(MOD_SHIFT)),
    (0x11, Modifiers::from_bits(MOD_CONTROL)),
    (0x12, Modifiers::from_bits(MOD_ALT)),
    (0x5B, Modifiers::from_bits(MOD_WIN)),
    (0x5C, Modifiers::from_bits(MOD_WIN)),
];

const MODIFIER_LABELS: [(u32, &str); 4] = [
    (MOD_CONTROL, "Ctrl"),
    (MOD_SHIFT, "Shift"),
    (MOD_ALT, "Alt"),
    (MOD_WIN, "Win"),
];

pub fn modifier_flag_for_key(vk: u32) -> Option<Modifiers> {
    MODIFIER_KEYS
        .iter()
        .find(|(key, _)| *key == vk)
        .map(|(_, flag)| *flag)
}

pub fn is_reserved_key(vk: u32) -> bool {
    vk == 0x1B || vk == 0x09 || modifier_flag_for_key(vk).is_some()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers(u32);

impl Modifiers {
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits & 0x0F)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub fn insert(&mut self, other: Modifiers) {
        self.0 |= other.0 & 0x0F;
    }

    pub fn remove(&mut self, other: Modifiers) {
        self.0 &= !(other.0 & 0x0F);
    }

    pub const fn contains(self, flag: u32) -> bool {
        self.0 & flag != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeySpec {
    pub mods: Modifiers,
    pub vk: u32,
}

impl HotkeySpec {
    pub const fn new(mods: u32, vk: u32) -> Self {
        Self {
            mods: Modifiers::from_bits(mods),
            vk,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeyMap {
    pub specs: [HotkeySpec; HOTKEYS.len()],
}

impl Default for HotkeyMap {
    fn default() -> Self {
        let mut specs = [HotkeySpec::new(0, 0); HOTKEYS.len()];
        for (index, spec) in specs.iter_mut().enumerate() {
            *spec = HOTKEYS_REGISTRY[index].default;
        }
        Self { specs }
    }
}

impl HotkeyMap {
    pub fn spec(self, hotkey: Hotkey) -> HotkeySpec {
        self.specs[hotkey.index()]
    }

    pub fn replace(&mut self, hotkey: Hotkey, spec: HotkeySpec) {
        self.specs[hotkey.index()] = spec;
    }

    pub fn conflicts(self, hotkey: Hotkey, spec: HotkeySpec) -> Option<Hotkey> {
        HOTKEYS
            .iter()
            .copied()
            .find(|&other| other != hotkey && self.spec(other) == spec)
    }
}

fn key_name(vk: u32) -> String {
    match vk {
        0x10 => "Shift".to_string(),
        0x11 => "Ctrl".to_string(),
        0x12 => "Alt".to_string(),
        0x5B | 0x5C => "Win".to_string(),
        0x08 => "Backspace".to_string(),
        0x09 => "Tab".to_string(),
        0x0D => "Enter".to_string(),
        0x1B => "Esc".to_string(),
        0x20 => "Space".to_string(),
        0x41..=0x5A => ((b'A' + (vk - 0x41) as u8) as char).to_string(),
        0x30..=0x39 => ((b'0' + (vk - 0x30) as u8) as char).to_string(),
        0xBB => "+".to_string(),
        0xBC => ",".to_string(),
        0xBD => "-".to_string(),
        0xBE => ".".to_string(),
        _ => os_key_name(vk).unwrap_or_else(|| format!("VK{vk}")),
    }
}

fn os_key_name(vk: u32) -> Option<String> {
    // Keys in the extended block need the extended flag to get their real name.
    const EXTENDED: &[u32] = &[
        0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, // Page Up..Down, Home..Right
        0x2C, 0x2D, 0x2E, // Print Screen, Insert, Delete
        0x5B, 0x5C, 0x5D, // Left Win, Right Win, Menu
        0x6F, // Numpad divide
        0x90, // Num Lock
        0xA3, 0xA5, // Right Ctrl, Right Alt
    ];
    unsafe {
        let scan = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
        if scan == 0 {
            return None;
        }
        let mut lparam = (scan << 16) as i32;
        if EXTENDED.contains(&vk) {
            lparam |= 1 << 24;
        }
        let mut buffer = [0u16; 64];
        let length = GetKeyNameTextW(lparam, &mut buffer);
        (length > 0).then(|| String::from_utf16_lossy(&buffer[..length as usize]))
    }
}

pub fn format_modifiers(mods: Modifiers) -> String {
    let parts: Vec<&str> = MODIFIER_LABELS
        .iter()
        .filter(|(flag, _)| mods.contains(*flag))
        .map(|(_, label)| *label)
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("{}+", parts.join("+"))
    }
}

pub fn format_hotkey_spec(spec: HotkeySpec) -> String {
    format!("{}{}", format_modifiers(spec.mods), key_name(spec.vk))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundPreset(u8);

impl SoundPreset {
    /// A Click Sound by its position in [`CLICK_SOUNDS`].
    ///
    /// Callers take the index from the registry itself (menu rows, combo-box
    /// items, WAV buffers). An index outside the registry means the caller and
    /// the registry disagree, so it is `None` instead of silently playing
    /// Wood; only the Settings window turns a stale combo-box selection back
    /// into the default sound, deliberately.
    pub fn from_index(index: usize) -> Option<Self> {
        (index < CLICK_SOUNDS.len()).then_some(Self(index as u8))
    }

    /// A Click Sound by its settings-file id. An unknown id is `None`; the
    /// settings parser keeps the current value for it.
    pub fn from_id(id: &str) -> Option<Self> {
        CLICK_SOUNDS
            .iter()
            .position(|binding| binding.id == id)
            .and_then(Self::from_index)
    }

    /// The registry index. A preset is only built from a registry row or a
    /// checked index, so it is always in range.
    pub fn as_index(self) -> usize {
        debug_assert!((self.0 as usize) < CLICK_SOUNDS.len());
        self.0 as usize
    }

    pub fn binding(self) -> &'static ClickSoundBinding {
        &CLICK_SOUNDS[self.as_index()]
    }
}

pub struct ClickSoundBinding {
    pub id: &'static str,
    pub menu_id: &'static str,
    pub label: &'static str,
    pub samples: fn() -> Vec<f32>,
}

/// Append-only: the first row is the default Click Sound (`SoundPreset::default`).
pub const CLICK_SOUNDS: &[ClickSoundBinding] = &[
    ClickSoundBinding {
        id: "wood",
        menu_id: "sound-wood",
        label: "Wood Knock",
        samples: crate::audio::wood_samples,
    },
    ClickSoundBinding {
        id: "click",
        menu_id: "sound-click",
        label: "Click",
        samples: crate::audio::click_samples,
    },
    ClickSoundBinding {
        id: "bell",
        menu_id: "sound-bell",
        label: "Bell",
        samples: crate::audio::bell_samples,
    },
    ClickSoundBinding {
        id: "pop",
        menu_id: "sound-pop",
        label: "Pop",
        samples: crate::audio::pop_samples,
    },
    ClickSoundBinding {
        id: "jingle",
        menu_id: "sound-jingle",
        label: "Jingle Bell",
        samples: crate::audio::jingle_samples,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub show_hand: bool,
    pub scale_pct: u32,
    pub hand_style: HandStyle,
    pub tap_effect: TapEffect,
    pub impact_intensity: ImpactIntensity,
    pub sound: SoundPreset,
    pub volume: u8,
    pub hotkeys: HotkeyMap,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_hand: true,
            scale_pct: 100,
            hand_style: HandStyle::default(),
            tap_effect: TapEffect::default(),
            impact_intensity: ImpactIntensity::default(),
            sound: SoundPreset::default(),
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

fn parse_show_hand(value: &str, settings: &mut Settings) {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" => settings.show_hand = true,
        "false" => settings.show_hand = false,
        _ => {}
    }
}

fn format_show_hand(settings: &Settings) -> String {
    settings.show_hand.to_string()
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
    if let Some(style) = HandStyle::from_id(&value.trim().to_ascii_lowercase()) {
        settings.hand_style = style;
    }
}

fn format_hand_style(settings: &Settings) -> String {
    settings.hand_style.binding().id.to_string()
}

fn parse_tap_effect(value: &str, settings: &mut Settings) {
    if let Some(effect) = TapEffect::from_id(&value.trim().to_ascii_lowercase()) {
        settings.tap_effect = effect;
    }
}

fn format_tap_effect(settings: &Settings) -> String {
    settings.tap_effect.binding().id.to_string()
}

fn parse_impact_intensity(value: &str, settings: &mut Settings) {
    if let Some(intensity) = ImpactIntensity::from_id(&value.trim().to_ascii_lowercase()) {
        settings.impact_intensity = intensity;
    }
}

fn format_impact_intensity(settings: &Settings) -> String {
    settings.impact_intensity.binding().id.to_string()
}

fn parse_sound(value: &str, settings: &mut Settings) {
    if let Some(preset) = SoundPreset::from_id(&value.trim().to_ascii_lowercase()) {
        settings.sound = preset;
    }
}

fn format_sound(settings: &Settings) -> String {
    settings.sound.binding().id.to_string()
}

fn parse_volume(value: &str, settings: &mut Settings) {
    if let Ok(volume) = value.trim().parse::<u32>() {
        settings.volume = volume.clamp(0, 100) as u8;
    }
}

fn format_volume(settings: &Settings) -> String {
    settings.volume.to_string()
}

fn parse_hotkey(value: &str) -> Option<HotkeySpec> {
    let (mods, vk) = value.trim().split_once(':')?;
    let mods = mods.trim().parse::<u32>().ok()?;
    let vk = vk.trim().parse::<u32>().ok()?;
    if vk == 0 || vk > 255 || is_reserved_key(vk) {
        return None;
    }
    Some(HotkeySpec::new(mods, vk))
}

fn resolve_hotkeys(requests: &[(Hotkey, HotkeySpec)]) -> HotkeyMap {
    let defaults = HotkeyMap::default();
    let mut wanted: [Option<HotkeySpec>; HOTKEYS.len()] = [None; HOTKEYS.len()];
    for &(hotkey, spec) in requests {
        wanted[hotkey.index()] = Some(spec);
    }
    // A combination requested by more than one action is ambiguous: drop it.
    let requested = wanted;
    for hotkey in HOTKEYS {
        if let Some(spec) = requested[hotkey.index()] {
            if HOTKEYS
                .iter()
                .filter(|other| requested[other.index()] == Some(spec))
                .count()
                > 1
            {
                wanted[hotkey.index()] = None;
            }
        }
    }

    // Free every requested slot first, so a swap or a chain of remaps can apply.
    let sentinel = HotkeySpec::new(0, 0);
    let mut result = defaults;
    for hotkey in HOTKEYS {
        if wanted[hotkey.index()].is_some() {
            result.replace(hotkey, sentinel);
        }
    }
    let mut assigned = Vec::new();
    for hotkey in HOTKEYS {
        if let Some(spec) = wanted[hotkey.index()] {
            if result.specs.contains(&spec) {
                wanted[hotkey.index()] = None;
            } else {
                result.replace(hotkey, spec);
                assigned.push(hotkey);
            }
        }
    }
    for hotkey in HOTKEYS {
        if result.spec(hotkey).vk == 0 {
            result.replace(hotkey, defaults.spec(hotkey));
        }
    }

    // Keep the remaps that still work when a file asks for a default already taken.
    while let Some((first, second)) = find_duplicate_specs(result) {
        let Some(dropped) = [first, second]
            .into_iter()
            .find(|hotkey| assigned.contains(hotkey))
        else {
            break;
        };
        result.replace(dropped, defaults.spec(dropped));
        assigned.retain(|hotkey| *hotkey != dropped);
    }
    result
}

fn find_duplicate_specs(map: HotkeyMap) -> Option<(Hotkey, Hotkey)> {
    HOTKEYS.iter().enumerate().find_map(|(index, hotkey)| {
        HOTKEYS[index + 1..]
            .iter()
            .find(|other| map.spec(*hotkey) == map.spec(**other))
            .map(|other| (*hotkey, *other))
    })
}

fn format_hotkey_field(settings: &Settings, hotkey: Hotkey) -> String {
    let spec = settings.hotkeys.spec(hotkey);
    format!("{}:{}", spec.mods.bits(), spec.vk)
}

pub(crate) fn hotkey_fields() -> impl Iterator<Item = (&'static str, Hotkey)> {
    HOTKEYS_REGISTRY
        .iter()
        .map(|binding| (binding.file_key, binding.hotkey))
}

const FIELDS: &[Field] = &[
    Field {
        key: "show_hand",
        parse: parse_show_hand,
        format: format_show_hand,
    },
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
        key: "tap_effect",
        parse: parse_tap_effect,
        format: format_tap_effect,
    },
    Field {
        key: "impact_intensity",
        parse: parse_impact_intensity,
        format: format_impact_intensity,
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
        atomic_write(path, &self.serialize()).map_err(|error| error.to_string())
    }

    /// `%APPDATA%\taptap\settings.txt`, or `settings.txt` in the current
    /// directory when `APPDATA` is unset.
    fn path() -> PathBuf {
        app_data_dir().unwrap_or_default().join("settings.txt")
    }

    pub(crate) fn parse(text: &str) -> Self {
        let text = text.trim_start_matches('\u{feff}');
        let mut settings = Self::default();
        let mut hotkey_requests = Vec::new();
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
            } else if let Some((_, hotkey)) = hotkey_fields().find(|(field, _)| *field == key) {
                if let Some(spec) = parse_hotkey(value) {
                    hotkey_requests.push((hotkey, spec));
                }
            }
        }
        settings.hotkeys = resolve_hotkeys(&hotkey_requests);
        settings
    }

    pub(crate) fn serialize(&self) -> String {
        let mut text = String::new();
        for field in FIELDS {
            text.push_str(field.key);
            text.push('=');
            text.push_str(&(field.format)(self));
            text.push('\n');
        }
        for (key, hotkey) in hotkey_fields() {
            text.push_str(key);
            text.push('=');
            text.push_str(&format_hotkey_field(self, hotkey));
            text.push('\n');
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::{
        format_hotkey_spec, is_reserved_key, key_name, HotkeyMap, HotkeySpec, Settings,
        SoundPreset, CLICK_SOUNDS, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN,
    };
    use crate::hand_art::HandStyle;
    use crate::platform::Hotkey;
    use crate::tap_effect::{ImpactIntensity, TapEffect};
    use crate::test_support::TempDir;
    use std::fs;
    use std::path::PathBuf;

    struct SettingsDir {
        dir: TempDir,
    }

    impl SettingsDir {
        fn new() -> Self {
            Self {
                dir: TempDir::new("taptap-settings-test"),
            }
        }

        fn file(&self) -> PathBuf {
            self.dir.path().join("nested").join("settings.txt")
        }
    }

    #[test]
    fn hotkey_formatting_and_conflict_detection() {
        let spec = HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x50);
        assert_eq!(format_hotkey_spec(spec), "Ctrl+Shift+P");
        assert_eq!(format_hotkey_spec(HotkeySpec::new(MOD_WIN, 0xBB)), "Win++");
        assert_eq!(format_hotkey_spec(HotkeySpec::new(0, 0x41)), "A");
        assert_eq!(
            format_hotkey_spec(HotkeySpec::new(MOD_SHIFT, 0x10)),
            "Shift+Shift"
        );
        assert!(is_reserved_key(0x1B));
        assert!(is_reserved_key(0x09));
        assert!(is_reserved_key(0x10));

        let map = HotkeyMap::default();
        assert_eq!(
            map.conflicts(Hotkey::Quit, map.spec(Hotkey::ToggleActive)),
            Some(Hotkey::ToggleActive)
        );
        let unique = HotkeySpec::new(MOD_CONTROL | MOD_ALT, 0x41);
        assert_eq!(map.conflicts(Hotkey::Quit, unique), None);
        assert_eq!(MOD_CONTROL | MOD_SHIFT, 6);
    }

    #[test]
    fn hotkeys_round_trip_and_invalid_values_fall_back() {
        let dir = SettingsDir::new();
        let file = dir.file();
        let mut hotkeys = HotkeyMap::default();
        hotkeys.replace(Hotkey::Quit, HotkeySpec::new(MOD_ALT | MOD_WIN, 0x41));
        let settings = Settings {
            hotkeys,
            ..Default::default()
        };
        settings.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), settings);

        fs::write(
            &file,
            "hotkey_quit=0:27\nhotkey_quit=99:300\nhotkey_quit=bogus\n",
        )
        .unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap().hotkeys,
            HotkeyMap::default()
        );
    }

    #[test]
    fn key_names_use_the_table_then_fall_back_to_vk_codes() {
        assert_eq!(key_name(0x10), "Shift");
        assert_eq!(key_name(0x41), "A");
        assert_eq!(key_name(0xBB), "+");
        assert_eq!(key_name(0), "VK0");
    }

    #[test]
    #[ignore = "depends on the host keyboard layout"]
    fn function_keys_get_a_real_name() {
        assert_eq!(key_name(0x74), "F5");
    }

    #[test]
    fn hotkey_remaps_apply_regardless_of_file_order() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "hotkey_scale_up=6:81\nhotkey_quit=3:81\n").unwrap();
        let hotkeys = Settings::load_from(&file).unwrap().hotkeys;
        assert_eq!(
            hotkeys.spec(Hotkey::ScaleUp),
            HotkeySpec::new(MOD_CONTROL | MOD_SHIFT, 0x51)
        );
        assert_eq!(
            hotkeys.spec(Hotkey::Quit),
            HotkeySpec::new(MOD_CONTROL | MOD_ALT, 0x51)
        );
    }

    #[test]
    fn swapped_hotkeys_load_as_written() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "hotkey_toggle_active=6:81\nhotkey_quit=6:77\n").unwrap();
        let hotkeys = Settings::load_from(&file).unwrap().hotkeys;
        let defaults = HotkeyMap::default();
        assert_eq!(
            hotkeys.spec(Hotkey::ToggleActive),
            defaults.spec(Hotkey::Quit)
        );
        assert_eq!(
            hotkeys.spec(Hotkey::Quit),
            defaults.spec(Hotkey::ToggleActive)
        );
    }

    #[test]
    fn a_contradictory_file_keeps_the_remaps_that_still_work() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "hotkey_toggle_active=6:81\nhotkey_scale_up=6:77\nhotkey_scale_down=3:90\n",
        )
        .unwrap();
        let hotkeys = Settings::load_from(&file).unwrap().hotkeys;
        let defaults = HotkeyMap::default();
        assert_eq!(
            hotkeys.spec(Hotkey::ToggleActive),
            defaults.spec(Hotkey::ToggleActive)
        );
        assert_eq!(
            hotkeys.spec(Hotkey::ScaleUp),
            defaults.spec(Hotkey::ScaleUp)
        );
        assert_eq!(
            hotkeys.spec(Hotkey::ScaleDown),
            HotkeySpec::new(MOD_CONTROL | MOD_ALT, 0x5A)
        );
    }

    #[test]
    fn ambiguous_duplicate_hotkeys_both_fall_back_to_defaults() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "hotkey_toggle_active=3:65\nhotkey_quit=3:65\n").unwrap();
        let hotkeys = Settings::load_from(&file).unwrap().hotkeys;
        let defaults = HotkeyMap::default();
        assert_eq!(
            hotkeys.spec(Hotkey::ToggleActive),
            defaults.spec(Hotkey::ToggleActive)
        );
        assert_eq!(hotkeys.spec(Hotkey::Quit), defaults.spec(Hotkey::Quit));
    }

    #[test]
    fn missing_file_loads_defaults() {
        let dir = SettingsDir::new();
        assert_eq!(
            Settings::load_from(&dir.file()).unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn save_creates_parent_directory_and_round_trips() {
        let dir = SettingsDir::new();
        let file = dir.file();
        let settings = Settings {
            scale_pct: 175,
            hand_style: HandStyle::GINGERBREAD,
            sound: SoundPreset::from_id("bell").unwrap(),
            volume: 25,
            ..Default::default()
        };
        settings.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), settings);
        assert!(!file.with_extension("txt.tmp").exists());
    }

    #[test]
    fn save_overwrites_existing_file() {
        let dir = SettingsDir::new();
        let file = dir.file();
        Settings {
            scale_pct: 75,
            ..Default::default()
        }
        .save_to(&file)
        .unwrap();
        let settings = Settings {
            scale_pct: 135,
            sound: SoundPreset::from_id("pop").unwrap(),
            volume: 0,
            ..Default::default()
        };
        settings.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), settings);
    }

    #[test]
    fn invalid_values_fall_back_to_defaults() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "scale_pct=abc\nvolume=maybe\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), Settings::default());
    }

    #[test]
    fn scale_is_clamped_on_load() {
        let dir = SettingsDir::new();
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
        let dir = SettingsDir::new();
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
    fn a_leading_utf8_bom_does_not_hide_the_first_setting() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "\u{feff}scale_pct=135\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap().scale_pct, 135);
    }

    #[test]
    fn sound_and_volume_round_trip_and_clamp() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "sound=Bell\nvolume=300\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap(),
            Settings {
                sound: SoundPreset::from_id("bell").unwrap(),
                volume: 100,
                ..Default::default()
            }
        );
        fs::write(&file, "hotkey_quit=6:77\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), Settings::default());
        fs::write(&file, "sound=unknown\nvolume=abc\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), Settings::default());
        assert_eq!(SoundPreset::from_index(3), SoundPreset::from_id("pop"));
        assert_eq!(SoundPreset::from_index(0).unwrap().as_index(), 0);
    }

    #[test]
    fn hand_style_tap_effect_and_jingle_sound_round_trip() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "hand_style=gingerbread\ntap_effect=winter\nsound=jingle\n",
        )
        .unwrap();
        let settings = Settings::load_from(&file).unwrap();
        assert_eq!(settings.hand_style, HandStyle::GINGERBREAD);
        assert_eq!(settings.tap_effect, TapEffect::WINTER);
        assert_eq!(settings.sound, SoundPreset::from_id("jingle").unwrap());
        settings.save_to(&file).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "show_hand=true\nscale_pct=100\nhand_style=gingerbread\ntap_effect=winter\nimpact_intensity=medium\nsound=jingle\nvolume=100\nhotkey_toggle_active=6:77\nhotkey_toggle_presentation=6:80\nhotkey_toggle_hand=6:72\nhotkey_quit=6:81\nhotkey_scale_up=6:187\nhotkey_scale_down=6:189\n"
        );
        fs::write(&file, "impact_intensity=High\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap().impact_intensity,
            ImpactIntensity::HIGH
        );
        fs::write(&file, "impact_intensity=unknown\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap().impact_intensity,
            ImpactIntensity::MEDIUM
        );
        fs::write(&file, "tap_effect=Winter\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap().tap_effect,
            TapEffect::WINTER
        );
        fs::write(&file, "hand_style=Gingerbread\n").unwrap();
        assert_eq!(
            Settings::load_from(&file).unwrap().hand_style,
            HandStyle::GINGERBREAD
        );
        fs::write(&file, "hand_style=unknown\ntap_effect=unknown\n").unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), Settings::default());
        assert_eq!(SoundPreset::from_index(4), SoundPreset::from_id("jingle"));
    }

    #[test]
    fn an_out_of_range_sound_index_is_rejected_not_defaulted() {
        assert_eq!(SoundPreset::from_index(CLICK_SOUNDS.len()), None);
        assert_eq!(SoundPreset::from_index(255), None);
        assert_eq!(SoundPreset::from_id("unknown"), None);
    }

    #[test]
    fn click_sound_menu_ids_are_unique() {
        let mut menu_ids: Vec<&str> = CLICK_SOUNDS.iter().map(|binding| binding.menu_id).collect();
        menu_ids.sort_unstable();
        menu_ids.dedup();
        assert_eq!(menu_ids.len(), CLICK_SOUNDS.len());
    }

    #[test]
    fn show_hand_round_trips_and_invalid_values_fall_back() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "show_hand=False\n").unwrap();
        assert!(!Settings::load_from(&file).unwrap().show_hand);
        let settings = Settings {
            show_hand: false,
            ..Default::default()
        };
        settings.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file).unwrap(), settings);
        fs::write(&file, "show_hand=maybe\n").unwrap();
        assert!(Settings::load_from(&file).unwrap().show_hand);
    }

    #[test]
    fn unreadable_file_is_reported() {
        let dir = SettingsDir::new();
        let file = dir.file();
        fs::create_dir_all(&file).unwrap();
        let error = Settings::load_from(&file).unwrap_err();
        assert!(error.starts_with("Failed to read settings from "));
    }
}
