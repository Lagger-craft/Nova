//! Nova's local voice effects (T4/S5): microphone capture, transcription,
//! espeak-ng phonemization and Kokoro speech synthesis.
//!
//! Effects (processes, dynamic libraries, audio devices) live here; the pure
//! logic lives in `gentle_core::voice`. Voice is ON by default and disabled
//! with `NOVA_VOICE=0`/`false`.
// The synthesis primitives stay unwired until T7 (conversation loop);
// T5's push-to-talk hotkey now drives recording through `push_to_talk`.
#![allow(dead_code)]

pub mod elevenlabs;
pub mod espeak;
pub mod kokoro;
pub mod player;
pub mod push_to_talk;
pub mod stt;
pub mod turn;

// Re-exports for T7 integration; a binary crate does not consume them yet.
#[allow(unused_imports)]
pub use gentle_core::voice::VoiceError;
#[allow(unused_imports)]
pub use kokoro::KokoroTTS;
