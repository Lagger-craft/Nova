//! ElevenLabs remote speech synthesis (T2/S2): the configuration knobs, the
//! request ElevenLabs answers, and the classifier that turns its reply into
//! samples — all deterministic, so the app crate keeps only the HTTP call.
//!
//! Reply speech prefers ElevenLabs when a key is configured — in the
//! environment or the `[tts]` section of `~/.config/nova/config.toml` — and
//! falls back to Kokoro otherwise (or when the call fails); both voices are
//! handed the same sanitized text and both drive the waifu's mouth from the
//! samples they produce.

use std::fmt;
use std::path::Path;

use serde_json::json;

use super::sanitize_for_speech;
use crate::llm::{TtsConfig, default_config_path};

/// The user's ElevenLabs key in the environment (preferred over `[tts]`
/// `api_key` in `~/.config/nova/config.toml`). Unset or blank means "not
/// configured" in the environment: the config file is consulted next, and
/// without a key anywhere reply speech stays on Kokoro.
pub const ENV_API_KEY: &str = "ELEVENLABS_API_KEY";
/// Voice id. It is configuration on purpose: the key ships with the Text to
/// Speech permission only, so `GET /v1/voices` answers 401 and a voice is
/// never discovered at runtime.
pub const ENV_VOICE_ID: &str = "NOVA_ELV_VOICE";
/// Model id, for example `eleven_turbo_v2_5`.
pub const ENV_MODEL_ID: &str = "NOVA_ELV_MODEL";

pub const API_BASE: &str = "https://api.elevenlabs.io";
/// "Sarah", the Spanish-stable female voice the round was proved with.
pub const DEFAULT_VOICE_ID: &str = "EXAVITQu4vr4xnSDxMaL";
pub const DEFAULT_MODEL_ID: &str = "eleven_multilingual_v2";

/// Sample rate of [`OUTPUT_FORMAT`]: the highest PCM rate ElevenLabs serves
/// without the Pro tier (`pcm_44100` answers 403 `subscription_required`).
pub const SAMPLE_RATE: u32 = 22_050;
/// The `output_format` query parameter. Raw 16-bit little-endian mono PCM, so
/// the existing [`super::pcm_wav_bytes`] wrapper makes the WAV and no decoder
/// (or ffmpeg) runs at playback time.
pub const OUTPUT_FORMAT: &str = "pcm_22050";

/// ElevenLabs settings resolved from the environment and/or config file.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    api_key: String,
    voice_id: String,
    model_id: String,
}

impl Config {
    /// The key, for the `xi-api-key` header only. Deliberately not `Display`:
    /// this value never reaches a log line, a diagnostic or an error.
    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    pub fn voice_id(&self) -> &str {
        &self.voice_id
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("api_key", &"<redacted>")
            .field("voice_id", &self.voice_id)
            .field("model_id", &self.model_id)
            .finish()
    }
}

/// `Some` only when a non-blank key is configured; `getenv` is injected so the
/// matrix is testable without touching the process environment. This keeps
/// the environment-only behavior for callers that have no config file.
pub fn resolve_config(getenv: impl Fn(&str) -> Option<String>) -> Option<Config> {
    resolve_config_with(getenv, None)
}

/// Resolve the environment first (each field wins when non-blank), then the
/// optional `[tts]` section from `config.toml`, then defaults.
pub fn resolve_config_with(
    getenv: impl Fn(&str) -> Option<String>,
    tts: Option<&TtsConfig>,
) -> Option<Config> {
    let from_file = |value: Option<&String>| super::non_empty(value.cloned());
    Some(Config {
        api_key: super::non_empty(getenv(ENV_API_KEY))
            .or_else(|| from_file(tts.and_then(|tts| tts.api_key.as_ref())))?,
        voice_id: super::non_empty(getenv(ENV_VOICE_ID))
            .or_else(|| from_file(tts.and_then(|tts| tts.voice.as_ref())))
            .unwrap_or_else(|| DEFAULT_VOICE_ID.to_owned()),
        model_id: super::non_empty(getenv(ENV_MODEL_ID))
            .or_else(|| from_file(tts.and_then(|tts| tts.model.as_ref())))
            .unwrap_or_else(|| DEFAULT_MODEL_ID.to_owned()),
    })
}

/// [`resolve_config`] over the real environment.
pub fn config_from_env() -> Option<Config> {
    resolve_config(|key| std::env::var(key).ok())
}

/// Resolve from an explicit config file path, environment first and `[tts]`
/// second. Every read/parse failure yields `None`, never an error.
pub fn resolve_config_from_file(
    path: &Path,
    getenv: impl Fn(&str) -> Option<String>,
) -> Option<Config> {
    let tts = TtsConfig::load(path);
    resolve_config_with(getenv, tts.as_ref())
}

/// [`resolve_config_from_file`] over the real environment and
/// `~/.config/nova/config.toml` (honoring `XDG_CONFIG_HOME`). Missing or
/// invalid files contribute nothing, so Kokoro remains the fallback when no
/// key is configured anywhere.
pub fn config_from_config_file() -> Option<Config> {
    resolve_config_from_file(&default_config_path(), |key| std::env::var(key).ok())
}

/// One request to ElevenLabs, ready to be sent as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// The sanitized text the body carries, so callers can tell an empty
    /// reply from a failing one before spending a request.
    pub text: String,
}

/// Where the request goes: the configured voice, the locked PCM format.
pub fn speech_url(config: &Config) -> String {
    format!(
        "{API_BASE}/v1/text-to-speech/{}?output_format={OUTPUT_FORMAT}",
        config.voice_id()
    )
}

/// The request for `text`: a `POST` with the voice's URL, the key header and
/// the JSON body ElevenLabs documents. The text is sanitized here, with the
/// same sanitizer Kokoro uses, so both voices speak the same words.
pub fn speech_request(config: &Config, text: &str) -> SpeechRequest {
    let text = sanitize_for_speech(text);
    SpeechRequest {
        method: "POST",
        url: speech_url(config),
        headers: vec![
            ("xi-api-key".to_owned(), config.api_key().to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
        ],
        body: json!({ "model_id": config.model_id(), "text": text }).to_string(),
        text,
    }
}

/// What came back from the wire, before it is judged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// Why a reply could not be spoken. The message is built from the status and
/// fixed reason phrases only: an API key that appears in the server's body
/// (or in anything else it echoes) never reaches the console.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechFailure {
    status: Option<u16>,
    reason: String,
}

impl SpeechFailure {
    pub fn new(status: Option<u16>, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
        }
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for SpeechFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for SpeechFailure {}

/// The reason phrase for a non-2xx status; never the server's own words.
pub fn status_reason(status: u16) -> &'static str {
    match status {
        400 => "bad request",
        401 => "unauthorized — ELEVENLABS_API_KEY must have the Text to Speech permission",
        402 | 403 => "not allowed on this account's plan",
        404 => "voice or model not found",
        422 => "the text was rejected",
        429 => "rate limited",
        500..=599 => "server error",
        _ => "request rejected",
    }
}

/// Judge one response: samples when it is audio, the failure to report (and
/// fall back from) otherwise. The message names the status and a fixed phrase
/// only, so nothing the server echoed (its message, the key it repeated) can
/// reach the console.
pub fn classify(response: SpeechResponse) -> Result<Vec<f32>, SpeechFailure> {
    let status = response.status;
    if !(200..300).contains(&status) {
        return Err(SpeechFailure::new(
            Some(status),
            format!("HTTP {status} ({})", status_reason(status)),
        ));
    }
    if response.body.is_empty() {
        return Err(SpeechFailure::new(Some(status), "empty audio"));
    }
    let audio = response
        .content_type
        .as_deref()
        .map(|value| value.split(';').next().unwrap_or_default().trim())
        .is_some_and(|media_type| media_type.to_ascii_lowercase().starts_with("audio/"));
    if !audio {
        return Err(SpeechFailure::new(
            Some(status),
            format!("HTTP {status} without audio"),
        ));
    }
    let samples = pcm16_to_samples(&response.body);
    if samples.is_empty() {
        return Err(SpeechFailure::new(Some(status), "empty audio"));
    }
    Ok(samples)
}

/// 16-bit little-endian mono PCM as the f32 samples the player and the mouth
/// envelope already speak. A trailing odd byte is dropped.
pub fn pcm16_to_samples(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{pcm_wav_bytes, wav_frame_count};

    fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    fn configured(pairs: &[(&str, &str)]) -> Config {
        resolve_config(env_from(pairs)).expect("a configured provider")
    }

    fn audio(bytes: &[u8]) -> SpeechResponse {
        SpeechResponse {
            status: 200,
            content_type: Some("audio/pcm".to_owned()),
            body: bytes.to_vec(),
        }
    }

    #[test]
    fn a_key_enables_the_provider_and_a_blank_key_does_not() {
        assert!(resolve_config(env_from(&[])).is_none());
        assert!(resolve_config(env_from(&[(ENV_API_KEY, "   ")])).is_none());

        let config = configured(&[(ENV_API_KEY, "  k-123  ")]);
        assert_eq!(config.api_key(), "k-123");
        assert_eq!(config.voice_id(), DEFAULT_VOICE_ID);
        assert_eq!(config.model_id(), DEFAULT_MODEL_ID);
    }

    #[test]
    fn the_tts_section_supplies_key_voice_and_model_when_the_environment_is_empty() {
        let tts = TtsConfig {
            api_key: Some("file-key".into()),
            voice: Some("file-voice".into()),
            model: Some("file-model".into()),
        };
        let config = resolve_config_with(env_from(&[]), Some(&tts)).expect("file config");
        assert_eq!(config.api_key(), "file-key");
        assert_eq!(config.voice_id(), "file-voice");
        assert_eq!(config.model_id(), "file-model");
    }

    #[test]
    fn defaults_fill_fields_missing_from_the_tts_section() {
        let tts = TtsConfig {
            api_key: Some("  file-key  ".into()),
            voice: None,
            model: Some("  ".into()),
        };
        let config = resolve_config_with(env_from(&[]), Some(&tts)).expect("file config");
        assert_eq!(config.api_key(), "file-key");
        assert_eq!(config.voice_id(), DEFAULT_VOICE_ID);
        assert_eq!(config.model_id(), DEFAULT_MODEL_ID);
    }

    #[test]
    fn environment_wins_over_the_tts_section_per_field() {
        let tts = TtsConfig {
            api_key: Some("file-key".into()),
            voice: Some("file-voice".into()),
            model: Some("file-model".into()),
        };
        let config = resolve_config_with(
            env_from(&[(ENV_API_KEY, "env-key"), (ENV_VOICE_ID, "env-voice")]),
            Some(&tts),
        )
        .expect("configured");
        assert_eq!(config.api_key(), "env-key");
        assert_eq!(config.voice_id(), "env-voice");
        assert_eq!(config.model_id(), "file-model");

        let blank = resolve_config_with(
            env_from(&[(ENV_API_KEY, "  "), (ENV_VOICE_ID, "")]),
            Some(&tts),
        )
        .expect("configured");
        assert_eq!(blank.api_key(), "file-key");
        assert_eq!(blank.voice_id(), "file-voice");
    }

    #[test]
    fn no_key_in_either_source_yields_none_for_the_kokoro_fallback() {
        let tts = TtsConfig {
            api_key: None,
            voice: Some("file-voice".into()),
            model: None,
        };
        assert!(resolve_config_with(env_from(&[]), Some(&tts)).is_none());
        assert!(resolve_config_with(env_from(&[(ENV_API_KEY, "  ")]), Some(&tts)).is_none());
        assert!(resolve_config_with(env_from(&[]), None).is_none());
    }

    #[test]
    fn config_file_resolution_reads_tts_and_never_errors() {
        let dir = std::env::temp_dir().join(format!(
            "nova-elevenlabs-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "default_provider = \"x\"\n\n[tts]\napi_key = \"  file-key  \"\nvoice = \"file-voice\"\nunknown = 1\n",
        )
        .unwrap();
        let config = resolve_config_from_file(&path, env_from(&[])).expect("file config");
        assert_eq!(config.api_key(), "file-key");
        assert_eq!(config.voice_id(), "file-voice");
        assert_eq!(config.model_id(), DEFAULT_MODEL_ID);
        // Environment precedence is per field: the env key wins, but the
        // file's voice/model still apply — an env-only resolver would throw
        // them away behind its defaults.
        let from_env = resolve_config_from_file(&path, env_from(&[(ENV_API_KEY, "env-key")]))
            .expect("configured");
        assert_eq!(from_env.api_key(), "env-key");
        assert_eq!(from_env.voice_id(), "file-voice");
        assert_eq!(from_env.model_id(), DEFAULT_MODEL_ID);
        assert!(resolve_config_from_file(&dir.join("absent.toml"), env_from(&[])).is_none());
        let invalid = dir.join("invalid.toml");
        std::fs::write(&invalid, "not toml = [").unwrap();
        assert!(resolve_config_from_file(&invalid, env_from(&[])).is_none());
        let no_tts = dir.join("providers.toml");
        std::fs::write(
            &no_tts,
            "default_provider = \"x\"\n[providers.x]\nbase_url = \"http://localhost\"\n",
        )
        .unwrap();
        assert!(resolve_config_from_file(&no_tts, env_from(&[])).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_sourced_key_never_reaches_debug_output() {
        let tts = TtsConfig {
            api_key: Some("elv-file-secret".into()),
            voice: None,
            model: None,
        };
        let config = resolve_config_with(env_from(&[]), Some(&tts)).expect("file config");
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("elv-file-secret"), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
    }

    #[test]
    fn voice_and_model_come_from_the_environment_with_defaults() {
        let config = configured(&[
            (ENV_API_KEY, "k-123"),
            (ENV_VOICE_ID, "  voice-1 "),
            (ENV_MODEL_ID, " eleven_turbo_v2_5 "),
        ]);
        assert_eq!(config.voice_id(), "voice-1");
        assert_eq!(config.model_id(), "eleven_turbo_v2_5");

        // Blank overrides fall back to the defaults instead of an empty id.
        let config = configured(&[
            (ENV_API_KEY, "k-123"),
            (ENV_VOICE_ID, "  "),
            (ENV_MODEL_ID, ""),
        ]);
        assert_eq!(config.voice_id(), DEFAULT_VOICE_ID);
        assert_eq!(config.model_id(), DEFAULT_MODEL_ID);
    }

    #[test]
    fn the_sample_rate_matches_the_locked_output_format() {
        assert_eq!(OUTPUT_FORMAT, format!("pcm_{SAMPLE_RATE}"));
        assert_eq!(SAMPLE_RATE, 22_050, "the free tier serves 22.05 kHz PCM");
    }

    #[test]
    fn the_request_is_the_wire_shape_the_key_was_proved_with() {
        let config = configured(&[(ENV_API_KEY, "k-123")]);
        let request = speech_request(&config, "**Hola**, ¿cómo estás? 😀");

        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url,
            "https://api.elevenlabs.io/v1/text-to-speech/EXAVITQu4vr4xnSDxMaL?output_format=pcm_22050"
        );
        assert_eq!(
            request.headers,
            vec![
                ("xi-api-key".to_owned(), "k-123".to_owned()),
                ("content-type".to_owned(), "application/json".to_owned()),
            ]
        );
        // Both voices speak the same text: the Kokoro sanitizer, not the raw reply.
        assert_eq!(request.text, "Hola, ¿cómo estás?");
        assert_eq!(request.text, sanitize_for_speech(request.text.as_str()));

        let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["model_id"], DEFAULT_MODEL_ID);
        assert_eq!(body["text"], "Hola, ¿cómo estás?");
        assert_eq!(body.as_object().unwrap().len(), 2, "no extra fields");
    }

    #[test]
    fn the_voice_and_model_overrides_reach_the_url_and_the_body() {
        let config = configured(&[
            (ENV_API_KEY, "k-123"),
            (ENV_VOICE_ID, "voice-1"),
            (ENV_MODEL_ID, "eleven_turbo_v2_5"),
        ]);
        let request = speech_request(&config, "hola");
        assert!(
            request
                .url
                .ends_with("/v1/text-to-speech/voice-1?output_format=pcm_22050")
        );
        let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["model_id"], "eleven_turbo_v2_5");
    }

    #[test]
    fn audio_answers_become_samples_and_a_trailing_half_sample_is_dropped() {
        let response = audio(&[0x00, 0x00, 0xff, 0x7f, 0x01]);
        let samples = classify(response).unwrap();
        assert_eq!(samples, vec![0.0, 32767.0 / 32768.0]);
        assert_eq!(pcm16_to_samples(&[]), Vec::<f32>::new());
    }

    #[test]
    fn any_audio_content_type_is_accepted_and_others_are_not() {
        let mut response = audio(&[1, 0]);
        response.content_type = Some("audio/mpeg".to_owned());
        assert_eq!(classify(response.clone()).unwrap().len(), 1);

        // A proxy or CDN may append parameters; the media type still counts.
        response.content_type = Some("Audio/PCM; charset=binary".to_owned());
        assert_eq!(classify(response.clone()).unwrap().len(), 1);

        response.content_type = Some("application/json".to_owned());
        let failure = classify(response.clone()).unwrap_err();
        assert_eq!(failure.status(), Some(200));
        assert!(failure.reason().contains("without audio"), "{failure}");

        response.content_type = None;
        assert_eq!(classify(response).unwrap_err().status(), Some(200));
    }

    #[test]
    fn an_empty_body_is_a_failure_not_silence() {
        let failure = classify(audio(&[])).unwrap_err();
        assert_eq!(failure.reason(), "empty audio");
        assert_eq!(failure.status(), Some(200));

        // One stray byte is not a sample either.
        assert_eq!(
            classify(audio(&[0x01])).unwrap_err().reason(),
            "empty audio"
        );
    }

    #[test]
    fn http_statuses_become_reason_phrases() {
        let cases = [
            (401, "Text to Speech permission"),
            (402, "plan"),
            (403, "plan"),
            (404, "not found"),
            (429, "rate limited"),
            (500, "server error"),
            (418, "rejected"),
        ];
        for (status, expected) in cases {
            let failure = classify(SpeechResponse {
                status,
                content_type: Some("application/json".to_owned()),
                body: b"{}".to_vec(),
            })
            .unwrap_err();
            assert_eq!(failure.status(), Some(status));
            assert!(
                failure.reason().contains(expected),
                "HTTP {status}: {failure}"
            );
            assert!(failure.to_string().contains(&status.to_string()));
        }
    }

    /// The critical one: a 401 whose body quotes the key must not put it in
    /// the message the console prints.
    #[test]
    fn a_rejected_request_never_echoes_the_key() {
        const KEY: &str = "sk-confidential-key-material-0001";
        let config = configured(&[(ENV_API_KEY, KEY)]);
        let response = SpeechResponse {
            status: 401,
            content_type: Some("application/json".to_owned()),
            body: json!({
                "detail": {
                    "status": "invalid_api_key",
                    "message": format!("xi-api-key {KEY} is not valid")
                }
            })
            .to_string()
            .into_bytes(),
        };
        let failure = classify(response).unwrap_err();
        let printed = format!("nova: elevenlabs speech failed ({failure}); using kokoro");
        assert!(!printed.contains(KEY), "{printed}");
        assert!(!printed.contains("confidential"), "{printed}");
        assert!(!failure.reason().contains("xi-api-key"), "{failure}");

        // The configuration's own Debug output is redacted too, so a
        // `{:?}` in a future diagnostic cannot leak it either.
        assert!(!format!("{config:?}").contains(KEY));
        assert!(format!("{config:?}").contains("<redacted>"));
    }

    #[test]
    fn the_wav_wrapper_carries_every_sample_at_the_locked_rate() {
        let samples = pcm16_to_samples(&[0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(samples.len(), 4);
        let wav = pcm_wav_bytes(&samples, SAMPLE_RATE).unwrap();
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(wav_frame_count(&wav), Some(samples.len()));
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
        assert_eq!(rate, SAMPLE_RATE, "the WAV declares the format's rate");
    }
}
