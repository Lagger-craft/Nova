//! Nova's local voice effects (T4/S5): microphone capture, transcription,
//! espeak-ng phonemization and Kokoro speech synthesis.
//!
//! Effects (processes, dynamic libraries, audio devices) live here; the pure
//! logic lives in `gentle_core::voice`. Voice is ON by default and disabled
//! with `NOVA_VOICE=0`/`false`.
// The public primitives are deliberately not wired into the UI until T5
// (hotkey) and T7 (conversation loop); they are compiled and tested here.
#![allow(dead_code)]

pub mod espeak;
pub mod kokoro;
pub mod player;
pub mod stt;

// Re-exports for T7 integration; a binary crate does not consume them yet.
#[allow(unused_imports)]
pub use gentle_core::voice::VoiceError;
#[allow(unused_imports)]
pub use kokoro::KokoroTTS;
