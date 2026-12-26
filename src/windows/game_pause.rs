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

        if self.paused {
            input::resume_voice_shortcuts();
            self.paused = false;
            tracing::info!("Game finished, voice shortcuts restored");
        }
        // Only restore what we parked. An intentionally cold engine stays
        // cold. Background work yields to an incoming foreground dictation.
        if std::mem::take(&mut self.restore_warm) && local && crate::labs::unload_idle().is_none() {
            let _ = engine.background_pending(|_| ());
        }
    }
}

impl Drop for GamePause {
    fn drop(&mut self) {
        // Disabling the listener manually must never start it up again.
        if self.paused {
            input::resume_voice_shortcuts();
        }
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
        pause.reconcile(&engine, true, true);
        wait_for(false);
        drop(pause);
        assert!(!input::voice_shortcuts_paused());
        assert!(engine.held_backend().is_none());
    }
}
