//! The listener stays alive during a game. Only the idle Qwen model is parked.
//! No stored settings, microphone or Windows power settings are changed.

use super::{game_mode::Monitor, input};
use crate::transcription::engine::TranscriptionEngine;
use crate::transcription::models::{TranscriptionModelId, TranscriptionSelection};
use std::time::{Duration, Instant};

pub(super) struct GamePause {
    monitor: Monitor,
    paused: bool,
    restore_warm: bool,
    next_check: Option<Instant>,
}

fn eligible(selection: &TranscriptionSelection, remote: bool) -> bool {
    !remote && selection.model == TranscriptionModelId::Qwen3Asr06B
}

impl GamePause {
    pub(super) fn new() -> Self {
        Self {
            monitor: Monitor::new(),
            paused: false,
            restore_warm: false,
            next_check: None,
        }
    }

    /// Called only when the listener would otherwise load the model eagerly.
    pub(super) fn defer_initial_load(&mut self, selection: &TranscriptionSelection) -> bool {
        self.restore_warm = eligible(selection, false) && self.monitor.active();
        self.restore_warm
    }

    /// Called during idle turns only, after servicing all pending commands.
    pub(super) fn poll(
        &mut self,
        engine: &TranscriptionEngine,
        selection: &TranscriptionSelection,
        remote: bool,
    ) {
        #[cfg(hex_qwen_preview)]
        self.set_enabled(
            crate::app_settings::game_pause_enabled(),
            input::resume_voice_shortcuts,
        );
        self.poll_idle(engine, selection, remote);
    }

    fn poll_idle(
        &mut self,
        engine: &TranscriptionEngine,
        selection: &TranscriptionSelection,
        remote: bool,
    ) {
        let now = Instant::now();
        if self.next_check.is_some_and(|deadline| now < deadline) {
            return;
        }
        self.next_check = Some(now + Duration::from_millis(250));
        let local = eligible(selection, remote);
        let active = local && self.monitor.active();
        if !(active || self.paused || self.restore_warm) {
            return;
        }
        if crate::audio::idle_sleep::held() || crate::transcription::engine::dictation_busy() {
            return;
        }
        self.reconcile(engine, local, active);
    }

    #[cfg(hex_qwen_preview)]
    fn set_enabled(&mut self, enabled: bool, resume: impl FnOnce()) {
        if self.monitor.set_enabled(enabled) {
            // Do not let the one-second parked polling cadence delay a change.
            self.next_check = None;
        }
        if !enabled && self.release_shortcuts(resume) {
            tracing::info!("Game pause disabled, voice shortcuts restored");
        }
        // Leave restore_warm pending: poll will honor it as soon as the
        // engine is idle, even if another audio client currently holds it.
    }

    fn reconcile(&mut self, engine: &TranscriptionEngine, local: bool, active: bool) {
        if active {
            if !self.paused {
                if !input::pause_voice_shortcuts() {
                    return;
                }
                self.paused = true;
                self.restore_warm |= engine.held_backend().is_some();
                tracing::info!("Game detected, passing voice shortcuts through");
            }
            // An explicit API call can have temporarily reloaded the model.
            if engine.held_backend().is_some() {
                engine.park();
            }
            self.next_check = Some(Instant::now() + Duration::from_secs(1));
            return;
        }

        if self.release_shortcuts(input::resume_voice_shortcuts) {
            tracing::info!("Game finished, voice shortcuts restored");
        }
        // Only restore what we parked. An intentionally cold engine stays
        // cold. Background work yields to an incoming foreground dictation.
        self.restore_model(engine, local, crate::labs::unload_idle().is_none());
    }

    fn restore_model(&mut self, engine: &TranscriptionEngine, local: bool, keep_loaded: bool) {
        if std::mem::take(&mut self.restore_warm) && local && keep_loaded {
            let _ = engine.background_pending(|_| ());
        }
    }

    fn release_shortcuts(&mut self, resume: impl FnOnce()) -> bool {
        let owned = std::mem::take(&mut self.paused);
        if owned {
            resume();
        }
        owned
    }

    fn listener_stopped(&mut self, resume: impl FnOnce()) {
        // Releasing the game-owned hook mask is sufficient. A stopped
        // listener no longer owns any pending warm-model restoration.
        self.release_shortcuts(resume);
        self.restore_warm = false;
    }
}

impl Drop for GamePause {
    fn drop(&mut self) {
        // Disabling the listener manually must never start it up again.
        self.listener_stopped(input::resume_voice_shortcuts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qwen() -> TranscriptionSelection {
        TranscriptionSelection {
            model: TranscriptionModelId::Qwen3Asr06B,
            language: "zh".into(),
        }
    }

    #[test]
    fn only_local_qwen_is_managed() {
        assert!(eligible(&qwen(), false));
        assert!(!eligible(&qwen(), true));
        let mut other = qwen();
        other.model = TranscriptionModelId::Qwen3Asr17B;
        assert!(!eligible(&other, false));
    }

    #[test]
    #[cfg(hex_qwen_preview)]
    fn disabling_a_parked_session_releases_shortcuts_before_the_deadline() {
        let mut pause = GamePause {
            monitor: Monitor::simulated(true),
            paused: true,
            restore_warm: true,
            next_check: Some(Instant::now() + Duration::from_secs(1)),
        };
        let mut releases = 0;
        pause.set_enabled(false, || releases += 1);
        assert!(!pause.monitor.active());
        assert!(!pause.paused);
        assert_eq!(pause.next_check, None);
        pause.set_enabled(false, || releases += 1);
        assert_eq!(releases, 1);
        // Busy foreground work can still finish before the idle poll takes
        // this one restoration. No subsequent poll loads anything again.
        let (engine, commands) = TranscriptionEngine::for_test_without_streaming();
        pause.restore_model(&engine, true, true);
        assert!(matches!(
            commands.try_recv(),
            Ok(crate::transcription::engine::Command::Background { .. })
        ));
        pause.restore_model(&engine, true, true);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    #[cfg(hex_qwen_preview)]
    fn disabling_preserves_an_intentionally_cold_or_replaced_engine() {
        let (engine, commands) = TranscriptionEngine::for_test_without_streaming();
        for (warm, local, keep_loaded) in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            let mut pause = GamePause {
                monitor: Monitor::simulated(false),
                paused: false,
                restore_warm: warm,
                next_check: None,
            };
            pause.set_enabled(false, || panic!("no game-owned shortcut to release"));
            pause.restore_model(&engine, local, keep_loaded);
            assert!(commands.try_recv().is_err());
            assert!(!pause.restore_warm);
        }
    }

    #[test]
    fn stopping_the_listener_while_parked_discards_its_pending_restore() {
        let (engine, commands) = TranscriptionEngine::for_test_without_streaming();
        let mut pause = GamePause {
            monitor: Monitor::simulated(true),
            paused: true,
            restore_warm: true,
            next_check: None,
        };
        let mut releases = 0;
        pause.listener_stopped(|| releases += 1);
        assert_eq!(releases, 1);
        assert!(!pause.paused);
        pause.restore_model(&engine, true, true);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    #[ignore = "requires an isolated Qwen model and a Vulkan device"]
    fn real_model_parks_and_recovers_without_a_microphone() {
        use crate::transcription::local_transcriber::LocalTranscriber;
        let selection = qwen();
        let device = crate::transcription::local_transcriber::chosen_device();
        crate::transcription::local_transcriber::set_device(device);
        let engine =
            TranscriptionEngine::start(LocalTranscriber::load(&selection).unwrap()).unwrap();
        let mut pause = GamePause::new();
        let wait_for = |loaded: bool| {
            let deadline = Instant::now() + Duration::from_secs(45);
            while engine.held_backend().is_some() != loaded {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(25));
            }
            eprintln!(
                "probe loaded={loaded} paused={}",
                input::voice_shortcuts_paused()
            );
            std::thread::sleep(Duration::from_millis(1300));
        };
        assert!(engine.streams());
        wait_for(true);
        // The external replay harness can run a short-lived marker process
        // to exercise both Windows process snapshots and the real exit delay.
        let observe = std::env::var_os("HEX_QWEN_GAME_PROBE").is_some();
        let transition = |pause: &mut GamePause, active: bool| {
            if !observe {
                pause.reconcile(&engine, true, active);
                return;
            }
            let deadline = Instant::now() + Duration::from_secs(30);
            while pause.paused != active {
                assert!(Instant::now() < deadline, "game pause transition timed out");
                pause.poll(&engine, &selection, false);
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        transition(&mut pause, true);
        wait_for(false);
        assert!(input::voice_shortcuts_paused());
        transition(&mut pause, false);
        wait_for(true);
        assert!(engine.streams() && !input::voice_shortcuts_paused());
        #[cfg(hex_qwen_preview)]
        {
            // Disable while the game is still present. Use synthetic evidence
            // so this path works both with and without the external marker.
            pause.monitor = Monitor::simulated(true);
            pause.reconcile(&engine, true, true);
            wait_for(false);
            assert!(input::voice_shortcuts_paused());
            let mut preferences = crate::app_settings::AppSettings {
                game_pause: false,
                ..Default::default()
            };
            preferences.apply_preview();
            pause.poll(&engine, &selection, false);
            assert!(!input::voice_shortcuts_paused() && !pause.monitor.active());
            wait_for(true);
            assert!(engine.streams());
            preferences.game_pause = true;
            preferences.apply_preview();
            pause.poll(&engine, &selection, false);
            assert!(crate::app_settings::game_pause_enabled());
            assert!(!pause.paused);
            pause.monitor = Monitor::simulated(true);
        }
        // Manual listener shutdown while parked releases the hook and leaves
        // the model cold; it does not perform the normal game-exit restoration.
        pause.reconcile(&engine, true, true);
        wait_for(false);
        drop(pause);
        assert!(!input::voice_shortcuts_paused());
        assert!(engine.held_backend().is_none());
    }
}
