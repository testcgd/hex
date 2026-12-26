//! Qwen3-ASR recomputes its bidirectional encoder on the entire prefix.
//! While a preview runs, batch incoming microphone blocks into one next feed.

use super::*;
use crate::transcription::models::TranscriptionModelId;

pub(super) fn whole_clip_final(model: Option<TranscriptionModelId>) -> bool {
    model == Some(TranscriptionModelId::Qwen3Asr06B)
}

impl TranscriptionEngine {
    pub(crate) fn previews_before_offline_finish(&self) -> bool {
        whole_clip_final(self.held_selection().map(|held| held.model))
    }
}

impl LiveStream {
    /// A Qwen partial will never be committed. Release the model as soon as
    /// the key goes up so an in-flight preview can unwind during the tail.
    /// Keep the stream handle as a marker for the independent offline finish.
    pub(crate) fn stop_preview_on_release(&mut self) {
        if !self.finished
            && let Some(audio) = &self.preview
        {
            self.finished = true;
            self.cancel.cancel();
            drop(audio.take());
            let _ = self.commands.send(Command::Cancel { stream: self.id });
        }
    }

    /// Qwen's decoder coalesces these small feeds. Faster live text delivers
    /// audio in time for the 560 ms onset and 320 ms native refresh. With
    /// it off, send the accumulated second in one call for lower GPU use.
    pub(crate) fn preview_feed_samples(&self, faster: bool) -> Option<usize> {
        self.preview
            .as_ref()
            .map(|_| if faster { 640 } else { 16_000 })
    }
}

// Beyond this backlog the capture retains its authoritative audio but
// stops asking for previews, even if the worker is still decoding.
const MAX_PENDING_SAMPLES: usize = 8 * 16_000;

#[derive(Default, Clone)]
pub(crate) struct PreviewAudio(Arc<Mutex<Vec<f32>>>);

impl PreviewAudio {
    /// Returns whether the worker needs waking. At most one wake-up can be
    /// outstanding. Errors discard the pending preview and leave final audio intact.
    pub(super) fn append(&self, samples: &[f32]) -> Result<bool, ()> {
        let mut pending = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if samples.len() > MAX_PENDING_SAMPLES - pending.len() {
            pending.clear();
            return Err(());
        }
        let wake = pending.is_empty();
        pending.extend_from_slice(samples);
        Ok(wake)
    }

    pub(super) fn take(&self) -> Vec<f32> {
        let mut pending = self.0.lock().unwrap_or_else(|error| error.into_inner());
        std::mem::take(&mut *pending)
    }
}

// Run this test alone in a fresh process, with an isolated support directory
// containing models/Qwen3-ASR-0.6B-Q8_0.gguf (a hard link is sufficient).
// HEX_QWEN_REPLAY_WAV selects one authorized 16 kHz speech fixture. This
// drives the Windows hotkey capture, polling and finish methods without
// opening a microphone, installing a shortcut, starting the UI or pasting.
#[cfg(all(test, target_os = "windows"))]
#[test]
#[ignore = "requires HEX_APPLICATION_SUPPORT_DIR and HEX_QWEN_REPLAY_WAV"]
fn qwen_windows_dictation_replay() {
    use crate::dictation::live_text;
    use crate::transcription::models::TranscriptionSelection;
    use std::path::PathBuf;

    let support = PathBuf::from(std::env::var_os("HEX_APPLICATION_SUPPORT_DIR").unwrap());
    assert!(support.is_absolute());
    assert!(support.join("models/Qwen3-ASR-0.6B-Q8_0.gguf").is_file());
    let path = PathBuf::from(std::env::var_os("HEX_QWEN_REPLAY_WAV").unwrap());
    let selection = TranscriptionSelection {
        model: TranscriptionModelId::Qwen3Asr06B,
        language: "zh".into(),
    };
    let report = crate::windows::qwen_stream_bench::replay(&path, 1.0, &selection, |update| {
        assert!(update.stable.is_empty(), "preview words must be tentative");
        let shown = live_text::current().expect("HUD received the partial");
        assert_eq!(shown.stable, update.stable);
        assert_eq!(shown.tentative, update.tentative);
        eprintln!("partial\t{}", serde_json::to_string(update)?);
        Ok(())
    })
    .unwrap();
    eprintln!("result\t{}", serde_json::to_string(&report).unwrap());
    assert!(live_text::current().is_none());
    assert!(report.before_release, "no visible partial before key-up");
    assert!(report.first_partial_ms.unwrap() < report.audio_ms);
    assert_eq!(report.source, "offline");
    assert!(!report.final_text.is_empty());
    assert_eq!(report.final_text, report.offline_text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcription::models::TranscriptionSelection;

    fn engine() -> (TranscriptionEngine, Receiver<Command>) {
        TranscriptionEngine::for_test_with_selection(
            TranscriptionSelection {
                model: TranscriptionModelId::Qwen3Asr06B,
                language: "zh".into(),
            },
            true,
        )
    }

    #[test]
    fn qwen_fast_feeds_align_with_onset_and_a_short_guess_cannot_override_silence() {
        let (engine, _commands) = engine();
        let engine = engine.with_live_text();
        let stream = engine.begin_where(0, false).unwrap();
        let block = stream.preview_feed_samples(true).unwrap();
        assert_eq!(block, 640);
        assert_eq!(8_960 % block, 0);
        assert_eq!(5_120 % block, 0);
        assert_eq!(stream.preview_feed_samples(false), Some(16_000));
        stream.partials.as_ref().unwrap().0.publish(Partial {
            stable: String::new(),
            tentative: "嗯".to_owned(),
        });
        assert!(!stream.heard_words());
    }

    #[test]
    fn key_up_stops_one_preview_without_dropping_the_offline_tail() {
        let (engine, commands) = engine();
        let engine = engine.with_live_text();
        let mut stream = engine.begin_where(0, false).unwrap();
        let Command::Begin { cancel, .. } = commands.recv().unwrap() else {
            panic!("expected Begin");
        };
        stream.feed(&[0.1, 0.2]);
        let Command::FeedPreview { audio, .. } = commands.recv().unwrap() else {
            panic!("expected preview");
        };
        stream.stop_preview_on_release();
        stream.stop_preview_on_release();
        stream.feed(&[0.3, 0.4]);
        assert!(cancel.is_cancelled());
        assert!(audio.take().is_empty());
        assert!(matches!(commands.recv().unwrap(), Command::Cancel { .. }));
        assert!(commands.try_recv().is_err());
        let _finish = engine
            .finish_with(
                Some(stream),
                vec![0.1, 0.2, 0.3, 0.4],
                Box::new(|_, _| unreachable!()),
            )
            .unwrap();
        assert!(
            matches!(commands.recv().unwrap(), Command::Finish { stream: None, clip, .. } if clip == [0.1, 0.2, 0.3, 0.4])
        );
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn qwen_batches_capture_blocks_and_finishes_only_the_trimmed_clip() {
        let (engine, commands) = engine();
        assert!(engine.begin_where(0, false).is_none());
        let engine = engine.with_live_text();
        let mut stream = engine.begin_where(0, false).unwrap();
        let Command::Begin { cancel, .. } = commands.recv().unwrap() else {
            panic!("expected Begin");
        };
        stream.feed(&[0.1, 0.2]);
        stream.feed(&[0.3]);
        let Command::FeedPreview { audio, .. } = commands.recv().unwrap() else {
            panic!("expected a single wake-up");
        };
        assert!(commands.try_recv().is_err());
        assert_eq!(audio.take(), [0.1, 0.2, 0.3]);
        stream.feed(&[0.4]);
        let _finish = engine
            .finish_with(
                Some(stream),
                vec![0.1, 0.2],
                Box::new(|_, _| unreachable!()),
            )
            .unwrap();
        assert!(cancel.is_cancelled());
        assert!(
            matches!(commands.recv().unwrap(), Command::FeedPreview { audio, .. } if audio.take().is_empty())
        );
        assert!(matches!(commands.recv().unwrap(), Command::Cancel { .. }));
        assert!(
            matches!(commands.recv().unwrap(), Command::Finish { stream: None, clip, .. } if clip == [0.1, 0.2])
        );
    }

    #[test]
    fn qwen_slow_previews_stop_without_queueing_more_audio_and_the_next_capture_recovers() {
        let (engine, commands) = engine();
        let engine = engine.with_live_text();
        let mut stream = engine.begin_where(0, false).unwrap();
        let Command::Begin { cancel, .. } = commands.recv().unwrap() else {
            panic!("expected Begin");
        };
        stream.feed(&vec![0.1; MAX_PENDING_SAMPLES]);
        stream.feed(&[0.2]);
        stream.feed(&[0.3]);
        assert!(cancel.is_cancelled());
        assert_eq!(stream.fed(), MAX_PENDING_SAMPLES + 2);
        assert!(
            matches!(commands.recv().unwrap(), Command::FeedPreview { audio, .. } if audio.take().is_empty())
        );
        assert!(matches!(commands.recv().unwrap(), Command::Cancel { .. }));
        assert!(commands.try_recv().is_err());
        drop(stream);
        let next = engine.begin_where(0, false).unwrap();
        assert!(!next.cancel.is_cancelled());
    }
}
