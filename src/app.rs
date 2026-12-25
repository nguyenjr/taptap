use crate::overlay_state::{Command, OverlayState};
use crate::platform::{Effect, Event, Hotkey, MenuAction, NotifyKind, Platform};
use crate::settings::{HotkeyMap, Settings};
use std::sync::Arc;

pub(crate) const MESSAGE_LOOP_FAILED_MESSAGE: &str = "The message loop failed.";

pub struct App {
    state: Arc<OverlayState>,
    quit: bool,
}

impl App {
    pub fn new(state: Arc<OverlayState>) -> Self {
        Self { state, quit: false }
    }

    #[cfg(test)]
    pub fn state(&self) -> crate::overlay_state::OverlayStateSnapshot {
        self.state.snapshot()
    }

    #[cfg(test)]
    pub fn is_quit(&self) -> bool {
        self.quit
    }

    pub fn run(&mut self, platform: &mut dyn Platform) {
        while let Some(event) = platform.next_event() {
            self.handle(event, platform);
            if self.quit {
                return;
            }
        }
        self.handle(Event::Shutdown, platform);
    }

    pub fn handle(&mut self, event: Event, platform: &mut dyn Platform) {
        match event {
            Event::Start => {
                platform.emit(Effect::LoadSettings);
                platform.emit(Effect::InstallMouseHook);
                platform.emit(Effect::StartRenderThread);
                if cfg!(debug_assertions) && std::env::var_os("TAPTAP_OPEN_SETTINGS").is_some() {
                    platform.emit(Effect::OpenSettings);
                }
            }
            Event::Hotkey(hotkey) => {
                let command = match hotkey {
                    Hotkey::ToggleActive => Command::ToggleActive,
                    Hotkey::TogglePresentation => Command::TogglePresentation,
                    Hotkey::ToggleHand => Command::ToggleHand,
                    Hotkey::ScaleUp => Command::ScaleUp,
                    Hotkey::ScaleDown => Command::ScaleDown,
                    Hotkey::Quit => Command::Quit,
                };
                self.command(command, platform);
            }
            Event::Menu(action) => {
                let command = match action {
                    MenuAction::ToggleActive => Command::ToggleActive,
                    MenuAction::TogglePresentation => Command::TogglePresentation,
                    MenuAction::ToggleHand => Command::ToggleHand,
                    MenuAction::ScaleUp => Command::ScaleUp,
                    MenuAction::ScaleDown => Command::ScaleDown,
                    MenuAction::SetScale(pct) => Command::SetScale(pct),
                    MenuAction::SetHand(style) => Command::SetHand(style),
                    MenuAction::SetTapEffect(effect) => Command::SetTapEffect(effect),
                    MenuAction::SetImpactIntensity(intensity) => {
                        Command::SetImpactIntensity(intensity)
                    }
                    MenuAction::SetSound(preset) => Command::SetSound(preset),
                    MenuAction::SetVolume(volume) => Command::SetVolume(volume),
                    MenuAction::OpenSettings => {
                        self.handle(Event::OpenSettings, platform);
                        return;
                    }
                    MenuAction::Quit => Command::Quit,
                };
                self.command(command, platform);
            }
            Event::PresentationUnavailable => {
                if self.state.snapshot().presentation {
                    self.command(Command::TogglePresentation, platform);
                }
            }
            Event::SettingsLoaded(settings) => {
                self.state.apply(Command::SettingsLoaded(settings));
                self.state.note_persisted(self.state.settings());
                platform.emit(Effect::RegisterHotkeys(settings.hotkeys));
                platform.emit(Effect::StateChanged);
            }
            Event::SettingsChanged(settings) => {
                self.change_settings(settings, platform, true);
            }
            Event::SettingsPreview(settings) => {
                self.change_settings(settings, platform, false);
            }
            Event::OpenSettings => platform.emit(Effect::OpenSettings),
            Event::SettingsLoadFailed(message) => {
                platform.emit(Effect::RegisterHotkeys(HotkeyMap::default()));
                platform.emit(Effect::StateChanged);
                self.report_failure(message, platform);
            }
            Event::SettingsSaveFailed(message) => {
                self.state.invalidate_persisted();
                self.report_failure(message, platform);
            }
            Event::StartupFailed(messages) => self.report_failures(messages, platform),
            Event::RenderFailed(message) => {
                self.report_failure(message, platform);
                self.shutdown(platform, true);
            }
            Event::MessageLoopFailed => {
                self.report_failure(MESSAGE_LOOP_FAILED_MESSAGE.to_string(), platform);
                self.shutdown(platform, true);
            }
            Event::Shutdown => self.shutdown(platform, false),
        }
    }

    /// Apply a Settings value from a control. A commit (`persist`) also writes
    /// the file, re-registers hotkeys and re-syncs the tray; a preview only
    /// wakes the render thread.
    fn change_settings(&mut self, settings: Settings, platform: &mut dyn Platform, persist: bool) {
        let previous = self.state.settings();
        self.state.apply(Command::SettingsLoaded(settings));
        let updated = self.state.settings();
        let changed = previous != updated;
        self.emit_setting_previews(previous, updated, persist, platform);
        if !persist {
            if changed {
                platform.emit(Effect::PreviewChanged);
            }
            return;
        }
        // A preview may already have applied the final value, so the commit
        // can be a state no-op that still has to persist the change.
        let unsaved = self.state.take_unsaved(updated);
        if let Some(unsaved) = unsaved {
            platform.emit(Effect::SaveSettings(unsaved));
        }
        if changed && previous.hotkeys != updated.hotkeys {
            platform.emit(Effect::RegisterHotkeys(updated.hotkeys));
        }
        if changed || unsaved.is_some() {
            platform.emit(Effect::StateChanged);
        }
    }

    fn emit_setting_previews(
        &self,
        previous: Settings,
        updated: Settings,
        persist: bool,
        platform: &mut dyn Platform,
    ) {
        let sound_changed = previous.sound != updated.sound;
        if sound_changed {
            platform.emit(Effect::PreviewClickSound(updated.sound));
        }
        let tap_preview_changed = updated.impact_intensity
            != crate::tap_effect::ImpactIntensity::OFF
            && (previous.tap_effect != updated.tap_effect
                || previous.impact_intensity != updated.impact_intensity);
        if tap_preview_changed {
            platform.emit(Effect::PreviewImpact(
                updated.tap_effect,
                updated.impact_intensity,
            ));
        }
        if !persist {
            if previous.volume != updated.volume {
                self.state.note_volume_preview();
            }
            return;
        }
        let volume_committed =
            previous.volume != updated.volume || self.state.take_volume_preview_pending();
        if !sound_changed && volume_committed && updated.volume > 0 {
            platform.emit(Effect::PreviewClickSound(updated.sound));
        }
    }

    fn report_failure(&mut self, text: String, platform: &mut dyn Platform) {
        self.report_failures(vec![text], platform);
    }

    fn report_failures(&mut self, messages: Vec<String>, platform: &mut dyn Platform) {
        let lines: Vec<String> = messages
            .into_iter()
            .filter(|text| self.state.note_failure(text))
            .collect();
        if !lines.is_empty() {
            platform.emit(Effect::Notify {
                kind: NotifyKind::Failure,
                text: lines.join("\n"),
            });
        }
    }

    fn command(&mut self, command: Command, platform: &mut dyn Platform) {
        if matches!(command, Command::Quit) {
            self.shutdown(platform, true);
            return;
        }

        let persists = matches!(
            command,
            Command::ToggleHand
                | Command::ScaleUp
                | Command::ScaleDown
                | Command::SetScale(_)
                | Command::SetHand(_)
                | Command::SetTapEffect(_)
                | Command::SetImpactIntensity(_)
                | Command::SetSound(_)
                | Command::SetVolume(_)
        );
        self.state.apply(command);
        platform.emit(Effect::StateChanged);
        if persists {
            let settings = self.state.settings();
            if let Some(unsaved) = self.state.take_unsaved(settings) {
                platform.emit(Effect::SaveSettings(unsaved));
            }
        }
    }

    fn shutdown(&mut self, platform: &mut dyn Platform, post_quit: bool) {
        if post_quit {
            platform.emit(Effect::PostQuit);
        }
        platform.emit(Effect::StopRenderThread);
        platform.emit(Effect::RemoveMouseHook);
        platform.emit(Effect::RestoreSystemCursors);
        self.quit = true;
    }
}

#[cfg(test)]
mod tests {
    use super::App;
    use crate::hand_art::HandStyle;
    use crate::overlay_state::OverlayState;
    use crate::platform::{Effect, Event, FakePlatform, Hotkey, MenuAction, NotifyKind};
    use crate::settings::{HotkeyMap, HotkeySpec, Settings, SoundPreset, MOD_ALT};
    use crate::tap_effect::{ImpactIntensity, TapEffect};
    use std::sync::Arc;

    fn run(events: Vec<Event>) -> (App, Vec<Effect>) {
        let mut platform = FakePlatform::new(events);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.run(&mut platform);
        (app, platform.effects)
    }

    #[test]
    fn start_installs_hook_and_starts_render_thread() {
        let (_, effects) = run(vec![Event::Start]);
        assert_eq!(
            effects,
            vec![
                Effect::LoadSettings,
                Effect::InstallMouseHook,
                Effect::StartRenderThread,
                Effect::StopRenderThread,
                Effect::RemoveMouseHook,
                Effect::RestoreSystemCursors,
            ]
        );
    }

    #[test]
    fn start_loads_settings_before_startup_effects() {
        let (_, effects) = run(vec![Event::Start]);
        assert_eq!(effects.first(), Some(&Effect::LoadSettings));
    }

    #[test]
    fn settings_loaded_applies_without_saving() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::SettingsLoaded(Settings {
                scale_pct: 175,
                hand_style: HandStyle::GINGERBREAD,
                tap_effect: TapEffect::WINTER,
                sound: SoundPreset::from_id("bell").unwrap(),
                volume: 25,
                ..Default::default()
            }),
            &mut platform,
        );
        assert_eq!(app.state().scale_pct, 175);
        assert_eq!(app.state().hand_style, HandStyle::GINGERBREAD);
        assert_eq!(app.state().tap_effect, TapEffect::WINTER);
        assert_eq!(app.state().sound, SoundPreset::from_id("bell").unwrap());
        assert_eq!(app.state().volume, 25);
        assert_eq!(
            platform.effects,
            vec![
                Effect::RegisterHotkeys(HotkeyMap::default()),
                Effect::StateChanged
            ]
        );
    }

    #[test]
    fn scale_changes_save_a_full_snapshot() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::Hotkey(Hotkey::ScaleUp), &mut platform);
        assert!(platform.effects.contains(&Effect::SaveSettings(Settings {
            scale_pct: 110,
            ..Default::default()
        })));
        assert!(platform.effects.contains(&Effect::StateChanged));
    }

    #[test]
    fn hand_style_selection_changes_state_and_saves() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::Menu(MenuAction::SetHand(HandStyle::GINGERBREAD)),
            &mut platform,
        );
        assert_eq!(app.state().hand_style, HandStyle::GINGERBREAD);
        assert!(platform.effects.contains(&Effect::StateChanged));
        assert!(platform.effects.contains(&Effect::SaveSettings(Settings {
            hand_style: HandStyle::GINGERBREAD,
            ..Default::default()
        })));
    }

    #[test]
    fn tap_effect_selection_changes_state_and_saves() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::Menu(MenuAction::SetTapEffect(TapEffect::WINTER)),
            &mut platform,
        );
        assert_eq!(app.state().tap_effect, TapEffect::WINTER);
        assert!(platform.effects.contains(&Effect::StateChanged));
        assert!(platform.effects.contains(&Effect::SaveSettings(Settings {
            tap_effect: TapEffect::WINTER,
            ..Default::default()
        })));
    }

    #[test]
    fn impact_intensity_selection_changes_state_and_saves() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::Menu(MenuAction::SetImpactIntensity(ImpactIntensity::OFF)),
            &mut platform,
        );
        assert_eq!(app.state().impact_intensity, ImpactIntensity::OFF);
        assert!(platform.effects.contains(&Effect::StateChanged));
        assert!(platform.effects.contains(&Effect::SaveSettings(Settings {
            impact_intensity: ImpactIntensity::OFF,
            ..Default::default()
        })));
    }

    #[test]
    fn sound_and_volume_selections_change_state_and_save() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::Menu(MenuAction::SetSound(SoundPreset::from_id("pop").unwrap())),
            &mut platform,
        );
        app.handle(Event::Menu(MenuAction::SetVolume(250)), &mut platform);
        assert_eq!(app.state().sound, SoundPreset::from_id("pop").unwrap());
        assert_eq!(app.state().volume, 100);
        assert_eq!(
            platform
                .effects
                .iter()
                .filter(|effect| **effect == Effect::StateChanged)
                .count(),
            2
        );
        assert!(platform.effects.contains(&Effect::SaveSettings(Settings {
            sound: SoundPreset::from_id("pop").unwrap(),
            volume: 100,
            ..Default::default()
        })));
    }

    #[test]
    fn settings_failures_are_reported_without_shutdown() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::SettingsLoadFailed("bad file".to_string()),
            &mut platform,
        );
        assert!(!app.is_quit());
        assert_eq!(
            platform.effects,
            vec![
                Effect::RegisterHotkeys(HotkeyMap::default()),
                Effect::StateChanged,
                Effect::Notify {
                    kind: NotifyKind::Failure,
                    text: "bad file".to_string()
                }
            ]
        );

        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::SettingsSaveFailed("save failed".to_string()),
            &mut platform,
        );
        assert!(!app.is_quit());
        assert_eq!(
            platform.effects,
            vec![Effect::Notify {
                kind: NotifyKind::Failure,
                text: "save failed".to_string()
            }]
        );
    }

    #[test]
    fn hotkey_and_menu_toggle_active_identically() {
        let (by_hotkey, hotkey_effects) = run(vec![Event::Hotkey(Hotkey::ToggleActive)]);
        let (by_menu, menu_effects) = run(vec![Event::Menu(MenuAction::ToggleActive)]);
        assert_eq!(by_hotkey.state(), by_menu.state());
        assert_eq!(hotkey_effects, menu_effects);
    }

    #[test]
    fn scale_steps_clamp_and_presets_apply() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        for _ in 0..20 {
            app.handle(Event::Hotkey(Hotkey::ScaleDown), &mut platform);
        }
        assert_eq!(app.state().scale_pct, 50);
        for _ in 0..30 {
            app.handle(Event::Hotkey(Hotkey::ScaleUp), &mut platform);
        }
        assert_eq!(app.state().scale_pct, 200);
        app.handle(Event::Menu(MenuAction::SetScale(135)), &mut platform);
        assert_eq!(app.state().scale_pct, 135);
    }

    #[test]
    fn show_hand_toggles_from_both_sources_and_saves() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::Hotkey(Hotkey::ToggleHand), &mut platform);
        assert!(!app.state().show_hand);
        assert!(platform.effects.contains(&Effect::SaveSettings(Settings {
            show_hand: false,
            ..Default::default()
        })));
        platform.effects.clear();
        app.handle(Event::Menu(MenuAction::ToggleHand), &mut platform);
        assert!(app.state().show_hand);
        assert!(platform.effects.contains(&Effect::SaveSettings(Settings {
            show_hand: true,
            ..Default::default()
        })));
    }

    #[test]
    fn presentation_toggles_from_both_sources() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::Hotkey(Hotkey::TogglePresentation), &mut platform);
        assert!(app.state().presentation);
        app.handle(Event::Menu(MenuAction::TogglePresentation), &mut platform);
        assert!(!app.state().presentation);
    }

    #[test]
    fn presentation_is_disabled_when_its_hotkey_is_unavailable() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::Menu(MenuAction::TogglePresentation), &mut platform);
        assert!(app.state().presentation);

        platform.effects.clear();
        app.handle(Event::PresentationUnavailable, &mut platform);
        assert!(!app.state().presentation);
        assert_eq!(platform.effects, vec![Effect::StateChanged]);

        platform.effects.clear();
        app.handle(Event::PresentationUnavailable, &mut platform);
        assert!(platform.effects.is_empty());
    }

    #[test]
    fn quit_posts_quit_and_cleans_up() {
        let (app, effects) = run(vec![Event::Menu(MenuAction::Quit), Event::Start]);
        assert!(app.is_quit());
        assert!(effects.contains(&Effect::PostQuit));
        assert!(effects.contains(&Effect::StopRenderThread));
        assert!(effects.contains(&Effect::RemoveMouseHook));
        assert!(effects.contains(&Effect::RestoreSystemCursors));
        assert!(!effects.contains(&Effect::StartRenderThread));
    }

    #[test]
    fn render_failure_shuts_down_cleanly() {
        let (app, effects) = run(vec![Event::RenderFailed("DIB failed".to_string())]);
        assert!(app.is_quit());
        assert!(effects.contains(&Effect::Notify {
            kind: NotifyKind::Failure,
            text: "DIB failed".to_string()
        }));
        assert!(effects.contains(&Effect::PostQuit));
        assert!(effects.contains(&Effect::RestoreSystemCursors));
    }

    #[test]
    fn shutdown_restores_cursors_exactly_once() {
        let (_, effects) = run(vec![]);
        assert_eq!(
            effects
                .iter()
                .filter(|effect| **effect == Effect::RestoreSystemCursors)
                .count(),
            1
        );
    }

    #[test]
    fn presentation_suppresses_clicks_only_while_active() {
        let (app, _) = run(vec![Event::Menu(MenuAction::TogglePresentation)]);
        assert!(app.state().suppresses_clicks());

        let (app, _) = run(vec![
            Event::Menu(MenuAction::TogglePresentation),
            Event::Hotkey(Hotkey::ToggleActive),
        ]);
        assert!(!app.state().suppresses_clicks());
    }

    #[test]
    fn startup_failure_is_reported_through_the_seam() {
        let message = "Failed to register hotkey: Active (Ctrl+Shift+P)".to_string();
        let (_, effects) = run(vec![Event::StartupFailed(vec![message.clone()])]);
        assert!(effects.contains(&Effect::Notify {
            kind: NotifyKind::Failure,
            text: message
        }));
    }

    #[test]
    fn startup_failures_are_aggregated_into_one_message() {
        let (_, effects) = run(vec![Event::StartupFailed(vec![
            "First failure.".to_string(),
            "Second failure.".to_string(),
        ])]);
        assert_eq!(
            effects
                .iter()
                .filter(|effect| matches!(effect, Effect::Notify { .. }))
                .count(),
            1
        );
        assert!(effects.contains(&Effect::Notify {
            kind: NotifyKind::Failure,
            text: "First failure.\nSecond failure.".to_string()
        }));
    }

    #[test]
    fn identical_failures_are_reported_once_per_session() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::SettingsSaveFailed("Save failed.".to_string()),
            &mut platform,
        );
        app.handle(
            Event::SettingsLoadFailed("Save failed.".to_string()),
            &mut platform,
        );
        app.handle(
            Event::SettingsSaveFailed("A different failure.".to_string()),
            &mut platform,
        );
        assert_eq!(
            platform.effects,
            vec![
                Effect::Notify {
                    kind: NotifyKind::Failure,
                    text: "Save failed.".to_string()
                },
                Effect::RegisterHotkeys(HotkeyMap::default()),
                Effect::StateChanged,
                Effect::Notify {
                    kind: NotifyKind::Failure,
                    text: "A different failure.".to_string()
                },
            ]
        );
    }

    #[test]
    fn settings_changes_apply_persist_and_reregister() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        let mut draft = Settings {
            scale_pct: 135,
            sound: SoundPreset::from_id("bell").unwrap(),
            ..Default::default()
        };
        draft
            .hotkeys
            .replace(Hotkey::Quit, HotkeySpec::new(MOD_ALT, 0x41));
        app.handle(Event::SettingsChanged(draft), &mut platform);
        assert_eq!(app.state().scale_pct, 135);
        assert!(platform.effects.contains(&Effect::SaveSettings(draft)));
        assert!(platform
            .effects
            .contains(&Effect::RegisterHotkeys(draft.hotkeys)));
        assert!(platform.effects.contains(&Effect::PreviewClickSound(
            SoundPreset::from_id("bell").unwrap()
        )));
    }

    #[test]
    fn a_slider_drag_previews_live_and_saves_once_when_it_ends() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::SettingsLoaded(Settings::default()), &mut platform);
        platform.effects.clear();
        for scale_pct in [110, 120, 130] {
            app.handle(
                Event::SettingsPreview(Settings {
                    scale_pct,
                    ..Default::default()
                }),
                &mut platform,
            );
        }
        assert_eq!(app.state().scale_pct, 130);
        assert_eq!(
            platform
                .effects
                .iter()
                .filter(|effect| matches!(effect, Effect::SaveSettings(_)))
                .count(),
            0
        );

        let final_settings = Settings {
            scale_pct: 130,
            ..Default::default()
        };
        app.handle(Event::SettingsPreview(final_settings), &mut platform);
        app.handle(Event::SettingsChanged(final_settings), &mut platform);
        assert_eq!(
            platform
                .effects
                .iter()
                .filter(|effect| **effect == Effect::SaveSettings(final_settings))
                .count(),
            1
        );
    }

    #[test]
    fn a_drag_from_the_loaded_value_saves_the_release_once() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(
            Event::SettingsLoaded(Settings {
                scale_pct: 150,
                ..Default::default()
            }),
            &mut platform,
        );
        platform.effects.clear();

        let dragged = Settings {
            scale_pct: 100,
            ..Default::default()
        };
        app.handle(Event::SettingsPreview(dragged), &mut platform);
        app.handle(Event::SettingsChanged(dragged), &mut platform);

        let saves: Vec<&Effect> = platform
            .effects
            .iter()
            .filter(|effect| matches!(effect, Effect::SaveSettings(_)))
            .collect();
        assert_eq!(saves, vec![&Effect::SaveSettings(dragged)]);
    }

    #[test]
    fn a_hotkey_change_between_drags_moves_the_save_baseline() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::SettingsLoaded(Settings::default()), &mut platform);
        app.handle(Event::Hotkey(Hotkey::ScaleUp), &mut platform);
        platform.effects.clear();

        let dragged = Settings {
            scale_pct: 100,
            ..Default::default()
        };
        app.handle(Event::SettingsPreview(dragged), &mut platform);
        app.handle(Event::SettingsChanged(dragged), &mut platform);

        assert_eq!(
            platform
                .effects
                .iter()
                .filter(|effect| matches!(effect, Effect::SaveSettings(_)))
                .count(),
            1
        );
        assert!(platform.effects.contains(&Effect::SaveSettings(dragged)));
    }

    #[test]
    fn a_failed_save_is_retried_on_the_next_identical_commit() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        let committed = Settings {
            scale_pct: 120,
            ..Default::default()
        };
        app.handle(Event::SettingsChanged(committed), &mut platform);
        app.handle(
            Event::SettingsSaveFailed("Could not save.".to_string()),
            &mut platform,
        );
        platform.effects.clear();

        app.handle(Event::SettingsChanged(committed), &mut platform);
        assert!(platform.effects.contains(&Effect::SaveSettings(committed)));
    }

    #[test]
    fn a_preview_wakes_the_render_thread_without_syncing_the_tray() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::SettingsLoaded(Settings::default()), &mut platform);
        platform.effects.clear();

        app.handle(
            Event::SettingsPreview(Settings {
                scale_pct: 130,
                ..Default::default()
            }),
            &mut platform,
        );

        assert_eq!(app.state().scale_pct, 130);
        assert!(!platform.effects.contains(&Effect::StateChanged));
        assert!(platform.effects.contains(&Effect::PreviewChanged));
    }

    #[test]
    fn a_preview_of_a_new_sound_plays_it() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::SettingsLoaded(Settings::default()), &mut platform);
        platform.effects.clear();

        app.handle(
            Event::SettingsPreview(Settings {
                sound: SoundPreset::from_id("bell").unwrap(),
                ..Default::default()
            }),
            &mut platform,
        );

        assert_eq!(
            platform.effects,
            vec![
                Effect::PreviewClickSound(SoundPreset::from_id("bell").unwrap()),
                Effect::PreviewChanged
            ]
        );
    }

    #[test]
    fn changing_tap_effect_and_intensity_emits_a_live_preview() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::SettingsLoaded(Settings::default()), &mut platform);
        platform.effects.clear();

        app.handle(
            Event::SettingsChanged(Settings {
                tap_effect: TapEffect::WINTER,
                ..Default::default()
            }),
            &mut platform,
        );
        assert!(platform.effects.contains(&Effect::PreviewImpact(
            TapEffect::WINTER,
            ImpactIntensity::MEDIUM
        )));

        // Stepping Impact Intensity to High previews; stepping to Off does not.
        platform.effects.clear();
        app.handle(
            Event::SettingsPreview(Settings {
                tap_effect: TapEffect::WINTER,
                impact_intensity: ImpactIntensity::HIGH,
                ..Default::default()
            }),
            &mut platform,
        );
        assert!(platform.effects.contains(&Effect::PreviewImpact(
            TapEffect::WINTER,
            ImpactIntensity::HIGH
        )));

        platform.effects.clear();
        app.handle(
            Event::SettingsPreview(Settings {
                tap_effect: TapEffect::WINTER,
                impact_intensity: ImpactIntensity::OFF,
                ..Default::default()
            }),
            &mut platform,
        );
        assert!(!platform
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::PreviewImpact(_, _))));
        // Changing Tap Effect while Impact Intensity is Off must not emit a preview Tap.
        platform.effects.clear();
        app.handle(
            Event::SettingsChanged(Settings {
                tap_effect: TapEffect::CONFETTI,
                impact_intensity: ImpactIntensity::OFF,
                ..Default::default()
            }),
            &mut platform,
        );
        assert!(!platform
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::PreviewImpact(_, _))));
    }

    #[test]
    fn committing_volume_previews_the_click_sound_once_when_audible() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::SettingsLoaded(Settings::default()), &mut platform);
        // Even after a failed save invalidates persist_baseline, a drag release still previews.
        app.handle(
            Event::SettingsSaveFailed("disk full".to_string()),
            &mut platform,
        );
        platform.effects.clear();

        // Dragging Volume does not spam audio on every thumb track.
        for volume in [80, 60, 40] {
            app.handle(
                Event::SettingsPreview(Settings {
                    volume,
                    ..Default::default()
                }),
                &mut platform,
            );
        }
        assert!(!platform
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::PreviewClickSound(_))));

        // Releasing the slider plays one preview at the committed volume.
        app.handle(
            Event::SettingsChanged(Settings {
                volume: 40,
                ..Default::default()
            }),
            &mut platform,
        );
        assert_eq!(
            platform
                .effects
                .iter()
                .filter(|effect| matches!(effect, Effect::PreviewClickSound(_)))
                .count(),
            1
        );

        // Committing Volume 0 (Off) stays silent.
        platform.effects.clear();
        app.handle(
            Event::SettingsChanged(Settings {
                volume: 0,
                ..Default::default()
            }),
            &mut platform,
        );
        assert!(!platform
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::PreviewClickSound(_))));
    }

    #[test]
    fn settings_changes_clamp_before_saving_and_dedup() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        let unclamped = Settings {
            scale_pct: 999,
            volume: 200,
            ..Default::default()
        };
        app.handle(Event::SettingsChanged(unclamped), &mut platform);
        let expected = Settings {
            scale_pct: 200,
            volume: 100,
            ..Default::default()
        };
        assert!(platform.effects.contains(&Effect::SaveSettings(expected)));

        platform.effects.clear();
        app.handle(Event::SettingsChanged(unclamped), &mut platform);
        assert!(platform.effects.is_empty());
    }

    #[test]
    fn open_settings_reaches_the_platform() {
        let mut platform = FakePlatform::new(vec![]);
        let mut app = App::new(Arc::new(OverlayState::new()));
        app.handle(Event::OpenSettings, &mut platform);
        assert_eq!(platform.effects, vec![Effect::OpenSettings]);
    }

    #[test]
    fn quit_while_presenting_still_cleans_up() {
        let (app, effects) = run(vec![
            Event::Menu(MenuAction::TogglePresentation),
            Event::Hotkey(Hotkey::Quit),
        ]);
        assert!(app.is_quit());
        assert!(app.state().suppresses_clicks());
        assert!(effects.contains(&Effect::PostQuit));
        assert!(effects.contains(&Effect::StopRenderThread));
        assert!(effects.contains(&Effect::RemoveMouseHook));
        assert!(effects.contains(&Effect::RestoreSystemCursors));
    }
}
