//! Windows preview preferences shared by the settings window and listener.
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use serde::Deserialize;

use super::AppSettings;

pub const CAPTION_HOLD_MS: [u32; 4] = [0, 200, 350, 500];
pub(super) const DEFAULT_CAPTION_HOLD_MS: u32 = 350;

pub(super) fn deserialize_hold_ms<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let ms = u32::deserialize(deserializer)?;
    if CAPTION_HOLD_MS.contains(&ms) {
        Ok(ms)
    } else {
        Err(serde::de::Error::custom("expected 0, 200, 350 or 500 ms"))
    }
}

static HOLD: AtomicU32 = AtomicU32::new(DEFAULT_CAPTION_HOLD_MS);
static GAME_PAUSE: AtomicBool = AtomicBool::new(true);

pub fn caption_hold_ms() -> u32 {
    HOLD.load(Ordering::Relaxed)
}

pub fn game_pause_enabled() -> bool {
    // The launcher's -NoGamePause is a one-session override. Never write it
    // to the saved preference or let a later settings reload undo it.
    static ALLOWED: LazyLock<bool> = LazyLock::new(|| {
        std::env::var_os("HEX_QWEN_GAME_PAUSE").as_deref() != Some(std::ffi::OsStr::new("0"))
    });
    *ALLOWED && GAME_PAUSE.load(Ordering::Relaxed)
}

impl AppSettings {
    pub(crate) fn apply_preview(&self) {
        HOLD.store(self.caption_hold_ms, Ordering::Relaxed);
        GAME_PAUSE.store(self.game_pause, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_keeps_game_pause_and_adds_a_short_caption_hold() {
        let mut settings: AppSettings =
            serde_json::from_str(r#"{"indicator_size":"large"}"#).unwrap();
        assert!(settings.game_pause);
        assert_eq!(settings.caption_hold_ms, 350);
        settings.game_pause = false;
        for ms in CAPTION_HOLD_MS {
            settings.caption_hold_ms = ms;
            let restored: AppSettings =
                serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
            assert!(!restored.game_pause);
            assert_eq!(restored.caption_hold_ms, ms);
            assert_eq!(restored.indicator_size, settings.indicator_size);
        }
    }

    #[test]
    fn reject_invalid_or_unbounded_caption_time() {
        for ms in [-1_i64, 1, 300, 501, u32::MAX as i64] {
            let value = serde_json::json!({"caption_hold_ms":ms});
            assert!(serde_json::from_value::<AppSettings>(value).is_err());
        }
    }
}
