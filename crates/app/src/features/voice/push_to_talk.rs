//! SUPER+Z push-to-talk wiring (T5/S4): the global hotkey owns the
//! recorder and runs one round per press — record, stop, transcribe — then
//! keeps the transcript for T7's conversation loop.
//!
//! The listener runs on its own thread, so one machine and one recorder
//! live there and nothing else touches them.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use gentle_core::hotkey::{HotkeyAction, PushToTalk};
use gentle_core::voice::config_from_env;
use gpui_kit::App;

use super::stt;
use crate::features::waifu;

/// The transcript of the last completed round, for T7 to consume.
static LAST_TRANSCRIPT: Mutex<Option<String>> = Mutex::new(None);

/// The transcript the hotkey last produced, if any. Taking it clears it, so
/// a later round never replays an older one.
pub fn last_transcript() -> Option<String> {
    LAST_TRANSCRIPT.lock().ok().and_then(|slot| slot.clone())
}

/// Register SUPER+Z. Voice off (`NOVA_VOICE=0`) or an invalid voice
/// configuration means no global grab at all.
pub fn init(cx: &mut App) {
    waifu::ensure_bridge(cx);
    let config = match config_from_env() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("nova: voice configuration invalid ({err}); SUPER+Z stays off");
            return;
        }
    };
    if !config.enabled {
        return;
    }
    let cap = Duration::from_secs_f32(config.max_seconds.max(1.0));
    let mut machine = PushToTalk::new();
    let mut recorder: Option<stt::Recorder> = None;
    crate::platform::hotkey::listen(cap, move |event| match machine.handle(event) {
        HotkeyAction::Start => {
            waifu::set_listening(true);
            match stt::start_recording(&wav_path(), None) {
                Ok(started) => recorder = Some(started),
                Err(err) => eprintln!("nova: could not start recording: {err}"),
            }
        }
        HotkeyAction::Stop => {
            // A failed start leaves nothing to stop; the machine still
            // returns to idle so the next press works.
            if let Some(started) = recorder.take() {
                finish(started);
            }
            machine.finished();
            waifu::set_listening(false);
        }
        HotkeyAction::Ignore => {}
    });
}

/// Finalize the WAV, transcribe it and publish the transcript.
fn finish(recorder: stt::Recorder) {
    let wav = match recorder.stop() {
        Ok(wav) => wav,
        Err(err) => {
            eprintln!("nova: recording failed: {err}");
            return;
        }
    };
    match stt::transcribe(&wav) {
        Ok(text) => {
            if let Ok(mut slot) = LAST_TRANSCRIPT.lock() {
                *slot = Some(text.clone());
            }
            eprintln!("nova: {text}");
        }
        Err(err) => eprintln!("nova: transcription failed: {err}"),
    }
}

/// The round's WAV: one stable path in the runtime dir, so each round
/// replaces the previous file instead of piling up.
fn wav_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("nova-push-to-talk.wav")
}
