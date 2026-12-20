//! Pure voice logic shared by Nova's voice effects (STT and Kokoro TTS).
//!
//! This module is deterministic: no processes, audio devices, network or FFI.
//! The app crate owns subprocesses, dynamic library loading and playback.
//! The semantics and user-facing messages mirror Ana's `ana/voice/*` and the
//! MIT `kokoro_onnx`/`phonemizer` packages it uses.

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

pub mod elevenlabs;

pub const MAX_PHONEME_LENGTH: usize = 510;
pub const SAMPLE_RATE: u32 = 24000;
pub const DEFAULT_MAX_SECONDS: f32 = 12.0;
pub const DEFAULT_VOICE: &str = "ef_dora";
pub const DEFAULT_LANG: &str = "es";
pub const MODEL_FILE_NAME: &str = "kokoro-v1.0.onnx";
pub const VOICES_FILE_NAME: &str = "voices-v1.0.bin";
pub const DOWNLOAD_URL: &str = "https://github.com/thewh1teagle/kokoro-onnx/releases";

pub const ENV_VOICE: &str = "NOVA_VOICE";
pub const ENV_KOKORO_DIR: &str = "NOVA_KOKORO_DIR";
pub const ENV_KOKORO_VOICE: &str = "NOVA_KOKORO_VOICE";
pub const ENV_KOKORO_LANG: &str = "NOVA_KOKORO_LANG";
pub const ENV_MAX_SECONDS: &str = "NOVA_VOICE_MAX_SECONDS";
pub const ENV_MIC_DEVICE: &str = "NOVA_MIC_DEVICE";
/// Cuando es `1` (o `true`), Nova menea el source de audio del sistema
/// (pactl set-source-mute @DEFAULT_SOURCE@ 1) al empezar a grabar y lo
/// reactiva al terminar, para que otras apps (Discord, etc.) no oigan lo
/// que se le dice a Nova. Solo aplica en Linux con PipeWire/PulseAudio.
/// Está desactivado por defecto.
pub const ENV_MUTE_OTHERS: &str = "NOVA_MUTE_OTHER_APPS";
/// Dispositivo de hardware directo para capturar (p.. `hw:0`), usado por el
/// grabador mientras el source del sistema está muteado para los demás.
/// Cuando no se configura, se usa el source del sistema como hoy.
pub const ENV_MIC_HW_DEVICE: &str = "NOVA_MIC_HW_DEVICE";
/// Opcional: URL de API remota para STT (evita carga local de voxtype).
/// Si se configura, se usa en lugar de voxtype local.
pub const ENV_STT_API_URL: &str = "NOVA_STT_API_URL";
pub const ENV_ESPEAK_LIBRARY: &str = "NOVA_ESPEAK_LIBRARY";
pub const ENV_ESPEAK_DATA: &str = "NOVA_ESPEAK_DATA";

/// A voice dependency, device or model is unavailable. Callers see this,
/// never a raw IO, ONNX or process error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceError {
    message: String,
}

impl VoiceError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn voice_disabled() -> Self {
        Self::new("voice is disabled (NOVA_VOICE=0) — set NOVA_VOICE=1 to enable it")
    }

    pub fn model_missing(root: &Path, missing: &[&str]) -> Self {
        Self::new(format!(
            "Kokoro model files missing under {} — {MODEL_FILE_NAME} and {VOICES_FILE_NAME} are required (missing: {}): download the 'model-files-v1.0' assets from the thewh1teagle/kokoro-onnx GitHub release ({DOWNLOAD_URL}) and put them in {}",
            root.display(),
            missing.join(", "),
            root.display()
        ))
    }

    pub fn model_load_failed(detail: &str) -> Self {
        Self::new(format!("kokoro model load failed ({detail})"))
    }

    pub fn synth_failed(detail: &str) -> Self {
        Self::new(format!("kokoro synthesis failed ({detail})"))
    }

    pub fn audio_write_failed(detail: &str) -> Self {
        Self::new(format!("kokoro audio write failed ({detail})"))
    }

    pub fn no_player() -> Self {
        Self::new(
            "no audio player found — paplay (PipeWire/PulseAudio) or aplay (ALSA) is required to play replies",
        )
    }

    pub fn playback_failed(player: &str, status: i32) -> Self {
        Self::new(format!("playback failed ({player} exit {status})"))
    }

    pub fn espeak_missing(detail: &str) -> Self {
        Self::new(format!(
            "espeak-ng not found ({detail}) — run: sudo pacman -S espeak-ng, or set {ENV_ESPEAK_LIBRARY}=/path/to/libespeak-ng.so.1"
        ))
    }

    pub fn no_recorder() -> Self {
        Self::new(
            "no audio recorder found — install alsa-utils (arecord) or pipewire-utils (pw-record)",
        )
    }

    pub fn recording_failed(recorder: &str, detail: &str) -> Self {
        // The stage is the toast's own prefix (`voice.notice.recording_failed`),
        // so the message names the recorder instead of repeating it.
        Self::new(format!("{recorder} could not start: {detail}"))
    }

    pub fn recording_incomplete(recorder: &str, status: i32) -> Self {
        Self::new(format!("{recorder} exited {status} before writing the WAV"))
    }

    pub fn voxtype_missing() -> Self {
        Self::new(
            "voxtype not found — install it (AUR: voxtype, Omarchy: AI → Dictation) or set NOVA_VOICE=0 to disable voice",
        )
    }

    pub fn voxtype_failed(status: i32, detail: Option<&str>) -> Self {
        match detail.filter(|d| !d.trim().is_empty()) {
            Some(detail) => Self::new(format!(
                "voxtype transcribe failed (exit {status}): {}",
                detail.trim()
            )),
            None => Self::new(format!("voxtype transcribe failed (exit {status})")),
        }
    }

    pub fn invalid_max_seconds(raw: &str) -> Self {
        Self::new(format!(
            "invalid {ENV_MAX_SECONDS}={raw:?} — use seconds, e.g. {}",
            DEFAULT_MAX_SECONDS as i32
        ))
    }

    pub fn nonpositive_max_seconds(value: f32) -> Self {
        Self::new(format!("{ENV_MAX_SECONDS} must be > 0, got {value}"))
    }
}

impl fmt::Display for VoiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for VoiceError {}

/// Plain prose for speech and subtitles: markdown and emoji removed,
/// Spanish punctuation and accents untouched. Mirrors
/// `ana/waifu.py:sanitize_for_speech` regex-for-regex.
pub fn sanitize_for_speech(text: &str) -> String {
    static MD_LINK: OnceLock<Regex> = OnceLock::new();
    static FENCE: OnceLock<Regex> = OnceLock::new();
    static INLINE_CODE: OnceLock<Regex> = OnceLock::new();
    static BOLD: OnceLock<Regex> = OnceLock::new();
    static HEADING: OnceLock<Regex> = OnceLock::new();
    static QUOTE: OnceLock<Regex> = OnceLock::new();
    static LIST: OnceLock<Regex> = OnceLock::new();
    static SPACE: OnceLock<Regex> = OnceLock::new();

    let mut t = MD_LINK
        .get_or_init(|| Regex::new(r"!?\[([^\]]*)\]\([^)]*\)").unwrap())
        .replace_all(text, "$1")
        .into_owned();
    t = FENCE
        .get_or_init(|| Regex::new(r"(?s)```.*?```").unwrap())
        .replace_all(&t, " ")
        .into_owned();
    t = INLINE_CODE
        .get_or_init(|| Regex::new(r"`([^`]+)`").unwrap())
        .replace_all(&t, "$1")
        .into_owned();
    t = BOLD
        .get_or_init(|| Regex::new(r"\*\*([^*]+)\*\*").unwrap())
        .replace_all(&t, "$1")
        .into_owned();
    t = strip_emphasis(&t);
    t = HEADING
        .get_or_init(|| Regex::new(r"(?m)^#{1,6}\s*").unwrap())
        .replace_all(&t, "")
        .into_owned();
    t = QUOTE
        .get_or_init(|| Regex::new(r"(?m)^\s*>\s?").unwrap())
        .replace_all(&t, "")
        .into_owned();
    t = LIST
        .get_or_init(|| Regex::new(r"(?m)^\s*(?:[-*•]|\d+[.)])\s+").unwrap())
        .replace_all(&t, "")
        .into_owned();
    t = t.chars().filter(|ch| !is_symbol(*ch)).collect();
    SPACE
        .get_or_init(|| Regex::new(r"\s+").unwrap())
        .replace_all(&t, " ")
        .trim()
        .to_owned()
}

fn is_symbol(ch: char) -> bool {
    let code = ch as u32;
    const SINGLE: [u32; 8] = [
        0xFE0F, 0x200D, 0x2049, 0x203C, 0x2122, 0x00A9, 0x00AE, 0x20E3,
    ];
    SINGLE.contains(&code)
        || matches!(
            code,
            0x2190..=0x23FF | 0x25A0..=0x27BF | 0x2B00..=0x2BFF | 0x1F000..=0x1FAFF
        )
        || code == 0x2022
}

/// `re.sub(r"(?<![\w*])([*_~]{1,2})([^*_~]+)\1", r"\2", text)` without
/// lookbehind/backreferences (unsupported by the regex crate): scan matches
/// left to right and apply the same lookbehind and delimiter checks.
fn strip_emphasis(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let Some(offset) = rest.find(['*', '_', '~']) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..offset]);
        rest = &rest[offset..];
        let previous = text[..text.len() - rest.len()].chars().next_back();
        if previous.is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '*') {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
            continue;
        }
        let delimiter_len = if rest
            .chars()
            .nth(1)
            .is_some_and(|ch| matches!(ch, '*' | '_' | '~'))
        {
            2
        } else {
            1
        };
        let delimiter = &rest[..rest
            .char_indices()
            .nth(delimiter_len)
            .map_or(rest.len(), |(i, _)| i)];
        let after_open = &rest[delimiter.len()..];
        let content_len = after_open
            .char_indices()
            .find(|(_, ch)| matches!(ch, '*' | '_' | '~'))
            .map_or(after_open.len(), |(i, _)| i);
        if content_len > 0
            && after_open[content_len..].starts_with(delimiter)
            && delimiter
                .chars()
                .all(|ch| ch == delimiter.chars().next().unwrap())
        {
            out.push_str(&after_open[..content_len]);
            rest = &after_open[content_len + delimiter.len()..];
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

pub mod tokenizer {
    use std::collections::HashMap;
    use std::sync::OnceLock;

    const VOCAB_JSON: &str = include_str!("vocab.json");

    pub fn vocab() -> &'static HashMap<char, i64> {
        static VOCAB: OnceLock<HashMap<char, i64>> = OnceLock::new();
        VOCAB.get_or_init(|| {
            let config: serde_json::Value =
                serde_json::from_str(VOCAB_JSON).expect("embedded kokoro vocab is valid JSON");
            config["vocab"]
                .as_object()
                .expect("embedded kokoro vocab has a vocab object")
                .iter()
                .map(|(key, value)| {
                    (
                        key.chars()
                            .next()
                            .expect("vocab keys are single characters"),
                        value.as_i64().expect("vocab ids are integers"),
                    )
                })
                .collect()
        })
    }

    /// Map every in-vocabulary phoneme character to its id, dropping the rest.
    pub fn tokenize(phonemes: &str) -> Vec<i64> {
        let vocab = vocab();
        phonemes
            .chars()
            .filter_map(|ch| vocab.get(&ch).copied())
            .collect()
    }

    /// As `tokenize`, but rejects input longer than the model's context.
    pub fn tokenize_checked(phonemes: &str) -> Result<Vec<i64>, super::VoiceError> {
        if phonemes.chars().count() > super::MAX_PHONEME_LENGTH {
            return Err(super::VoiceError::new(
                "text is too long, must be less than 510 phonemes",
            ));
        }
        Ok(tokenize(phonemes))
    }
}

pub use tokenizer::{tokenize, tokenize_checked};

/// Split phonemes into batches, preferring punctuation boundaries and
/// packing at most `MAX_PHONEME_LENGTH` characters per batch.
pub fn split_phonemes(phonemes: &str) -> Vec<String> {
    const PUNCTUATION: &str = ".,!?;";
    let mut batches = Vec::new();
    let mut current = String::new();

    // re.split(r"([.,!?;])", phonemes) — each separator is its own part.
    let mut parts = Vec::new();
    let mut word = String::new();
    for ch in phonemes.chars() {
        if PUNCTUATION.contains(ch) {
            parts.push(std::mem::take(&mut word));
            parts.push(ch.to_string());
        } else {
            word.push(ch);
        }
    }
    parts.push(word);

    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if current.chars().count() + part.chars().count() + 1 >= MAX_PHONEME_LENGTH {
            batches.push(current.trim().to_owned());
            current.clear();
            current.push_str(part);
        } else if part.chars().count() == 1 && PUNCTUATION.contains(part) {
            current.push_str(part);
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(part);
        }
    }
    if !current.is_empty() {
        batches.push(current.trim().to_owned());
    }
    batches
}

/// Encode f32 samples as a 16-bit mono PCM WAV in memory (app writes the file).
pub fn pcm_wav_bytes(samples: &[f32], sample_rate: u32) -> Result<Vec<u8>, VoiceError> {
    let data_len = samples.len().saturating_mul(2);
    let total_len = 36u32.saturating_add(u32::try_from(data_len).unwrap_or(u32::MAX));
    let mut bytes = Vec::with_capacity(44 + data_len);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&total_len.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.saturating_mul(2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
    bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&u32::try_from(data_len).unwrap_or(u32::MAX).to_le_bytes());
    for sample in samples {
        let clipped = sample.clamp(-1.0, 1.0) * 32767.0;
        bytes.extend_from_slice(&(clipped as i16).to_le_bytes());
    }
    Ok(bytes)
}

/// Number of PCM frames in a WAV byte buffer, for the empty-take fast path.
pub fn wav_frame_count(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut block_align = 2u16;
    while offset + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let data_start = offset.checked_add(8)?;
        let data_end = data_start.checked_add(size)?;
        if data_end > bytes.len() {
            return None;
        }
        match &bytes[offset..offset + 4] {
            b"fmt " if size >= 6 => {
                block_align =
                    u16::from_le_bytes(bytes[data_start + 12..data_start + 14].try_into().ok()?);
            }
            b"data" => {
                return (block_align > 0).then(|| size / usize::from(block_align));
            }
            _ => {}
        }
        offset = data_end.checked_add(size % 2)?;
    }
    None
}

/// Voice Activity Detection by RMS energy (S13): returns true when the
/// audio's root-mean-square amplitude exceeds threshold (0.0–1.0), meaning
/// someone is likely speaking. Pure and deterministic: no IO, no clock.
pub fn vad_energy(samples: &[f32], threshold: f32) -> bool {
    if samples.is_empty() {
        return false;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    let rms = (sum / samples.len() as f32).sqrt();
    rms > threshold
}

/// Default RMS threshold for voice activity: loud enough to ignore room tone
/// and quiet background, sensitive enough to catch soft speech.
pub const VAD_DEFAULT_THRESHOLD: f32 = 0.02;

/// Voice Activity Detection on a WAV file (S13): reads the PCM data and returns true when
/// speech energy is detected. Used by the continuous
/// listening loop to decide whether to start a full transcription.
pub fn vad_wav(wav: &Path, threshold: f32) -> Result<bool, VoiceError> {
    let bytes = std::fs::read(wav)
        .map_err(|err| VoiceError::new(format!("failed to read WAV for VAD ({err})")))?;
    let frames = wav_frame_count(&bytes).ok_or_else(|| VoiceError::new("invalid WAV for VAD"))?;
    if frames == 0 {
        return Ok(false);
    }
    // Find the data chunk and decode i16 PCM samples to f32.
    let mut offset = 12usize;
    let mut samples: Vec<f32> = Vec::with_capacity(frames);
    while offset + 8 <= bytes.len() {
        let size_val: [u8; 4] = bytes[offset + 4..offset + 8]
            .try_into()
            .map_err(|_| VoiceError::new("invalid WAV size"))?;
        let size = u32::from_le_bytes(size_val) as usize;
        let data_start = offset
            .checked_add(8)
            .ok_or_else(|| VoiceError::new("invalid WAV offset"))?;
        let data_end = data_start
            .checked_add(size)
            .ok_or_else(|| VoiceError::new("invalid WAV end"))?;
        if data_end > bytes.len() {
            break;
        }
        if &bytes[offset..offset + 4] == b"data" {
            for i in (data_start..data_end).step_by(2) {
                if i + 2 > data_end {
                    break;
                }
                let raw = i16::from_le_bytes([bytes[i], bytes[i + 1]]);
                samples.push(raw as f32 / 32768.0);
            }
            break;
        }
        offset = data_end
            .checked_add(size % 2)
            .ok_or_else(|| VoiceError::new("invalid WAV next offset"))?;
    }
    Ok(vad_energy(&samples, threshold))
}

/// How the voice hotkey reaches the conversation for one session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VoiceMode {
    /// The existing local voice round: transcribe, ask the configured LLM
    /// directly, and inject the turn into the conversation.
    #[default]
    Assistant,
    /// Dictation into the active agent session: the transcript is submitted
    /// like a typed prompt and the session's replies are spoken.
    Dictate,
}

impl VoiceMode {
    pub const fn toggled(self) -> Self {
        match self {
            Self::Assistant => Self::Dictate,
            Self::Dictate => Self::Assistant,
        }
    }

    /// Whether completed replies of the agent session are spoken.
    pub const fn speaks_session_replies(self) -> bool {
        matches!(self, Self::Dictate)
    }

    /// The locale key naming this mode in the composer control.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Assistant => "session.voice.mode.assistant",
            Self::Dictate => "session.voice.mode.dictate",
        }
    }
}

/// Why a completed transcript item is not spoken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechSkip {
    /// TTS is disabled (`NOVA_VOICE=0` or config unavailable).
    Disabled,
    /// The person is recording: current speech is suppressed/interrupted.
    Recording,
    /// The parallel assistant's round speaks its own reply.
    ParallelMode,
    /// Only completed assistant messages are spoken.
    NotAssistant,
    /// Still streaming: wait for its end.
    Streaming,
    /// The provider errored/aborted the message.
    Error,
    /// Intermediate tool-calling chatter is tool noise, not a reply.
    ToolCall,
    /// No speakable text after removing markdown/code.
    Empty,
}

/// What the app should do with a completed transcript item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechPlan {
    Speak(String),
    Skip(SpeechSkip),
}

/// Pure when-to-speak rule for one completed transcript item.
///
/// The live guards come first (TTS enabled, not recording, dictate mode), then
/// the item is accepted only when it is a finished, error-free assistant
/// message with plain text and no tool calls. Thinking and tool cards are
/// never spoken; markdown/code-only messages count as empty via
/// [`sanitize_for_speech`].
pub fn plan_reply_speech(
    mode: VoiceMode,
    tts_enabled: bool,
    recording: bool,
    item: &crate::transcript::Item,
) -> SpeechPlan {
    use crate::transcript::{Block, Item};

    if !tts_enabled {
        return SpeechPlan::Skip(SpeechSkip::Disabled);
    }
    if recording {
        return SpeechPlan::Skip(SpeechSkip::Recording);
    }
    if !mode.speaks_session_replies() {
        return SpeechPlan::Skip(SpeechSkip::ParallelMode);
    }
    let Item::Assistant {
        blocks,
        streaming,
        error,
    } = item
    else {
        return SpeechPlan::Skip(SpeechSkip::NotAssistant);
    };
    if *streaming {
        return SpeechPlan::Skip(SpeechSkip::Streaming);
    }
    if error.is_some() {
        return SpeechPlan::Skip(SpeechSkip::Error);
    }
    if blocks.iter().any(|block| matches!(block, Block::ToolCall)) {
        return SpeechPlan::Skip(SpeechSkip::ToolCall);
    }
    let text = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.trim();
    if text.is_empty() || sanitize_for_speech(text).is_empty() {
        return SpeechPlan::Skip(SpeechSkip::Empty);
    }
    SpeechPlan::Speak(text.to_owned())
}

/// Voice settings resolved from Nova's environment knobs.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceConfig {
    pub enabled: bool,
    pub model_dir: PathBuf,
    pub voice: String,
    pub lang: String,
    pub max_seconds: f32,
    /// Opcional: URL de API remota para STT (evita carga local de voxtype).
    pub stt_api_url: Option<String>,
    /// Cuando true, Nova menea el source del sistema para las otras apps mientras graba.
    pub mute_others: bool,
    /// Dispositivo de hardware directo para capturar (p. `hw:0`), opcional.
    pub mic_hw_device: Option<String>,
}

/// Pure resolver: `getenv` abstracts the environment so every precedence and
/// validation rule is testable without mutating process state.
pub fn resolve_config(
    getenv: impl Fn(&str) -> Option<String>,
    home: &Path,
) -> Result<VoiceConfig, VoiceError> {
    let enabled = !getenv(ENV_VOICE)
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            value == "0" || value == "false"
        })
        .unwrap_or(false);

    let model_dir = match getenv(ENV_KOKORO_DIR).map(|v| v.trim().to_owned()) {
        Some(value) if !value.is_empty() => expand_home(&value, home),
        _ => home.join(".local/share/kokoro"),
    };
    let voice = non_empty(getenv(ENV_KOKORO_VOICE)).unwrap_or_else(|| DEFAULT_VOICE.to_owned());
    let lang = non_empty(getenv(ENV_KOKORO_LANG)).unwrap_or_else(|| DEFAULT_LANG.to_owned());
    let max_seconds = match getenv(ENV_MAX_SECONDS).map(|v| v.trim().to_owned()) {
        Some(raw) if !raw.is_empty() => {
            let value = raw
                .parse::<f32>()
                .map_err(|_| VoiceError::invalid_max_seconds(&raw))?;
            if value <= 0.0 {
                return Err(VoiceError::nonpositive_max_seconds(value));
            }
            value
        }
        _ => DEFAULT_MAX_SECONDS,
    };
    let stt_api_url = non_empty(getenv(ENV_STT_API_URL));
    let mute_others = getenv(ENV_MUTE_OTHERS)
        .map(|value| {
            let trimmed = value.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false);
    let mic_hw_device = non_empty(getenv(ENV_MIC_HW_DEVICE));

    Ok(VoiceConfig {
        enabled,
        model_dir,
        voice,
        lang,
        max_seconds,
        stt_api_url,
        mute_others,
        mic_hw_device,
    })
}

/// Resolve from the real environment; `NOVA_VOICE` is an opt-out, voice is ON
/// unless it is `0` or `false`.
pub fn config_from_env() -> Result<VoiceConfig, VoiceError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    resolve_config(|key| std::env::var(key).ok(), &home)
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn expand_home(path: &str, home: &Path) -> PathBuf {
    if path == "~" {
        home.to_path_buf()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(path)
    }
}

/// Names of required model files that `is_file` says are absent.
pub fn missing_models(root: &Path, is_file: impl Fn(&Path) -> bool) -> Vec<&'static str> {
    [MODEL_FILE_NAME, VOICES_FILE_NAME]
        .into_iter()
        .filter(|name| !is_file(&root.join(name)))
        .collect()
}

/// Fail with download instructions when a model file is missing.
pub fn require_models(root: &Path) -> Result<(), VoiceError> {
    let missing = missing_models(root, |path| path.is_file());
    if missing.is_empty() {
        Ok(())
    } else {
        Err(VoiceError::model_missing(root, &missing))
    }
}

#[cfg(test)]
mod tests;
