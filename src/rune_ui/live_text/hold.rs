//! Only the last drawn words linger. Neither the microphone tail nor the
//! publisher, recognition job or paste waits for this presentation deadline.
use super::{FADE, LIVE, Plate, app_settings};
use crate::audio::CaptureInstant;
use rune::Tx;
use std::time::Duration;

#[derive(Default)]
pub(super) enum Release {
    #[default]
    Recording,
    Holding(CaptureInstant),
    Ended,
}

impl Release {
    pub(super) fn ended(&self) -> bool {
        !matches!(self, Self::Recording)
    }

    pub(super) fn holding(&self) -> bool {
        matches!(self, Self::Holding(_))
    }

    pub(super) fn dismiss(&mut self) {
        if self.holding() {
            *self = Self::Ended;
        }
    }
}

impl Plate {
    fn release_words(&mut self, at: CaptureInstant, ms: u32) {
        if self.release.ended() {
            return;
        }
        self.release = if self.live && self.shown && self.failure.is_none() {
            Release::Holding(at + Duration::from_millis(u64::from(ms)))
        } else {
            Release::Ended
        };
        self.words_ended();
    }

    /// Return the next wake, or fade the existing plate exactly once. A
    /// superseded timer always consults the current capture's state.
    fn tick_hold(&mut self, now: CaptureInstant, fade: impl FnOnce()) -> Option<Duration> {
        let Release::Holding(until) = self.release else {
            return None;
        };
        if now < until {
            return Some(until.duration_since(now));
        }
        self.release = Release::Ended;
        if self.should_hide() && self.shown {
            fade();
            self.mark_shown(false);
        }
        None
    }

    fn clear_words(&mut self, next: Release) -> bool {
        self.release = next;
        self.words_ended();
        let had_words = !self.stable.is_empty() || !self.tentative.is_empty();
        self.stable.clear();
        self.tentative.clear();
        if self.failure.is_some() || !had_words {
            return false;
        }
        self.mark_shown(false);
        true
    }
}

/// Measure from the hotkey timestamp, including any input and UI queue lag.
pub(crate) fn capture_released(at: CaptureInstant) {
    let Some(overlay) = LIVE.get() else { return };
    let ms = app_settings::caption_hold_ms();
    let at = at.min(CaptureInstant::now());
    overlay.update(move |plate, tx| {
        plate.release_words(at, ms);
        poll(plate, 0.0, tx);
    });
}

pub(super) fn poll(plate: &mut Plate, _now: f64, tx: &mut Tx) -> bool {
    if let Some(delay) = plate.tick_hold(CaptureInstant::now(), || {
        if let Some(handle) = LIVE.get() {
            handle.fade_out(FADE);
        }
    }) {
        tx.wake_after(delay);
    }
    false
}

fn clear(next: Release) {
    let Some(overlay) = LIVE.get() else { return };
    let handle = overlay.clone();
    overlay.update_if(move |plate, tx| {
        if !plate.clear_words(next) {
            return false;
        }
        // Hide even if a previous fade is still in progress.
        tx.instant();
        handle.hide();
        true
    });
}

pub(super) fn begin_capture() {
    clear(Release::Recording);
}

pub(crate) fn cancel_hold() {
    clear(Release::Ended);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn ms(ms: u64) -> CaptureInstant {
        CaptureInstant::from_nanos(ms * 1_000_000)
    }

    fn visible() -> Plate {
        let mut plate = Plate::default();
        plate.set_words("松键后".into(), "保留这一句。".into());
        plate.mark_shown(true);
        plate
    }

    #[test]
    #[ignore = "uses the actual Windows monotonic clock and Rune wake scheduling"]
    fn offscreen_release_deadlines() {
        use crate::rune_ui::live_text::tests::runtime_plate;

        for ms in app_settings::CAPTION_HOLD_MS {
            let mut rt = runtime_plate(visible(), true);
            rt.poll = Some(poll);
            let settings = app_settings::AppSettings {
                caption_hold_ms: ms,
                ..Default::default()
            };
            settings.apply_preview();
            let at = CaptureInstant::now();
            rt.update(|plate, tx| {
                plate.release_words(at, app_settings::caption_hold_ms());
                poll(plate, 0.0, tx);
            });
            // A publisher can clear its contents long before the deadline.
            rt.update(|plate, _| plate.words_ended());
            rt.frame(0.0);
            let mut last = at;
            if ms > 0 {
                assert!(rt.state.shown && !rt.state.should_hide());
                assert_eq!(rt.state.tentative, "保留这一句。");
                assert!(rt.find("tentative").is_some());
            }
            while rt.state.shown {
                let delay = rt
                    .next_wake()
                    .expect("no wake scheduled for a visible caption");
                assert!(delay <= Duration::from_millis(u64::from(ms) + 1));
                std::thread::sleep(delay);
                let now = CaptureInstant::now();
                assert!(now.duration_since(at) < Duration::from_secs(3));
                rt.frame(now.duration_since(last).as_secs_f64());
                last = now;
            }
            let elapsed = CaptureInstant::now().duration_since(at);
            assert!(elapsed >= Duration::from_millis(u64::from(ms)));
            assert!(rt.state.should_hide());
            eprintln!(
                "hold_ms={ms} fade_requested_ms={:.2}",
                elapsed.as_secs_f64() * 1000.0
            );
        }
        app_settings::AppSettings::default().apply_preview();
    }

    #[test]
    fn release_time_includes_dispatch_lag_and_publisher_teardown() {
        for delay in app_settings::CAPTION_HOLD_MS {
            let mut plate = visible();
            let fades = Cell::new(0);
            let fade = || fades.set(fades.get() + 1);
            plate.release_words(ms(100), delay);
            plate.words_ended();
            plate.set_words("late".into(), "partial".into());
            assert_eq!(plate.tentative, "保留这一句。");
            if delay > 0 {
                assert!(!plate.should_hide());
                let due = 100 + u64::from(delay);
                assert_eq!(
                    plate.tick_hold(ms(180), fade),
                    Some(Duration::from_millis(due - 180))
                );
                plate.release_words(ms(199), 500);
                assert_eq!(
                    plate.tick_hold(ms(due - 1), fade),
                    Some(Duration::from_millis(1))
                );
                assert!(plate.shown);
            }
            assert_eq!(plate.tick_hold(ms(100 + u64::from(delay)), fade), None);
            plate.tick_hold(ms(900), fade);
            assert_eq!(fades.get(), 1);
            assert!(!plate.shown && plate.should_hide());
        }
    }

    #[test]
    fn new_capture_and_cancel_invalidate_the_previous_wake() {
        let mut plate = visible();
        plate.release_words(ms(10), 350);
        assert!(plate.clear_words(Release::Recording));
        assert!(plate.stable.is_empty() && plate.tentative.is_empty());
        plate.set_words("新的一句".into(), String::new());
        plate.mark_shown(true);
        plate.release_words(ms(270), 200);
        assert_eq!(
            plate.tick_hold(ms(360), || panic!("previous wake hid new words")),
            Some(Duration::from_millis(110))
        );
        assert!(plate.clear_words(Release::Ended));
        assert!(!plate.shown);
        plate.tick_hold(ms(470), || panic!("cancelled hold"));
        assert!(plate.stable.is_empty());
    }

    #[test]
    fn notices_preempt_the_hold_and_silence_never_creates_one() {
        let mut plate = visible();
        plate.release_words(ms(20), 500);
        plate.show_failure("请检查麦克风".into());
        plate.tick_hold(ms(550), || panic!("notice must remain"));
        assert!(plate.shown && !plate.should_hide());
        assert!(!plate.clear_words(Release::Ended));
        assert!(plate.take_failure());
        assert!(plate.should_hide());
        let mut hidden = visible();
        hidden.mark_shown(false);
        for mut empty in [hidden, Plate::default()] {
            empty.release_words(ms(20), 350);
            assert!(empty.should_hide());
            assert_eq!(empty.tick_hold(ms(40), || panic!("nothing visible")), None);
        }
    }
}
