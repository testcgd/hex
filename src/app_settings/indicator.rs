//! Dictation HUD preferences shared by the native indicator and live text.
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

use super::AppSettings;

/// Where the recording HUD appears while dictating.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum IndicatorPosition {
    #[default]
    Top = 0,
    Bottom = 1,
    Hidden = 2,
}

#[cfg(test)]
impl IndicatorPosition {
    pub const ALL: [Self; 3] = [Self::Top, Self::Bottom, Self::Hidden];
}

static POSITION: AtomicU8 = AtomicU8::new(IndicatorPosition::Top as u8);

/// Where the recording HUD appears, as last saved.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn indicator_position() -> IndicatorPosition {
    match POSITION.load(Ordering::Relaxed) {
        1 => IndicatorPosition::Bottom,
        2 => IndicatorPosition::Hidden,
        _ => IndicatorPosition::Top,
    }
}

/// The caption and the recording indicator share one size preference.
#[cfg(all(target_os = "windows", hex_qwen_preview))]
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum IndicatorSize {
    Small,
    #[default]
    Standard,
    Large,
    ExtraLarge,
}

#[cfg(all(target_os = "windows", hex_qwen_preview))]
impl IndicatorSize {
    pub const ALL: [Self; 4] = [Self::Small, Self::Standard, Self::Large, Self::ExtraLarge];

    /// Grow the meter more gently than the caption so it stays unobtrusive.
    pub const fn hud_scale(self) -> f32 {
        match self {
            Self::Small => 0.85,
            Self::Standard => 1.0,
            Self::Large => 1.15,
            Self::ExtraLarge => 1.30,
        }
    }
}

#[cfg(all(target_os = "windows", hex_qwen_preview))]
static SIZE: AtomicU8 = AtomicU8::new(IndicatorSize::Standard as u8);

#[cfg(all(target_os = "windows", hex_qwen_preview))]
pub fn indicator_size() -> IndicatorSize {
    IndicatorSize::ALL[SIZE.load(Ordering::Relaxed) as usize]
}

impl AppSettings {
    pub(crate) fn apply_indicator(&self) {
        POSITION.store(self.indicator_position as u8, Ordering::Relaxed);
        #[cfg(all(target_os = "windows", hex_qwen_preview))]
        SIZE.store(self.indicator_size as u8, Ordering::Relaxed);
    }
}

#[cfg(all(test, target_os = "windows", hex_qwen_preview))]
mod tests {
    use super::*;

    #[test]
    fn existing_position_survives_upgrade_and_sizes_round_trip() {
        for position in IndicatorPosition::ALL {
            let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
                "indicator_position": position
            }))
            .unwrap();
            assert_eq!(settings.indicator_position, position);
            assert_eq!(settings.indicator_size, IndicatorSize::Standard);
            assert_eq!(settings.indicator_size.hud_scale(), 1.0);
            for (index, size) in IndicatorSize::ALL.into_iter().enumerate() {
                assert_eq!(index, size as usize);
                settings.indicator_size = size;
                let saved = serde_json::to_value(&settings).unwrap();
                let restored: AppSettings = serde_json::from_value(saved).unwrap();
                assert_eq!(restored.indicator_position, position);
                assert_eq!(restored.indicator_size, size);
            }
        }
    }
}
