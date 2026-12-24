//! Nova's local voice effects (T4/S5): microphone capture, transcription,
//! espeak-ng phonemization and Kokoro speech synthesis.
//!
//! Effects (processes, dynamic libraries, audio devices) live here; the pure
//! logic lives in `gentle_core::voice`. Voice is ON by default and disabled
//! with `NOVA_VOICE=0`/`false`.
// The synthesis primitives stay unwired until T7 (conversation loop);
// T5's push-to-talk hotkey now drives recording through `push_to_talk`.
#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, Ordering};

pub mod elevenlabs;
pub mod espeak;
pub mod kokoro;
pub mod player;
pub mod push_to_talk;
pub mod speech;
pub mod stt;
pub mod tts;
pub mod turn;
pub mod xtts;

/// Which session a recording belongs to, snapshotted at the moment recording
/// started (S3/F-A). Delivery uses this snapshot, never the currently active
/// tab; the voice mode lives on the session itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VoiceTarget {
    pub session: Option<u64>,
}

impl VoiceTarget {
    pub fn for_session(session: u64) -> Self {
        Self {
            session: Some(session),
        }
    }

    /// The session a recording's transcript is submitted to, in any mode:
    /// with a live target that session's agent (its tools, its vision)
    /// answers; without one the round falls back to the local assistant.
    pub fn session_prompt(self) -> Option<u64> {
        self.session
    }
}

/// The one process-wide microphone-recording state. Speech checks it so no
/// utterance starts or continues while the person is dictating.
static RECORDING: AtomicBool = AtomicBool::new(false);

pub fn set_recording(recording: bool) {
    RECORDING.store(recording, Ordering::Release);
}

pub fn is_recording() -> bool {
    RECORDING.load(Ordering::Acquire)
}

/// The one process-wide continuous-listening state (S13): the microphone
/// stays on and the assistant decides via VAD whether speech is addressed to
/// it or to other people.
static LISTENING: AtomicBool = AtomicBool::new(false);

pub fn set_listening(listening: bool) {
    LISTENING.store(listening, Ordering::Release);
}

pub fn is_listening() -> bool {
    LISTENING.load(Ordering::Acquire)
}

/// Whether the voice feature (STT and TTS) is enabled by configuration.
pub fn enabled() -> bool {
    gentle_core::voice::config_from_env()
        .map(|config| config.enabled)
        .unwrap_or(false)
}

// Re-exports for T7 integration; a binary crate does not consume them yet.
#[allow(unused_imports)]
pub use gentle_core::voice::VoiceError;
#[allow(unused_imports)]
pub use kokoro::KokoroTTS;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_target_snapshots_the_session_and_routes_to_it_in_any_mode() {
        let target = VoiceTarget::for_session(9);
        assert_eq!(target.session, Some(9));
        assert_eq!(
            target.session_prompt(),
            Some(9),
            "the recording reaches the session's agent whatever the mode"
        );
        assert_eq!(VoiceTarget::default().session_prompt(), None);
    }
}
