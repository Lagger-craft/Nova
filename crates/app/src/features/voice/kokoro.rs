//! Kokoro ONNX text-to-speech (port of `ana/voice/kokoro.py`): sanitize →
//! phonemize → tokenize → synthesize → trim → WAV → play → cleanup.
//!
//! One engine is cached per (model, voices) path. Every failure surfaces as
//! `VoiceError`; temp WAVs live in the system temp dir and are removed after
//! playback.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use gentle_core::voice::{
    MAX_PHONEME_LENGTH, SAMPLE_RATE, VoiceError, config_from_env, pcm_wav_bytes, require_models,
    sanitize_for_speech, split_phonemes, tokenize,
};
use ndarray::{Array1, Array2, ArrayD, Axis};
use ndarray_npy::ReadNpyExt;
use ort::{session::Session, value::Tensor};
use zip::ZipArchive;

use super::{espeak, player};

struct Engine {
    session: Mutex<Session>,
    styles: HashMap<String, ArrayD<f32>>,
    ids_name: String,
}

fn load_error(err: impl std::fmt::Display) -> VoiceError {
    VoiceError::model_load_failed(&err.to_string())
}

impl Engine {
    fn load(model: &Path, voices: &Path) -> Result<Self, VoiceError> {
        let session = Session::builder()
            .map_err(load_error)?
            .commit_from_file(model)
            .map_err(load_error)?;
        let ids_name = if session
            .inputs()
            .iter()
            .any(|input| input.name() == "input_ids")
        {
            "input_ids"
        } else {
            "tokens" // older ONNX exports
        }
        .to_owned();

        let file = File::open(voices).map_err(&load_error)?;
        let mut archive = ZipArchive::new(file).map_err(load_error)?;
        let mut styles = HashMap::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(load_error)?;
            let Some(name) = entry
                .name()
                .map_err(load_error)?
                .strip_suffix(".npy")
                .map(str::to_owned)
            else {
                continue;
            };
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(load_error)?;
            let array: ArrayD<f32> = ArrayD::read_npy(Cursor::new(bytes)).map_err(load_error)?;
            styles.insert(name, array);
        }
        Ok(Self {
            session: Mutex::new(session),
            styles,
            ids_name,
        })
    }

    /// Kokoro indexes the style table by token count, capped at 510.
    fn style(&self, voice: &str, token_count: usize) -> Result<Array2<f32>, VoiceError> {
        let table = self.styles.get(voice).ok_or_else(|| {
            VoiceError::new(format!(
                "voice {voice:?} not found in the Kokoro voices file"
            ))
        })?;
        let index = token_count.min(MAX_PHONEME_LENGTH);
        if table.ndim() < 1 || table.shape()[0] <= index {
            return Err(VoiceError::new(format!(
                "voice {voice:?} has no style row for {token_count} tokens"
            )));
        }
        let row = table.index_axis(Axis(0), index);
        Array2::from_shape_vec((1, row.len()), row.iter().copied().collect())
            .map_err(|err| VoiceError::synth_failed(&err.to_string()))
    }
}

type EngineCache = HashMap<(PathBuf, PathBuf), Arc<Engine>>;

static CACHE: OnceLock<Mutex<EngineCache>> = OnceLock::new();

fn cached_engine(model: &Path, voices: &Path) -> Result<Arc<Engine>, VoiceError> {
    let key = (model.to_path_buf(), voices.to_path_buf());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(engine) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
        return Ok(Arc::clone(engine));
    }
    let engine = Arc::new(Engine::load(model, voices)?);
    cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, Arc::clone(&engine));
    Ok(engine)
}

/// Synthesize f32 24 kHz mono samples for `text` with the given voice/lang.
/// Mirrors `Kokoro.create`: split phonemes into batches, run each through the
/// session, trim each batch's silence, then concatenate.
pub fn synthesize(
    text: &str,
    voice: &str,
    lang: &str,
    model: &Path,
    voices: &Path,
) -> Result<Vec<f32>, VoiceError> {
    synthesize_cancellable(text, voice, lang, model, voices, || false)
}

/// As [`synthesize`], but aborting between batches when `cancelled` turns
/// true so a new recording does not wait for a whole reply to finish first.
pub fn synthesize_cancellable(
    text: &str,
    voice: &str,
    lang: &str,
    model: &Path,
    voices: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<f32>, VoiceError> {
    if cancelled() {
        return Err(VoiceError::new("speech cancelled"));
    }
    let engine = cached_engine(model, voices)?;
    if cancelled() {
        return Err(VoiceError::new("speech cancelled"));
    }
    let phonemes = espeak::phonemize(text, lang)?;
    let batches = split_phonemes(&phonemes);
    if batches.is_empty() {
        return Err(VoiceError::synth_failed("no phonemes produced from text"));
    }
    let mut audio = Vec::new();
    for batch in batches {
        if cancelled() {
            return Err(VoiceError::new("speech cancelled"));
        }
        let limited: String = batch.chars().take(MAX_PHONEME_LENGTH).collect();
        let tokens = tokenize(&limited);
        let style = engine.style(voice, tokens.len())?;
        let mut ids = Vec::with_capacity(tokens.len() + 2);
        ids.push(0i64); // pad token at the start, as in Kokoro._create_audio
        ids.extend(tokens);
        ids.push(0i64);
        let ids_array = Array2::from_shape_vec((1, ids.len()), ids)
            .map_err(|err| VoiceError::synth_failed(&err.to_string()))?;
        let speed = Array1::from_vec(vec![1.0f32]);
        let batch_samples = {
            let mut session = engine
                .session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let inputs = ort::inputs! {
                engine.ids_name.as_str() => Tensor::from_array(ids_array)
                    .map_err(|err| VoiceError::synth_failed(&err.to_string()))?,
                "style" => Tensor::from_array(style)
                    .map_err(|err| VoiceError::synth_failed(&err.to_string()))?,
                "speed" => Tensor::from_array(speed)
                    .map_err(|err| VoiceError::synth_failed(&err.to_string()))?,
            };
            let outputs = session
                .run(inputs)
                .map_err(|err| VoiceError::synth_failed(&err.to_string()))?;
            let (_shape, samples) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|err| VoiceError::synth_failed(&err.to_string()))?;
            samples.to_vec()
        };
        audio.extend_from_slice(&trim_silence(&batch_samples));
        if cancelled() {
            return Err(VoiceError::new("speech cancelled"));
        }
    }
    Ok(audio)
}

/// The RMS window and hop shared by silence trimming and lip-sync.
pub const ENVELOPE_FRAME: usize = 2048;
pub const ENVELOPE_HOP: usize = 512;
const AMIN: f32 = 1e-10;

/// One RMS amplitude per 2048-sample window, hopping 512 samples, with the
/// same centered padding as `kokoro_onnx/trim.py`. This is the envelope the
/// waifu replays during playback.
pub fn frame_levels(samples: &[f32]) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let pad = ENVELOPE_FRAME / 2;
    let mut padded = vec![0.0; samples.len() + 2 * pad];
    padded[pad..pad + samples.len()].copy_from_slice(samples);
    if padded.len() < ENVELOPE_FRAME {
        padded.resize(ENVELOPE_FRAME, 0.0);
    }
    let frames = 1 + (padded.len() - ENVELOPE_FRAME) / ENVELOPE_HOP;
    let mut levels = Vec::with_capacity(frames);
    for frame in 0..frames {
        let window = &padded[frame * ENVELOPE_HOP..frame * ENVELOPE_HOP + ENVELOPE_FRAME];
        let mean_square =
            window.iter().map(|value| value * value).sum::<f32>() / ENVELOPE_FRAME as f32;
        levels.push(mean_square.sqrt());
    }
    levels
}

/// Duration of one envelope frame at Kokoro's 24 kHz sample rate, rounded to
/// the nearest millisecond.
pub fn envelope_frame_ms() -> u64 {
    (ENVELOPE_HOP as u64 * 1_000 + SAMPLE_RATE as u64 / 2) / SAMPLE_RATE as u64
}

/// Leading/trailing silence trim from `kokoro_onnx/trim.py`: frame RMS in dB,
/// reference = peak frame, 60 dB threshold, 2048/512 frame/hop, centers padded.
pub fn trim_silence(samples: &[f32]) -> Vec<f32> {
    const TOP_DB: f32 = 60.0;

    let levels = frame_levels(samples);
    if levels.is_empty() {
        return Vec::new();
    }
    let levels: Vec<f32> = levels
        .into_iter()
        .map(|rms| 20.0 * rms.max(AMIN).log10())
        .collect();
    let reference = levels.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let non_silent: Vec<bool> = levels
        .iter()
        .map(|level| *level - reference > -TOP_DB)
        .collect();
    let Some(first) = non_silent.iter().position(|kept| *kept) else {
        return Vec::new();
    };
    let last = non_silent.iter().rposition(|kept| *kept).unwrap_or(first);
    let start = (first * ENVELOPE_HOP).min(samples.len());
    let end = ((last + 1) * ENVELOPE_HOP).min(samples.len());
    samples[start..start.max(end)].to_vec()
}

/// Local TTS with Ana's public contract: `speak(text)`. Construction is
/// cheap — the model is loaded on first use.
pub struct KokoroTTS {
    voice: Option<String>,
    lang: Option<String>,
}

impl KokoroTTS {
    pub fn new() -> Self {
        Self {
            voice: None,
            lang: None,
        }
    }

    pub fn with_voice(voice: impl Into<String>) -> Self {
        Self {
            voice: Some(voice.into()),
            lang: None,
        }
    }

    pub fn with_lang(mut self, lang: impl Into<String>) -> Self {
        self.lang = Some(lang.into());
        self
    }

    /// Speak `text`, handing the synthesized samples to `on_samples` just
    /// before the blocking playback. T7 uses the callback to publish the
    /// amplitude timeline that drives the waifu's mouth.
    pub fn speak_with(
        &self,
        text: &str,
        on_samples: impl FnOnce(&[f32]),
    ) -> Result<(), VoiceError> {
        self.speak_with_cancel(text, || false, on_samples)
    }

    /// As [`Self::speak_with`], but aborting synthesis/playback when
    /// `cancelled` turns true (a recording started or a newer reply came).
    pub fn speak_with_cancel(
        &self,
        text: &str,
        cancelled: impl Fn() -> bool,
        on_samples: impl FnOnce(&[f32]),
    ) -> Result<(), VoiceError> {
        if cancelled() {
            return Ok(());
        }
        let config = config_from_env()?;
        if !config.enabled {
            return Ok(());
        }
        require_models(&config.model_dir)?;
        let player = player::resolve_player()?; // fail fast, before synthesis
        let voice = self.voice.clone().unwrap_or(config.voice);
        let lang = self.lang.clone().unwrap_or(config.lang);
        let model = config.model_dir.join(gentle_core::voice::MODEL_FILE_NAME);
        let voices = config.model_dir.join(gentle_core::voice::VOICES_FILE_NAME);
        let samples = match synthesize_cancellable(
            &sanitize_for_speech(text),
            &voice,
            &lang,
            &model,
            &voices,
            &cancelled,
        ) {
            Ok(samples) => samples,
            Err(_) if cancelled() => return Ok(()),
            Err(err) => return Err(err),
        };
        if cancelled() {
            return Ok(());
        }
        on_samples(&samples);
        if cancelled() {
            return Ok(());
        }

        let temp = tempfile::Builder::new()
            .prefix("nova-kokoro-")
            .tempdir()
            .map_err(|err| VoiceError::audio_write_failed(&err.to_string()))?;
        let wav = temp.path().join("reply.wav");
        std::fs::write(&wav, pcm_wav_bytes(&samples, SAMPLE_RATE)?)
            .map_err(|err| VoiceError::audio_write_failed(&err.to_string()))?;
        if cancelled() {
            return Ok(());
        }
        player::play_wav_cancellable(&wav, &player, &cancelled)?;
        Ok(()) // tempdir cleanup deletes the WAV after playback
    }

    /// Local TTS with Ana's public contract.
    pub fn speak(&self, text: &str) -> Result<(), VoiceError> {
        self.speak_with(text, |_| {})
    }
}

impl Default for KokoroTTS {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_frame_is_measured_at_kokoro_rate() {
        // T2 routes the mouth through a shared frame window: Kokoro's timing
        // must stay what it was before the remote voice existed.
        assert_eq!(SAMPLE_RATE, 24_000);
        assert_eq!(envelope_frame_ms(), 21);
    }

    #[test]
    fn trim_silence_removes_leading_and_trailing_silence() {
        let mut samples = vec![0.0; 4096];
        samples.extend((0..4096).map(|i| (i as f32 / 4096.0).sin()));
        samples.extend(vec![0.0; 4096]);
        let trimmed = trim_silence(&samples);
        assert!(trimmed.len() < samples.len(), "silence must be trimmed");
        assert!(!trimmed.is_empty());
        assert!(trim_silence(&[]).is_empty());
    }

    #[test]
    fn frame_levels_are_deterministic_and_separate_silence_from_speech() {
        const FRAME: usize = 2048;
        const HOP: usize = 512;
        let silent = vec![0.0_f32; FRAME + HOP];
        let silence = frame_levels(&silent);
        assert_eq!(silence.len(), 6);
        assert!(silence.iter().all(|level| *level == 0.0));

        let mut loud = silent.clone();
        loud[FRAME / 2..FRAME].fill(0.7);
        let levels = frame_levels(&loud);
        assert_eq!(levels.len(), silence.len());
        assert!(levels.iter().any(|level| *level > 0.45), "{levels:?}");
        assert_eq!(levels, frame_levels(&loud), "the envelope is deterministic");
        assert!(frame_levels(&[]).is_empty());
    }

    #[test]
    #[ignore = "loads the real 325 MB Kokoro model and needs espeak-ng installed"]
    fn real_spanish_synthesis_produces_audio() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("reply.wav");
        let model = std::path::Path::new("/home/lagger/.local/share/kokoro/kokoro-v1.0.onnx");
        let voices = std::path::Path::new("/home/lagger/.local/share/kokoro/voices-v1.0.bin");
        assert!(
            model.is_file() && voices.is_file(),
            "kokoro model files must be present"
        );

        let samples = synthesize("Hola, ¿cómo estás?", "ef_dora", "es", model, voices).unwrap();
        assert!(!samples.is_empty(), "synthesis must return samples");
        let duration = samples.len() as f64 / SAMPLE_RATE as f64;
        eprintln!(
            "real Kokoro synthesis: {} samples, {duration:.3}s at {SAMPLE_RATE} Hz",
            samples.len()
        );
        assert!(duration > 0.5, "duration {duration:.2}s must exceed 0.5s");
        std::fs::write(&wav, pcm_wav_bytes(&samples, SAMPLE_RATE).unwrap()).unwrap();
        let written = std::fs::metadata(&wav).unwrap().len();
        assert!(written > 44, "WAV must contain audio frames");
    }
}
