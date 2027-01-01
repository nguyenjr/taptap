//! The tray icon and its menu: one `MenuBinding` table is the single source
//! for menu ids, labels and `MenuAction`s, and `TrayControls` keeps the check
//! items in sync with Overlay State.

use crate::hand_art::{glove_markup, HandArtParams, HandStyle, HAND_STYLES};
use crate::overlay_state::OverlayStateSnapshot;
use crate::platform::{hotkey_binding, Hotkey, MenuAction};
use crate::settings::{format_hotkey_spec, HotkeyMap, SoundPreset, CLICK_SOUNDS};
use crate::tap_effect::{ImpactIntensity, TapEffect, IMPACT_INTENSITIES, TAP_EFFECTS};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use resvg::usvg::{Options, Resolvers, Tree};
use tiny_skia::{Pixmap, Transform};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuGroup {
    Root,
    HandSize,
    HandStyle,
    TapEffect,
    ImpactIntensity,
    ClickSound,
    Volume,
}

struct MenuBinding {
    id: &'static str,
    label: Option<&'static str>,
    hotkey: Option<Hotkey>,
    action: MenuAction,
    group: MenuGroup,
}

impl MenuBinding {
    fn label(&self) -> String {
        if let Some(hotkey) = self.hotkey {
            return hotkey_binding(hotkey).display_menu_label(HotkeyMap::default());
        }
        match self.action {
            MenuAction::SetHand(style) => style.binding().label.to_string(),
            MenuAction::SetTapEffect(effect) => effect.binding().label.to_string(),
            MenuAction::SetImpactIntensity(intensity) => intensity.binding().menu_label.to_string(),
            MenuAction::SetSound(preset) => preset.binding().label.to_string(),
            _ => self.label.expect("menu item has a label").to_string(),
        }
    }
}

#[cfg(test)]
pub(crate) fn menu_labels() -> Vec<String> {
    menu_bindings()
        .into_iter()
        .map(|binding| binding.label())
        .collect()
}

fn menu_bindings() -> Vec<MenuBinding> {
    let mut bindings = vec![
        MenuBinding {
            id: "active",
            label: None,
            hotkey: Some(Hotkey::ToggleActive),
            action: MenuAction::ToggleActive,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "presentation",
            label: None,
            hotkey: Some(Hotkey::TogglePresentation),
            action: MenuAction::TogglePresentation,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "show-hand",
            label: None,
            hotkey: Some(Hotkey::ToggleHand),
            action: MenuAction::ToggleHand,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "size-up",
            label: None,
            hotkey: Some(Hotkey::ScaleUp),
            action: MenuAction::ScaleUp,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "size-down",
            label: None,
            hotkey: Some(Hotkey::ScaleDown),
            action: MenuAction::ScaleDown,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "settings",
            label: Some("Settings…"),
            hotkey: None,
            action: MenuAction::OpenSettings,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "quit",
            label: None,
            hotkey: Some(Hotkey::Quit),
            action: MenuAction::Quit,
            group: MenuGroup::Root,
        },
        MenuBinding {
            id: "scale-75",
            label: Some("Small (75%)"),
            hotkey: None,
            action: MenuAction::SetScale(75),
            group: MenuGroup::HandSize,
        },
        MenuBinding {
            id: "scale-100",
            label: Some("Medium (100% - Default)"),
            hotkey: None,
            action: MenuAction::SetScale(100),
            group: MenuGroup::HandSize,
        },
        MenuBinding {
            id: "scale-135",
            label: Some("Large (135%)"),
            hotkey: None,
            action: MenuAction::SetScale(135),
            group: MenuGroup::HandSize,
        },
        MenuBinding {
            id: "scale-175",
            label: Some("Extra Large (175%)"),
            hotkey: None,
            action: MenuAction::SetScale(175),
            group: MenuGroup::HandSize,
        },
        MenuBinding {
            id: "volume-0",
            label: Some("Off"),
            hotkey: None,
            action: MenuAction::SetVolume(0),
            group: MenuGroup::Volume,
        },
        MenuBinding {
            id: "volume-25",
            label: Some("Quiet (25%)"),
            hotkey: None,
            action: MenuAction::SetVolume(25),
            group: MenuGroup::Volume,
        },
        MenuBinding {
            id: "volume-50",
            label: Some("50%"),
            hotkey: None,
            action: MenuAction::SetVolume(50),
            group: MenuGroup::Volume,
        },
        MenuBinding {
            id: "volume-75",
            label: Some("75%"),
            hotkey: None,
            action: MenuAction::SetVolume(75),
            group: MenuGroup::Volume,
        },
        MenuBinding {
            id: "volume-100",
            label: Some("100% (Default)"),
            hotkey: None,
            action: MenuAction::SetVolume(100),
            group: MenuGroup::Volume,
        },
    ];

    for (index, style) in HAND_STYLES.iter().enumerate() {
        let hand = HandStyle::from_index(index as u8);
        bindings.push(MenuBinding {
            id: style.menu_id,
            label: None,
            hotkey: None,
            action: MenuAction::SetHand(hand),
            group: MenuGroup::HandStyle,
        });
    }

    for (index, effect) in TAP_EFFECTS.iter().enumerate() {
        let tap_effect = TapEffect::from_index(index as u8);
        bindings.push(MenuBinding {
            id: effect.menu_id,
            label: None,
            hotkey: None,
            action: MenuAction::SetTapEffect(tap_effect),
            group: MenuGroup::TapEffect,
        });
    }

    for (index, intensity) in IMPACT_INTENSITIES.iter().enumerate() {
        let level = ImpactIntensity::from_index(index as u8);
        bindings.push(MenuBinding {
            id: intensity.menu_id,
            label: None,
            hotkey: None,
            action: MenuAction::SetImpactIntensity(level),
            group: MenuGroup::ImpactIntensity,
        });
    }

    for (index, sound) in CLICK_SOUNDS.iter().enumerate() {
        let preset = SoundPreset::from_index(index).expect("menu row comes from the registry");
        bindings.push(MenuBinding {
            id: sound.menu_id,
            label: None,
            hotkey: None,
            action: MenuAction::SetSound(preset),
            group: MenuGroup::ClickSound,
        });
    }
    bindings
}

/// Whether a menu row starts checked, given the Overlay State it is built from.
/// Active and Presentation are Overlay State flags, not Settings fields.
fn initially_checked(action: MenuAction, state: OverlayStateSnapshot) -> bool {
    match action {
        MenuAction::ToggleActive => state.active,
        MenuAction::TogglePresentation => state.presentation,
        MenuAction::ToggleHand => state.show_hand,
        MenuAction::SetScale(pct) => pct == state.scale_pct,
        MenuAction::SetHand(style) => style == state.hand_style,
        MenuAction::SetTapEffect(effect) => effect == state.tap_effect,
        MenuAction::SetImpactIntensity(intensity) => intensity == state.impact_intensity,
        MenuAction::SetSound(preset) => preset == state.sound,
        MenuAction::SetVolume(volume) => volume == state.volume,
        MenuAction::ScaleUp
        | MenuAction::ScaleDown
        | MenuAction::OpenSettings
        | MenuAction::Quit => false,
    }
}

fn find_binding(bindings: &[MenuBinding], action: MenuAction) -> &MenuBinding {
    bindings
        .iter()
        .find(|binding| binding.action == action)
        .expect("every menu action has a binding")
}

#[cfg(test)]
fn menu_binding(action: MenuAction) -> MenuBinding {
    menu_bindings()
        .into_iter()
        .find(|binding| binding.action == action)
        .expect("every menu action has a binding")
}

fn check_item(binding: &MenuBinding) -> CheckMenuItem {
    CheckMenuItem::with_id(
        MenuId::new(binding.id),
        binding.label(),
        true,
        initially_checked(binding.action, OverlayStateSnapshot::default()),
        None,
    )
}

fn plain_item(binding: &MenuBinding) -> MenuItem {
    MenuItem::with_id(MenuId::new(binding.id), binding.label(), true, None)
}

#[derive(Clone)]
enum TrayHotkeyItem {
    Check(CheckMenuItem),
    Plain(MenuItem),
}

impl TrayHotkeyItem {
    fn set_text(&self, text: String) {
        match self {
            Self::Check(item) => item.set_text(text),
            Self::Plain(item) => item.set_text(text),
        }
    }
}

/// Formats the tray icon hover tooltip from the current Overlay State.
/// Kept well under Windows's 128 UTF-16 unit tooltip ceiling.
pub(crate) fn format_tray_tooltip(snapshot: OverlayStateSnapshot) -> String {
    if !snapshot.active {
        let hotkey = format_hotkey_spec(snapshot.hotkeys.spec(Hotkey::ToggleActive));
        return format!("TapTap \u{2014} Inactive ({hotkey})");
    }
    let hand = if snapshot.show_hand {
        format!(
            "{} ({}%)",
            snapshot.hand_style.binding().label,
            snapshot.scale_pct
        )
    } else {
        "Show Hand Off".to_string()
    };
    let volume = if snapshot.volume == 0 {
        "Off".to_string()
    } else {
        format!("{}%", snapshot.volume)
    };
    let detail = format!(
        "{hand} \u{00B7} {} \u{00B7} Volume {volume}",
        snapshot.tap_effect.binding().label
    );
    if snapshot.presentation {
        let hotkey = format_hotkey_spec(snapshot.hotkeys.spec(Hotkey::TogglePresentation));
        return format!("TapTap \u{2014} Presentation Mode ({hotkey} to exit) \u{00B7} {detail}");
    }
    format!("TapTap \u{2014} Active \u{00B7} {detail}")
}

/// Whether a tray icon mouse event should open the Settings window directly.
pub(crate) fn tray_icon_opens_settings(event: &TrayIconEvent) -> bool {
    matches!(
        event,
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
    )
}

pub(crate) struct TrayControls {
    /// Kept alive for the tray icon's lifetime; dropping it removes the icon.
    tray: tray_icon::TrayIcon,
    item_active: CheckMenuItem,
    item_pres: CheckMenuItem,
    item_show_hand: CheckMenuItem,
    hotkey_items: Vec<(Hotkey, TrayHotkeyItem)>,
    size_items: Vec<(u32, CheckMenuItem)>,
    hand_items: Vec<(HandStyle, CheckMenuItem)>,
    effect_items: Vec<(TapEffect, CheckMenuItem)>,
    intensity_items: Vec<(ImpactIntensity, CheckMenuItem)>,
    sound_items: Vec<(SoundPreset, CheckMenuItem)>,
    volume_items: Vec<(u8, CheckMenuItem)>,
}

impl TrayControls {
    pub(crate) fn sync_all(&self, snapshot: OverlayStateSnapshot) {
        self.item_active.set_checked(snapshot.active);
        self.item_pres.set_checked(snapshot.presentation);
        self.item_show_hand.set_checked(snapshot.show_hand);
        for (pct, item) in &self.size_items {
            item.set_checked(*pct == snapshot.scale_pct);
        }
        for (style, item) in &self.hand_items {
            item.set_checked(*style == snapshot.hand_style);
        }
        for (effect, item) in &self.effect_items {
            item.set_checked(*effect == snapshot.tap_effect);
        }
        for (intensity, item) in &self.intensity_items {
            item.set_checked(*intensity == snapshot.impact_intensity);
        }
        for (preset, item) in &self.sound_items {
            item.set_checked(*preset == snapshot.sound);
        }
        for (level, item) in &self.volume_items {
            item.set_checked(*level == snapshot.volume);
        }
        for (hotkey, item) in &self.hotkey_items {
            item.set_text(hotkey_binding(*hotkey).display_menu_label(snapshot.hotkeys));
        }
        let _ = self.tray.set_tooltip(Some(format_tray_tooltip(snapshot)));
    }
}

pub(crate) fn create_tray_icon() -> TrayControls {
    let menu = Menu::new();
    let bindings = menu_bindings();
    let item_active = check_item(find_binding(&bindings, MenuAction::ToggleActive));
    let item_pres = check_item(find_binding(&bindings, MenuAction::TogglePresentation));
    let item_show_hand = check_item(find_binding(&bindings, MenuAction::ToggleHand));
    let _ = menu.append(&item_active);
    let _ = menu.append(&item_pres);
    let _ = menu.append(&item_show_hand);
    let _ = menu.append(&PredefinedMenuItem::separator());

    let size_submenu = Submenu::new("Hand Size", true);
    let size_items: Vec<(u32, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::HandSize)
        .filter_map(|binding| match binding.action {
            MenuAction::SetScale(pct) => Some((pct, check_item(binding))),
            _ => None,
        })
        .collect();
    for (_, item) in &size_items {
        let _ = size_submenu.append(item);
    }
    let _ = size_submenu.append(&PredefinedMenuItem::separator());
    let item_size_up = plain_item(find_binding(&bindings, MenuAction::ScaleUp));
    let item_size_down = plain_item(find_binding(&bindings, MenuAction::ScaleDown));
    let _ = size_submenu.append(&item_size_up);
    let _ = size_submenu.append(&item_size_down);

    let hand_submenu = Submenu::new("Hand Style", true);
    let hand_items: Vec<(HandStyle, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::HandStyle)
        .filter_map(|binding| match binding.action {
            MenuAction::SetHand(style) => Some((style, check_item(binding))),
            _ => None,
        })
        .collect();
    for (_, item) in &hand_items {
        let _ = hand_submenu.append(item);
    }

    let effect_submenu = Submenu::new("Tap Effect", true);
    let effect_items: Vec<(TapEffect, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::TapEffect)
        .filter_map(|binding| match binding.action {
            MenuAction::SetTapEffect(effect) => Some((effect, check_item(binding))),
            _ => None,
        })
        .collect();
    for (_, item) in &effect_items {
        let _ = effect_submenu.append(item);
    }
    let _ = effect_submenu.append(&PredefinedMenuItem::separator());
    let intensity_items: Vec<(ImpactIntensity, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::ImpactIntensity)
        .filter_map(|binding| match binding.action {
            MenuAction::SetImpactIntensity(level) => Some((level, check_item(binding))),
            _ => None,
        })
        .collect();
    for (_, item) in &intensity_items {
        let _ = effect_submenu.append(item);
    }

    let sound_submenu = Submenu::new("Click Sound", true);
    let sound_items: Vec<(SoundPreset, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::ClickSound)
        .filter_map(|binding| match binding.action {
            MenuAction::SetSound(preset) => Some((preset, check_item(binding))),
            _ => None,
        })
        .collect();
    for (_, item) in &sound_items {
        let _ = sound_submenu.append(item);
    }

    let volume_submenu = Submenu::new("Volume", true);
    let volume_items: Vec<(u8, CheckMenuItem)> = bindings
        .iter()
        .filter(|binding| binding.group == MenuGroup::Volume)
        .filter_map(|binding| match binding.action {
            MenuAction::SetVolume(level) => Some((level, check_item(binding))),
            _ => None,
        })
        .collect();
    for (_, item) in &volume_items {
        let _ = volume_submenu.append(item);
    }

    let item_settings = plain_item(find_binding(&bindings, MenuAction::OpenSettings));
    let item_quit = plain_item(find_binding(&bindings, MenuAction::Quit));
    let hotkey_items = vec![
        (
            Hotkey::ToggleActive,
            TrayHotkeyItem::Check(item_active.clone()),
        ),
        (
            Hotkey::TogglePresentation,
            TrayHotkeyItem::Check(item_pres.clone()),
        ),
        (
            Hotkey::ToggleHand,
            TrayHotkeyItem::Check(item_show_hand.clone()),
        ),
        (Hotkey::ScaleUp, TrayHotkeyItem::Plain(item_size_up.clone())),
        (
            Hotkey::ScaleDown,
            TrayHotkeyItem::Plain(item_size_down.clone()),
        ),
        (Hotkey::Quit, TrayHotkeyItem::Plain(item_quit.clone())),
    ];

    let _ = menu.append(&size_submenu);
    let _ = menu.append(&hand_submenu);
    let _ = menu.append(&effect_submenu);
    let _ = menu.append(&sound_submenu);
    let _ = menu.append(&volume_submenu);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&item_settings);
    let _ = menu.append(&item_quit);

    let icon_svg = format!(
        r##"
<svg xmlns="http://www.w3.org/2000/svg" viewBox="20 6 182 182" width="32" height="32">
  {}
</svg>
"##,
        glove_markup(HandArtParams::new(10.0, 7.0, 7.0))
    );
    let tree = Tree::from_str(&icon_svg, &Options::default(), &Resolvers::default())
        .expect("Valid tray icon SVG");
    let mut pixmap = Pixmap::new(32, 32).expect("Failed to allocate tray icon pixmap");
    resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
    let icon = Icon::from_rgba(pixmap.data().to_vec(), 32, 32).expect("Failed to build tray icon");

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(format_tray_tooltip(OverlayStateSnapshot::default()))
        .with_icon(icon)
        .build()
        .unwrap();

    TrayControls {
        tray,
        item_active,
        item_pres,
        item_show_hand,
        hotkey_items,
        size_items,
        hand_items,
        effect_items,
        intensity_items,
        sound_items,
        volume_items,
    }
}

pub(crate) fn menu_action(event: &MenuEvent) -> Option<MenuAction> {
    menu_bindings()
        .iter()
        .find(|binding| event.id == binding.id)
        .map(|binding| binding.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{Event, Platform};
    use crate::settings::Settings;
    use crate::{
        init_preferred_app_mode, wnd_proc, OverlayState, Win32Platform, HINSTANCE, HWND, POINT,
    };
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;
    use windows::core::w;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::Foundation::WPARAM;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, FindWindowW, PeekMessageW, PostMessageW,
        PostThreadMessageW, RegisterClassExW, TranslateMessage, MSG, PM_REMOVE, WM_COMMAND,
        WM_QUIT, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };

    #[test]
    fn the_settings_row_is_labelled_with_an_ellipsis() {
        assert_eq!(
            menu_binding(MenuAction::OpenSettings).label(),
            "Settings\u{2026}"
        );
    }

    #[test]
    fn every_hand_style_has_a_menu_binding() {
        let bindings = menu_bindings();
        for (index, style) in HAND_STYLES.iter().enumerate() {
            let action = MenuAction::SetHand(HandStyle::from_index(index as u8));
            assert!(bindings.iter().any(|binding| {
                binding.group == MenuGroup::HandStyle
                    && binding.action == action
                    && binding.id == style.menu_id
                    && binding.label() == style.label
            }));
        }
    }

    #[test]
    fn every_tap_effect_has_a_menu_binding() {
        let bindings = menu_bindings();
        for (index, effect) in TAP_EFFECTS.iter().enumerate() {
            let action = MenuAction::SetTapEffect(TapEffect::from_index(index as u8));
            assert!(bindings.iter().any(|binding| {
                binding.group == MenuGroup::TapEffect
                    && binding.action == action
                    && binding.id == effect.menu_id
                    && binding.label() == effect.label
            }));
        }
    }

    #[test]
    fn every_sound_has_a_menu_binding() {
        let bindings = menu_bindings();
        for (index, sound) in CLICK_SOUNDS.iter().enumerate() {
            let action = MenuAction::SetSound(SoundPreset::from_index(index).unwrap());
            assert!(bindings.iter().any(|binding| {
                binding.group == MenuGroup::ClickSound
                    && binding.action == action
                    && binding.id == sound.menu_id
                    && binding.label() == sound.label
            }));
        }
    }

    #[test]
    fn menu_checks_follow_the_state_they_are_built_from() {
        let custom = OverlayStateSnapshot {
            presentation: true,
            scale_pct: 135,
            hand_style: HandStyle::GINGERBREAD,
            tap_effect: TapEffect::WINTER,
            sound: SoundPreset::from_id("bell").unwrap(),
            volume: 25,
            ..Default::default()
        };
        assert!(initially_checked(MenuAction::SetScale(135), custom));
        assert!(!initially_checked(MenuAction::SetScale(100), custom));
        assert!(initially_checked(
            MenuAction::SetHand(HandStyle::GINGERBREAD),
            custom
        ));
        assert!(!initially_checked(
            MenuAction::SetHand(HandStyle::from_index(0)),
            custom
        ));
        assert!(initially_checked(
            MenuAction::SetTapEffect(TapEffect::WINTER),
            custom
        ));
        assert!(!initially_checked(
            MenuAction::SetTapEffect(TapEffect::COMIC),
            custom
        ));
        assert!(initially_checked(
            MenuAction::SetSound(SoundPreset::from_id("bell").unwrap()),
            custom
        ));
        assert!(!initially_checked(
            MenuAction::SetSound(SoundPreset::from_id("wood").unwrap()),
            custom
        ));
        assert!(initially_checked(MenuAction::SetVolume(25), custom));
        assert!(!initially_checked(MenuAction::SetVolume(100), custom));
        assert!(initially_checked(MenuAction::ToggleActive, custom));
        assert!(initially_checked(MenuAction::TogglePresentation, custom));
        assert!(initially_checked(MenuAction::ToggleHand, custom));
        assert!(!initially_checked(
            MenuAction::ToggleHand,
            OverlayStateSnapshot {
                show_hand: false,
                ..custom
            }
        ));
        assert!(!initially_checked(MenuAction::ScaleUp, custom));
        assert!(!initially_checked(MenuAction::OpenSettings, custom));
        assert!(!initially_checked(MenuAction::Quit, custom));
    }

    #[test]
    fn the_default_choices_are_the_checked_rows() {
        let state = OverlayStateSnapshot::default();
        let checked: Vec<&str> = menu_bindings()
            .iter()
            .filter(|binding| initially_checked(binding.action, state))
            .map(|binding| binding.id)
            .collect();
        // Derived from the defaults themselves, so changing one cannot drift
        // away from this expectation.
        let defaults = Settings::default();
        let expected = vec![
            "active",
            "show-hand",
            menu_bindings()
                .iter()
                .find(|binding| binding.action == MenuAction::SetScale(defaults.scale_pct))
                .map(|binding| binding.id)
                .expect("the default Hand Size has a menu row"),
            menu_bindings()
                .iter()
                .find(|binding| binding.action == MenuAction::SetVolume(defaults.volume))
                .map(|binding| binding.id)
                .expect("the default Volume has a menu row"),
            menu_bindings()
                .iter()
                .find(|binding| binding.action == MenuAction::SetHand(defaults.hand_style))
                .map(|binding| binding.id)
                .expect("the default Hand Style has a menu row"),
            menu_bindings()
                .iter()
                .find(|binding| binding.action == MenuAction::SetTapEffect(defaults.tap_effect))
                .map(|binding| binding.id)
                .expect("the default Tap Effect has a menu row"),
            menu_bindings()
                .iter()
                .find(|binding| {
                    binding.action == MenuAction::SetImpactIntensity(defaults.impact_intensity)
                })
                .map(|binding| binding.id)
                .expect("the default Impact Intensity has a menu row"),
            menu_bindings()
                .iter()
                .find(|binding| binding.action == MenuAction::SetSound(defaults.sound))
                .map(|binding| binding.id)
                .expect("the default Click Sound has a menu row"),
        ];
        assert_eq!(checked, expected);
    }

    #[test]
    fn menu_bindings_map_every_item_to_an_action() {
        for binding in menu_bindings() {
            let event = MenuEvent {
                id: MenuId::new(binding.id),
            };
            assert_eq!(menu_action(&event), Some(binding.action));
        }
    }

    #[test]
    fn tray_tooltip_summarizes_active_inactive_and_presentation_states() {
        let active = format_tray_tooltip(OverlayStateSnapshot::default());
        assert_eq!(
            active,
            "TapTap \u{2014} Active \u{00B7} Classic (100%) \u{00B7} Comic \u{00B7} Volume 100%"
        );

        let muted_no_hand = format_tray_tooltip(OverlayStateSnapshot {
            show_hand: false,
            volume: 0,
            ..Default::default()
        });
        assert!(muted_no_hand.contains("Show Hand Off"), "{muted_no_hand}");
        assert!(muted_no_hand.contains("Volume Off"), "{muted_no_hand}");

        let inactive = format_tray_tooltip(OverlayStateSnapshot {
            active: false,
            ..Default::default()
        });
        assert_eq!(inactive, "TapTap \u{2014} Inactive (Ctrl+Shift+M)");

        let presenting = format_tray_tooltip(OverlayStateSnapshot {
            presentation: true,
            ..Default::default()
        });
        assert_eq!(
            presenting,
            "TapTap \u{2014} Presentation Mode (Ctrl+Shift+P to exit) \u{00B7} Classic (100%) \u{00B7} Comic \u{00B7} Volume 100%"
        );

        // Even the longest combination (including Presentation Mode) must fit within
        // Windows's 128 UTF-16 unit tooltip ceiling.
        for presentation in [false, true] {
            for style_idx in 0..HAND_STYLES.len() {
                for effect_idx in 0..TAP_EFFECTS.len() {
                    let tip = format_tray_tooltip(OverlayStateSnapshot {
                        presentation,
                        hand_style: HandStyle::from_index(style_idx as u8),
                        scale_pct: 200,
                        tap_effect: TapEffect::from_index(effect_idx as u8),
                        volume: 100,
                        ..Default::default()
                    });
                    assert!(
                        tip.encode_utf16().count() < 128,
                        "tooltip '{tip}' exceeds 128 UTF-16 units"
                    );
                }
            }
        }
    }

    #[test]
    fn tray_icon_left_click_up_opens_settings_and_other_clicks_do_not() {
        let click = |button, button_state| TrayIconEvent::Click {
            id: tray_icon::TrayIconId::new("taptap"),
            position: tray_icon::dpi::PhysicalPosition::new(0.0, 0.0),
            rect: tray_icon::Rect::default(),
            button,
            button_state,
            activation_token: None,
        };
        assert!(tray_icon_opens_settings(&click(
            MouseButton::Left,
            MouseButtonState::Up
        )));
        assert!(!tray_icon_opens_settings(&click(
            MouseButton::Left,
            MouseButtonState::Down
        )));
        assert!(!tray_icon_opens_settings(&click(
            MouseButton::Right,
            MouseButtonState::Up
        )));
        assert!(!tray_icon_opens_settings(&click(
            MouseButton::Middle,
            MouseButtonState::Up
        )));
    }

    fn test_window() -> HWND {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            let class_name = w!("TapTapMessageLoopTestClass");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name,
                w!("test"),
                WS_OVERLAPPED,
                0,
                0,
                10,
                10,
                None,
                None,
                instance,
                None,
            )
            .unwrap()
        }
    }

    fn tray_window() -> HWND {
        unsafe { FindWindowW(w!("tray_icon_app"), None).expect("tray window") }
    }

    fn drain_messages() {
        loop {
            let mut msg = MSG::default();
            unsafe {
                if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).0 == 0 {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn quit_command_id(hwnd: HWND) -> u32 {
        let quit_id = menu_binding(MenuAction::Quit).id;
        for id in 1000..1200u32 {
            unsafe {
                let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(id as usize), LPARAM(0));
            }
            drain_messages();
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == quit_id {
                    return id;
                }
            }
        }
        panic!("quit menu command id not found");
    }

    #[test]
    fn menu_quit_event_is_delivered_on_the_first_message() {
        let hwnd = test_window();
        init_preferred_app_mode();
        let controls = create_tray_icon();
        let tray_hwnd = tray_window();
        let quit_id = quit_command_id(tray_hwnd);
        let mut platform = Win32Platform::new(
            hwnd,
            controls,
            POINT { x: 500, y: 500 },
            Arc::new(OverlayState::new()),
            None,
            Vec::new(),
            None,
        );

        let thread_id = unsafe { GetCurrentThreadId() };
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            unsafe {
                let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        });

        unsafe {
            let _ = PostMessageW(tray_hwnd, WM_COMMAND, WPARAM(quit_id as usize), LPARAM(0));
        }

        let event = platform.next_event();
        assert!(
            matches!(event, Some(Event::Menu(MenuAction::Quit))),
            "got {event:?}"
        );
    }
}
