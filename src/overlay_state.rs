use crate::hand_art::HandStyle;
use crate::settings::{HotkeyMap, Settings, SoundPreset};
use crate::tap_effect::{ImpactIntensity, TapEffect};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayStateSnapshot {
    pub active: bool,
    pub presentation: bool,
    pub show_hand: bool,
    pub scale_pct: u32,
    pub hand_style: HandStyle,
    pub tap_effect: TapEffect,
    pub impact_intensity: ImpactIntensity,
    pub sound: SoundPreset,
    pub volume: u8,
    pub hotkeys: HotkeyMap,
}

impl Default for OverlayStateSnapshot {
    fn default() -> Self {
        let settings = Settings::default();
        Self {
            active: true,
            presentation: false,
            show_hand: settings.show_hand,
            scale_pct: settings.scale_pct,
            hand_style: settings.hand_style,
            tap_effect: settings.tap_effect,
            impact_intensity: settings.impact_intensity,
            sound: settings.sound,
            volume: settings.volume,
            hotkeys: settings.hotkeys,
        }
    }
}

impl OverlayStateSnapshot {
    pub fn suppresses_clicks(self) -> bool {
        self.active && self.presentation
    }
}

#[derive(Clone, Copy)]
pub enum Command {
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
    SettingsLoaded(Settings),
    Quit,
}

pub struct OverlayState {
    snapshot: Mutex<OverlayStateSnapshot>,
    seen_failures: Mutex<HashSet<String>>,
    /// The Settings believed to be on disk, so an identical commit is not
    /// written twice. `None` means unknown: the next commit must save.
    persist_baseline: Mutex<Option<Settings>>,
    /// Lock-free mirror of `snapshot.active` for the mouse hook, which runs for
    /// every mouse event system-wide and must not take the mutex on plain moves.
    active: AtomicBool,
    /// Set when a Volume slider drag previews a new value so the release commit
    /// plays one sample Click Sound even if `persist_baseline` was invalidated.
    volume_preview_pending: AtomicBool,
    /// Bumped on every change so readers can cache the snapshot.
    generation: AtomicU64,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayState {
    pub fn new() -> Self {
        let snapshot = OverlayStateSnapshot::default();
        Self {
            active: AtomicBool::new(snapshot.active),
            volume_preview_pending: AtomicBool::new(false),
            snapshot: Mutex::new(snapshot),
            seen_failures: Mutex::new(HashSet::new()),
            persist_baseline: Mutex::new(None),
            generation: AtomicU64::new(0),
        }
    }

    /// The Active flag without taking the mutex; for the mouse hook.
    pub(crate) fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn note_failure(&self, text: &str) -> bool {
        let mut seen = self
            .seen_failures
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        seen.insert(text.to_owned())
    }

    /// Record `settings` as the values on disk (after a load or a successful
    /// save), so committing the same values again emits nothing.
    pub fn note_persisted(&self, settings: Settings) {
        *self
            .persist_baseline
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(settings);
    }

    /// Forget what is on disk after a failed save, so the next commit retries.
    pub fn invalidate_persisted(&self) {
        *self
            .persist_baseline
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    /// Records that a Volume slider drag previewed a different loudness.
    pub fn note_volume_preview(&self) {
        self.volume_preview_pending.store(true, Ordering::Relaxed);
    }

    /// Consumes and returns whether a Volume slider drag previewed a change.
    pub fn take_volume_preview_pending(&self) -> bool {
        self.volume_preview_pending.swap(false, Ordering::Relaxed)
    }

    /// Claim the duty to persist `settings`: returns them only if they differ
    /// from what is believed to be on disk, and records them as the new
    /// baseline. A caller whose save then fails must call
    /// [`Self::invalidate_persisted`].
    pub fn take_unsaved(&self, settings: Settings) -> Option<Settings> {
        let mut baseline = self
            .persist_baseline
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *baseline == Some(settings) {
            return None;
        }
        *baseline = Some(settings);
        Some(settings)
    }

    pub fn snapshot(&self) -> OverlayStateSnapshot {
        *self
            .snapshot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub fn suppresses_clicks(&self) -> bool {
        self.snapshot().suppresses_clicks()
    }

    pub fn settings(&self) -> Settings {
        let snapshot = self.snapshot();
        Settings {
            show_hand: snapshot.show_hand,
            scale_pct: snapshot.scale_pct,
            hand_style: snapshot.hand_style,
            tap_effect: snapshot.tap_effect,
            impact_intensity: snapshot.impact_intensity,
            sound: snapshot.sound,
            volume: snapshot.volume,
            hotkeys: snapshot.hotkeys,
        }
    }

    pub fn apply(&self, command: Command) {
        let mut state = self
            .snapshot
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match command {
            Command::ToggleActive => state.active = !state.active,
            Command::TogglePresentation => state.presentation = !state.presentation,
            Command::ToggleHand => state.show_hand = !state.show_hand,
            Command::ScaleUp | Command::ScaleDown => {
                let delta = if matches!(command, Command::ScaleUp) {
                    10
                } else {
                    -10
                };
                state.scale_pct = (state.scale_pct as i32 + delta).clamp(50, 200) as u32;
            }
            Command::SetScale(pct) => state.scale_pct = pct.clamp(50, 200),
            Command::SetHand(style) => state.hand_style = style,
            Command::SetTapEffect(effect) => state.tap_effect = effect,
            Command::SetImpactIntensity(intensity) => state.impact_intensity = intensity,
            Command::SetSound(preset) => state.sound = preset,
            Command::SetVolume(volume) => state.volume = volume.clamp(0, 100),
            Command::SettingsLoaded(settings) => {
                state.show_hand = settings.show_hand;
                state.scale_pct = settings.scale_pct.clamp(50, 200);
                state.hand_style = settings.hand_style;
                state.tap_effect = settings.tap_effect;
                state.impact_intensity = settings.impact_intensity;
                state.sound = settings.sound;
                state.volume = settings.volume.clamp(0, 100);
                state.hotkeys = settings.hotkeys;
            }
            Command::Quit => {}
        }
        self.active.store(state.active, Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::Release);
    }
}

/// A reader's cached copy of the Overlay State snapshot, refreshed only when
/// the generation counter says the state changed.
pub struct SnapshotCache {
    generation: u64,
    snapshot: OverlayStateSnapshot,
}

impl SnapshotCache {
    pub fn new(state: &OverlayState) -> Self {
        Self {
            generation: state.generation(),
            snapshot: state.snapshot(),
        }
    }

    pub fn get(&mut self, state: &OverlayState) -> OverlayStateSnapshot {
        let generation = state.generation();
        if generation != self.generation {
            self.generation = generation;
            self.snapshot = state.snapshot();
        }
        self.snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, OverlayState, OverlayStateSnapshot, SnapshotCache};
    use crate::hand_art::HandStyle;
    use crate::platform::Hotkey;
    use crate::settings::{HotkeyMap, HotkeySpec, Settings, SoundPreset, MOD_ALT};
    use crate::tap_effect::{ImpactIntensity, TapEffect};

    fn apply(commands: &[Command]) -> OverlayStateSnapshot {
        let state = OverlayState::new();
        for command in commands {
            state.apply(*command);
        }
        state.snapshot()
    }

    #[test]
    fn loaded_hotkeys_are_reflected_in_snapshot_and_settings() {
        let state = OverlayState::new();
        let spec = HotkeySpec::new(MOD_ALT, 0x41);
        let mut hotkeys = HotkeyMap::default();
        hotkeys.replace(Hotkey::Quit, spec);
        state.apply(Command::SettingsLoaded(Settings {
            hotkeys,
            ..Default::default()
        }));
        assert_eq!(state.snapshot().hotkeys.spec(Hotkey::Quit), spec);
        assert_eq!(state.settings().hotkeys.spec(Hotkey::Quit), spec);
    }

    #[test]
    fn failure_is_noted_once_per_session() {
        let state = OverlayState::new();
        assert!(state.note_failure("Save failed."));
        assert!(!state.note_failure("Save failed."));
        assert!(state.note_failure("Load failed."));
    }

    #[test]
    fn defaults_are_the_documented_values() {
        assert_eq!(
            OverlayState::new().snapshot(),
            OverlayStateSnapshot::default()
        );
    }

    #[test]
    fn the_default_snapshot_holds_the_settings_default() {
        let state = OverlayState::new();
        assert_eq!(state.settings(), Settings::default());
        // Active and Presentation are Overlay State, not Settings fields.
        assert!(state.snapshot().active);
        assert!(!state.snapshot().presentation);
    }

    #[test]
    fn toggles_flip_both_states() {
        let snapshot = apply(&[Command::ToggleActive, Command::TogglePresentation]);
        assert!(!snapshot.active);
        assert!(snapshot.presentation);
    }

    #[test]
    fn clicks_are_suppressed_only_while_active() {
        let presenting = apply(&[Command::TogglePresentation]);
        assert!(presenting.suppresses_clicks());

        let inactive = apply(&[Command::TogglePresentation, Command::ToggleActive]);
        assert!(!inactive.suppresses_clicks());
    }

    #[test]
    fn scale_steps_clamp_and_presets_apply() {
        let commands: Vec<Command> = (0..20).map(|_| Command::ScaleDown).collect();
        assert_eq!(apply(&commands).scale_pct, 50);

        let commands: Vec<Command> = (0..30).map(|_| Command::ScaleUp).collect();
        assert_eq!(apply(&commands).scale_pct, 200);

        assert_eq!(apply(&[Command::SetScale(135)]).scale_pct, 135);
        assert_eq!(apply(&[Command::SetScale(999)]).scale_pct, 200);
    }

    #[test]
    fn volume_clamps_and_sound_selections_apply() {
        assert_eq!(apply(&[Command::SetVolume(250)]).volume, 100);
        assert_eq!(
            apply(&[Command::SetSound(SoundPreset::from_id("bell").unwrap())]).sound,
            SoundPreset::from_id("bell").unwrap()
        );
    }

    #[test]
    fn settings_loaded_applies_without_changing_active_or_presentation() {
        let snapshot = apply(&[
            Command::TogglePresentation,
            Command::SettingsLoaded(Settings {
                scale_pct: 175,
                hand_style: HandStyle::GINGERBREAD,
                tap_effect: TapEffect::WINTER,
                sound: SoundPreset::from_id("pop").unwrap(),
                volume: 25,
                ..Default::default()
            }),
        ]);
        assert!(snapshot.active);
        assert!(snapshot.presentation);
        assert_eq!(snapshot.scale_pct, 175);
        assert_eq!(snapshot.hand_style, HandStyle::GINGERBREAD);
        assert_eq!(snapshot.tap_effect, TapEffect::WINTER);
        assert_eq!(snapshot.sound, SoundPreset::from_id("pop").unwrap());
        assert_eq!(snapshot.volume, 25);
    }

    #[test]
    fn settings_snapshot_matches_the_persisted_values() {
        let state = OverlayState::new();
        state.apply(Command::SetScale(135));
        state.apply(Command::SetHand(HandStyle::GINGERBREAD));
        state.apply(Command::SetTapEffect(TapEffect::WINTER));
        state.apply(Command::SetSound(SoundPreset::from_id("click").unwrap()));
        state.apply(Command::SetVolume(0));
        assert_eq!(
            state.settings(),
            Settings {
                scale_pct: 135,
                hand_style: HandStyle::GINGERBREAD,
                tap_effect: TapEffect::WINTER,
                sound: SoundPreset::from_id("click").unwrap(),
                volume: 0,
                ..Default::default()
            }
        );
    }

    #[test]
    fn hand_style_selection_applies() {
        let snapshot = apply(&[Command::SetHand(HandStyle::GINGERBREAD)]);
        assert_eq!(snapshot.hand_style, HandStyle::GINGERBREAD);
        assert_eq!(
            apply(&[Command::SetHand(HandStyle::from_index(9))]).hand_style,
            HandStyle::CLASSIC
        );
    }

    #[test]
    fn the_active_mirror_tracks_toggles() {
        let state = OverlayState::new();
        assert!(state.active());
        state.apply(Command::ToggleActive);
        assert!(!state.active());
        state.apply(Command::ToggleActive);
        assert!(state.active());
    }

    #[test]
    fn every_applied_command_advances_the_generation() {
        let state = OverlayState::new();
        let mut previous = state.generation();
        for command in [
            Command::ToggleActive,
            Command::SetScale(120),
            Command::SettingsLoaded(Settings::default()),
        ] {
            state.apply(command);
            assert!(state.generation() > previous);
            previous = state.generation();
        }
    }

    #[test]
    fn the_snapshot_cache_refreshes_after_a_state_change() {
        let state = OverlayState::new();
        let mut cache = SnapshotCache::new(&state);
        assert_eq!(cache.get(&state), state.snapshot());
        state.apply(Command::SetScale(150));
        assert_eq!(cache.get(&state).scale_pct, 150);
        state.apply(Command::ToggleActive);
        assert!(!cache.get(&state).active);
    }

    #[test]
    fn tap_effect_selection_applies() {
        let snapshot = apply(&[Command::SetTapEffect(TapEffect::WINTER)]);
        assert_eq!(snapshot.tap_effect, TapEffect::WINTER);
        assert_eq!(
            apply(&[Command::SetTapEffect(TapEffect::from_index(9))]).tap_effect,
            TapEffect::COMIC
        );
    }

    #[test]
    fn toggle_hand_flips_show_hand_and_saves_in_settings() {
        let state = OverlayState::new();
        assert!(state.snapshot().show_hand);
        state.apply(Command::ToggleHand);
        assert!(!state.snapshot().show_hand);
        assert!(!state.settings().show_hand);
        state.apply(Command::ToggleHand);
        assert!(state.snapshot().show_hand);
    }

    #[test]
    fn impact_intensity_selection_applies() {
        let snapshot = apply(&[Command::SetImpactIntensity(ImpactIntensity::HIGH)]);
        assert_eq!(snapshot.impact_intensity, ImpactIntensity::HIGH);
        assert_eq!(
            apply(&[Command::SetImpactIntensity(ImpactIntensity::from_index(9))]).impact_intensity,
            ImpactIntensity::MEDIUM
        );
    }
}
