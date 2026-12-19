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
    pub const CONFETTI: Self = Self(2);
    pub const SAKURA: Self = Self(3);
    pub const RIPPLE: Self = Self(4);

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
    TapEffectBinding {
        id: "confetti",
        menu_id: "effect-confetti",
        label: "Confetti",
        burst: BurstTuning {
            shards_base: 6,
            shards_per_heat: 0.7,
            shards_max: 14,
        },
    },
    TapEffectBinding {
        id: "sakura",
        menu_id: "effect-sakura",
        label: "Sakura",
        burst: BurstTuning {
            shards_base: 4,
            shards_per_heat: 0.6,
            shards_max: 11,
        },
    },
    TapEffectBinding {
        id: "ripple",
        menu_id: "effect-ripple",
        label: "Ripple",
        burst: BurstTuning {
            shards_base: 2,
            shards_per_heat: 0.35,
            shards_max: 5,
        },
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImpactIntensity(u8);

impl Default for ImpactIntensity {
    fn default() -> Self {
        Self::MEDIUM
    }
}

impl ImpactIntensity {
    pub const OFF: Self = Self(0);
    #[cfg(test)]
    pub const LOW: Self = Self(1);
    pub const MEDIUM: Self = Self(2);
    #[cfg(test)]
    pub const HIGH: Self = Self(3);

    pub fn from_index(index: u8) -> Self {
        if (index as usize) < IMPACT_INTENSITIES.len() {
            Self(index)
        } else {
            Self::default()
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        IMPACT_INTENSITIES
            .iter()
            .position(|binding| binding.id == id)
            .map(|index| Self(index as u8))
    }

    pub fn as_index(self) -> usize {
        Self::from_index(self.0).0 as usize
    }

    pub fn binding(self) -> &'static ImpactIntensityBinding {
        &IMPACT_INTENSITIES[self.as_index()]
    }
}

/// How strongly Impact Intensity scales a burst relative to Medium (1.0).
#[derive(Clone, Copy, Debug)]
pub struct IntensityTuning {
    pub shard_mult: f32,
    pub scale_mult: f32,
    pub duration_mult: f32,
}

pub struct ImpactIntensityBinding {
    pub id: &'static str,
    pub menu_id: &'static str,
    pub label: &'static str,
    pub menu_label: &'static str,
    pub tuning: IntensityTuning,
}

pub const IMPACT_INTENSITIES: &[ImpactIntensityBinding] = &[
    ImpactIntensityBinding {
        id: "off",
        menu_id: "intensity-off",
        label: "Off",
        menu_label: "Off",
        tuning: IntensityTuning {
            shard_mult: 0.0,
            scale_mult: 0.0,
            duration_mult: 0.0,
        },
    },
    ImpactIntensityBinding {
        id: "low",
        menu_id: "intensity-low",
        label: "Low",
        menu_label: "Low",
        tuning: IntensityTuning {
            shard_mult: 0.6,
            scale_mult: 0.75,
            duration_mult: 0.85,
        },
    },
    ImpactIntensityBinding {
        id: "medium",
        menu_id: "intensity-medium",
        label: "Medium",
        menu_label: "Medium (Default)",
        tuning: IntensityTuning {
            shard_mult: 1.0,
            scale_mult: 1.0,
            duration_mult: 1.0,
        },
    },
    ImpactIntensityBinding {
        id: "high",
        menu_id: "intensity-high",
        label: "High",
        menu_label: "High",
        tuning: IntensityTuning {
            shard_mult: 1.5,
            scale_mult: 1.25,
            duration_mult: 1.15,
        },
    },
];

#[cfg(test)]
mod tests {
    use super::{ImpactIntensity, TapEffect, IMPACT_INTENSITIES, TAP_EFFECTS};

    #[test]
    fn registry_ids_are_unique_and_append_only() {
        let ids: Vec<&str> = TAP_EFFECTS.iter().map(|binding| binding.id).collect();
        assert_eq!(ids, vec!["comic", "winter", "confetti", "sakura", "ripple"]);
        assert_eq!(TapEffect::from_id("winter"), Some(TapEffect::WINTER));
        assert_eq!(TapEffect::from_id("confetti"), Some(TapEffect::CONFETTI));
        assert_eq!(TapEffect::from_id("sakura"), Some(TapEffect::SAKURA));
        assert_eq!(TapEffect::from_id("ripple"), Some(TapEffect::RIPPLE));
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

    #[test]
    fn impact_intensity_registry_is_ordered_and_defaults_to_medium() {
        let ids: Vec<&str> = IMPACT_INTENSITIES
            .iter()
            .map(|binding| binding.id)
            .collect();
        assert_eq!(ids, vec!["off", "low", "medium", "high"]);
        assert_eq!(ImpactIntensity::default(), ImpactIntensity::MEDIUM);
        assert_eq!(ImpactIntensity::from_id("low"), Some(ImpactIntensity::LOW));
        assert_eq!(ImpactIntensity::from_id("unknown"), None);
        assert_eq!(ImpactIntensity::from_index(9), ImpactIntensity::MEDIUM);
        assert_eq!(ImpactIntensity::MEDIUM.binding().tuning.shard_mult, 1.0);
        assert_eq!(ImpactIntensity::MEDIUM.binding().tuning.scale_mult, 1.0);
        assert_eq!(ImpactIntensity::MEDIUM.binding().tuning.duration_mult, 1.0);
        assert_eq!(ImpactIntensity::OFF.binding().tuning.shard_mult, 0.0);
    }
}
