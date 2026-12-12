#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapEffect(u8);

impl Default for TapEffect {
    fn default() -> Self {
        Self::COMIC
    }
}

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

    pub fn as_index(self) -> usize {
        Self::from_index(self.0).0 as usize
    }

    pub fn binding(self) -> &'static TapEffectBinding {
        &TAP_EFFECTS[self.as_index()]
    }
}

/// How busy a burst gets as Combo Heat builds.
#[derive(Clone, Copy, Debug)]
pub struct BurstTuning {
    pub shards_base: usize,
    pub shards_per_heat: f32,
    pub shards_max: usize,
}

pub struct TapEffectBinding {
    pub id: &'static str,
    pub menu_id: &'static str,
    pub label: &'static str,
    pub burst: BurstTuning,
}

pub const TAP_EFFECTS: &[TapEffectBinding] = &[
    TapEffectBinding {
        id: "comic",
        menu_id: "effect-comic",
        label: "Comic",
        burst: BurstTuning {
            shards_base: 3,
            shards_per_heat: 0.45,
            shards_max: 8,
        },
    },
    TapEffectBinding {
        id: "winter",
        menu_id: "effect-winter",
        label: "Winter",
        burst: BurstTuning {
            shards_base: 2,
            shards_per_heat: 0.45,
            shards_max: 6,
        },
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

    #[test]
    fn burst_tuning_is_a_rising_curve() {
        for binding in TAP_EFFECTS {
            let burst = binding.burst;
            assert!(burst.shards_base <= burst.shards_max);
            assert!(burst.shards_per_heat > 0.0);
        }
    }
}
