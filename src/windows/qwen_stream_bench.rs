//! Real-time file playback through the Windows hotkey capture and finish
//! paths. Only the explicit stream-bench command prints the supplied audio's words.

use super::*;
use crate::audio::CaptureInstant;
use crate::dictation::{DictationCapture, Finish, POST_RELEASE_TAIL, live_text};
use crate::transcription::engine::{Partial, TranscriptionEngine};
use color_eyre::eyre::eyre;
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct Update {
    pub(crate) elapsed_ms: u64,
    pub(crate) audio_fed_ms: u64,
    interval_ms: Option<u64>,
    pub(crate) stable: String,
    pub(crate) tentative: String,
}

#[derive(Serialize)]
pub(crate) struct Report {
    backend: crate::transcription::SpeechBackend,
    backend_after: Option<crate::transcription::SpeechBackend>,
    streaming_available: bool,
    faster_live_text: bool,
    speed: f64,
    pub(crate) audio_ms: u64,
    pub(crate) first_partial_ms: Option<u64>,
    partial_updates: usize,
    pub(crate) before_release: bool,
    tail_and_trim_ms: u64,
    gate_ms: u64,
    final_job_ms: u64,
    release_ms: u64,
    offline_ms: u64,
    pub(crate) final_text: String,
    pub(crate) offline_text: String,
    pub(crate) source: String,
    final_matches_offline: Option<bool>,
}

pub(crate) fn replay(
    wav: &Path,
    speed: f64,
    selection: &TranscriptionSelection,
    mut publish: impl FnMut(&Update) -> Result<()>,
) -> Result<Report> {
    if !speed.is_finite() || speed < 0.01 {
        bail!("--speed must be finite and at least 0.01");
    }
    let (samples, rate) = crate::audio::read_fixture_wav(wav)?;
    if rate == 0 || samples.is_empty() {
        bail!("the WAV contains no playable audio");
    }
    // This CLI does not launch the app, so explicitly apply its saved
    // capture tuning to exercise the same block sizes as the live listener.
    let settings = crate::app_settings::AppSettings::read()?;
    crate::labs::apply(&settings.labs);
    let faster_live_text = crate::labs::faster_live_text();
    let device = crate::transcription::local_transcriber::chosen_device();
    crate::transcription::local_transcriber::set_device(device);
    let engine = TranscriptionEngine::start(LocalTranscriber::load(selection)?)?;
    let backend = engine
        .held_backend()
        .ok_or_else(|| eyre!("no loaded speech backend"))?;
    let streaming_available = engine.streams();
    let _demand = live_text::demand();
    let mut capture = DictationCapture::new(rate);
    let origin = CaptureInstant::now();
    let start = Instant::now();
    capture.start_hotkey_at(origin, Duration::ZERO);
    let duration = |n: usize| Duration::from_secs_f64(n as f64 / f64::from(rate));
    let key_up = duration(samples.len()).saturating_sub(POST_RELEASE_TAIL);
    let release_wall = start + key_up.div_f64(speed);
    let mut released = false;
    let mut fed = 0;
    let mut first_partial_ms = None;
    let mut latest_ms = None;
    let mut partial_updates = 0;
    let mut before_release = false;
    for block in samples.chunks((rate as usize / 50).max(1)) {
        fed += block.len();
        let due = duration(fed);
        std::thread::sleep(due.div_f64(speed).saturating_sub(start.elapsed()));
        if !released && due >= key_up {
            capture.limit_stream_to(origin + key_up, POST_RELEASE_TAIL);
            released = true;
        }
        capture.ingest_with_pending(block, origin + due, None);
        capture.become_intentional(origin + due);
        if capture.is_intentional() {
            capture.begin_stream(&engine);
        }
        if let Some(Partial { stable, tentative }) = capture.report_live_text() {
            if !live_text::current()
                .is_some_and(|shown| shown.stable == stable && shown.tentative == tentative)
                && (!stable.is_empty() || !tentative.is_empty())
            {
                bail!("Live text did not receive the capture update");
            }
            let elapsed_ms = start.elapsed().as_millis() as u64;
            if !stable.is_empty() || !tentative.is_empty() {
                first_partial_ms.get_or_insert(elapsed_ms);
                before_release |= Instant::now() < release_wall;
            } else if first_partial_ms.is_none() {
                continue;
            }
            publish(&Update {
                elapsed_ms,
                audio_fed_ms: due.as_millis() as u64,
                interval_ms: latest_ms.map(|last| elapsed_ms - last),
                stable,
                tentative,
            })?;
            latest_ms = Some(elapsed_ms);
            partial_updates += 1;
        }
    }
    let Finish::Transcribe(mut clip) = capture.finish_with_tail(origin + key_up, POST_RELEASE_TAIL)
    else {
        bail!("the WAV was too short to complete a dictation");
    };
    if live_text::current().is_some() {
        bail!("Live text was not cleared on release");
    }
    // Mirror windows::dictation::finish before handing anything to the model.
    // A discarded clip never reached either decoder, so record that explicitly.
    let tail_and_trim_ms = release_wall.elapsed().as_millis() as u64;
    let gate = Instant::now();
    let silent = clip.is_near_silent_for(false);
    let gate_ms = gate.elapsed().as_millis() as u64;
    if silent {
        return Ok(Report {
            backend,
            backend_after: engine.held_backend(),
            streaming_available,
            faster_live_text,
            speed,
            audio_ms: duration(fed).as_millis() as u64,
            first_partial_ms,
            partial_updates,
            before_release,
            tail_and_trim_ms,
            gate_ms,
            final_job_ms: 0,
            release_ms: release_wall.elapsed().as_millis() as u64,
            offline_ms: 0,
            final_text: String::new(),
            offline_text: String::new(),
            source: "silence_gate".to_owned(),
            final_matches_offline: None,
        });
    }
    let stream = clip.take_stream();
    if streaming_available && stream.is_none() {
        bail!("capture did not open a live preview");
    }
    let chunks = clip.take_pause_chunks();
    let audio = clip.into_transcription_samples();
    let reference = audio.clone();
    let job_start = Instant::now();
    let result = engine
        .finish_with_ocr(stream, chunks, audio, Default::default())?
        .wait()
        .map_err(|e| eyre!(e))?;
    let source = result.source.label().to_owned();
    let final_text = result.text;
    let release_ms = release_wall.elapsed().as_millis() as u64;
    let final_job_ms = job_start.elapsed().as_millis() as u64;
    let offline_start = Instant::now();
    let offline_text = engine
        .finish_with_ocr(None, None, reference, Default::default())?
        .wait()
        .map_err(|e| eyre!(e))?
        .text;
    Ok(Report {
        backend,
        backend_after: engine.held_backend(),
        streaming_available,
        faster_live_text,
        speed,
        audio_ms: duration(fed).as_millis() as u64,
        first_partial_ms,
        partial_updates,
        before_release,
        tail_and_trim_ms,
        gate_ms,
        final_job_ms,
        release_ms,
        offline_ms: offline_start.elapsed().as_millis() as u64,
        final_matches_offline: Some(final_text == offline_text),
        final_text,
        offline_text,
        source,
    })
}
