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

use gentle_core::voice::VoiceMode;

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

/// Which session a recording belongs to, and the voice mode it had at the
/// moment recording started (S3/F-A). Delivery uses this snapshot, never the
/// currently active tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VoiceTarget {
    pub session: Option<u64>,
    pub mode: VoiceMode,
}

impl VoiceTarget {
    pub fn for_session(session: u64, mode: VoiceMode) -> Self {
        Self {
            session: Some(session),
            mode,
        }
    }

    /// The recorded session to dictate into, only when the snapshot was
    /// Dictate mode and had a live target.
    pub fn dictate_session(self) -> Option<u64> {
        (self.mode == VoiceMode::Dictate)
            .then_some(self.session)
            .flatten()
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
    use gentle_core::voice::VoiceMode;

    #[test]
    fn voice_target_snapshots_session_and_mode_and_only_dictates_when_both_say_so() {
        let assistant = VoiceTarget::for_session(9, VoiceMode::Assistant);
        assert_eq!(assistant.session, Some(9));
        assert_eq!(assistant.mode, VoiceMode::Assistant);
        assert_eq!(assistant.dictate_session(), None);
        let dictate = VoiceTarget::for_session(9, VoiceMode::Dictate);
        assert_eq!(dictate.dictate_session(), Some(9));
        assert_eq!(VoiceTarget::default().dictate_session(), None);
    }
}
