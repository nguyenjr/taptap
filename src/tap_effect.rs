#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TapEffect(u8);

impl TapEffect {
    pub const COMIC: Self = Self(0);
    pub const WINTER: Self = Self(1);

    pub fn from_index(index: u8) -> Self {
        if (index as usize) < TAP_EFFECTS.len() {
            Self(index)
        } else {
            Self::default()
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        TAP_EFFECTS
            .iter()
            .position(|binding| binding.id == id)
            .map(|index| Self(index as u8))
    }

    pub fn as_u8(self) -> u8 {
        Self::from_index(self.0).0
    }

    pub fn as_index(self) -> usize {
        self.as_u8() as usize
    }

    pub fn binding(self) -> &'static TapEffectBinding {
        &TAP_EFFECTS[self.as_index()]
    }
}

pub struct TapEffectBinding {
    pub id: &'static str,
    pub menu_id: &'static str,
    pub label: &'static str,
}

pub const TAP_EFFECTS: &[TapEffectBinding] = &[
    TapEffectBinding {
        id: "comic",
        menu_id: "effect-comic",
        label: "Comic",
    },
    TapEffectBinding {
        id: "winter",
        menu_id: "effect-winter",
        label: "Winter",
    },
];

#[cfg(test)]
mod tests {
    use super::{TapEffect, TAP_EFFECTS};

    #[test]
    fn registry_ids_are_unique_and_append_only() {
        let ids: Vec<&str> = TAP_EFFECTS.iter().map(|binding| binding.id).collect();
        assert_eq!(ids, vec!["comic", "winter"]);
        assert_eq!(TapEffect::from_id("winter"), Some(TapEffect::WINTER));
        assert_eq!(TapEffect::from_id("unknown"), None);
        assert_eq!(TapEffect::from_index(9), TapEffect::default());
    }

    #[test]
    fn menu_ids_are_unique() {
        let mut menu_ids: Vec<&str> = TAP_EFFECTS.iter().map(|binding| binding.menu_id).collect();
        menu_ids.sort_unstable();
        menu_ids.dedup();
        assert_eq!(menu_ids.len(), TAP_EFFECTS.len());
    }
}
