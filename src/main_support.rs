//! Helpers main.rs owns and the focused modules borrow: text to wide strings
//! for the Win32 API and the warnings that name a derived hotkey label.

use crate::platform::Hotkey;
use crate::settings::{format_hotkey_spec, HotkeyMap};
use crate::tray::hotkey_binding;

pub(crate) fn wide_text(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn fill_hotkey_template(template: &str, map: HotkeyMap, hotkey: Hotkey) -> String {
    template.replacen("{}", &format_hotkey_spec(map.spec(hotkey)), 1)
}

pub(crate) fn conflict_warning_text(map: HotkeyMap, other: Hotkey) -> String {
    let label = hotkey_binding(other).display_label(map);
    format!("Already assigned to {label}. Choose another combination.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_text_is_nul_terminated_utf16() {
        assert_eq!(wide_text("A·"), [0x41, 0xB7, 0]);
        assert_eq!(wide_text(""), [0]);
    }

    #[test]
    fn conflict_warning_uses_the_derived_hotkey_label() {
        let map = HotkeyMap::default();
        let text = conflict_warning_text(map, Hotkey::ToggleActive);
        let label = hotkey_binding(Hotkey::ToggleActive).display_label(map);
        assert_eq!(
            text,
            format!("Already assigned to {label}. Choose another combination.")
        );
        assert!(!text.contains("{}"));
        assert!(text.contains(&format_hotkey_spec(map.spec(Hotkey::ToggleActive))));
    }
}
