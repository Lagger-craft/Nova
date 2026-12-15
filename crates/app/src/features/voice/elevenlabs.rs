//! ElevenLabs remote text-to-speech (T2/S2): one bounded `POST` per reply,
//! raw PCM back, and the samples the mouth envelope and the player already
//! understand. The pure parts (config, request, classifier, PCM decoding)
//! live in `gentle_core::voice::elevenlabs`; this module owns the HTTP call,
//! the WAV and the playback, and it never lists voices: the key carries the
//! Text to Speech permission only, so the voice id comes from configuration.
//!
//! One attempt per reply on purpose. A failing call is reported by
//! `push_to_talk`, which speaks the same reply with Kokoro instead — so no
//! retry here, and no second request to pay for.

use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use gentle_core::voice::elevenlabs::{self, SpeechFailure, SpeechRequest, SpeechResponse};
use gentle_core::voice::{VoiceError, pcm_wav_bytes};

use super::{kokoro, player};

/// Dialing TLS and getting a first byte out of a healthy endpoint is quick; a
/// broken network should fall back to Kokoro instead of stalling the round.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Total budget for the whole call: the reply has to be spoken, not stored.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Cap for the audio body (~5 MB ≈ 1 minute at 22.05 kHz PCM).
const MAX_AUDIO_BYTES: u64 = 5 * 1024 * 1024;
const USER_AGENT: &str = "Nova/1.0";

/// The provider when `ELEVENLABS_API_KEY` is set and non-blank.
pub fn config_from_env() -> Option<elevenlabs::Config> {
    elevenlabs::config_from_env()
}

fn agent() -> ureq::Agent {
    crate::shared::http::config()
        // Non-2xx is a value to classify, not a transport error.
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(Some(REQUEST_TIMEOUT))
        .user_agent(USER_AGENT)
        .build()
        .into()
}

/// Perform exactly one request. The response is returned whatever its status,
/// so the classifier (not the transport) decides what it means.
fn send(request: &SpeechRequest) -> Result<SpeechResponse, String> {
    let agent = agent();
    let mut call = agent.post(&request.url);
    for (name, value) in &request.headers {
        call = call.header(name, value);
    }
    let mut response = call
        .send(request.body.as_str())
        .map_err(|error| format!("request failed ({error})"))?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let mut body = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_AUDIO_BYTES)
        .read_to_end(&mut body)
        .map_err(|error| format!("could not read the audio ({error})"))?;
    Ok(SpeechResponse {
        status,
        content_type,
        body,
    })
}

/// Synthesize the reply with ElevenLabs and return its PCM samples.
pub fn synthesize(config: &elevenlabs::Config, text: &str) -> Result<Vec<f32>, SpeechFailure> {
    synthesize_with(config, text, send)
}

/// As [`synthesize`], discarding the request/result if cancellation lands
/// before or after the network call (no playback is ever started).
pub fn synthesize_cancellable(
    config: &elevenlabs::Config,
    text: &str,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<f32>, SpeechFailure> {
    if cancelled() {
        return Err(SpeechFailure::new(None, "cancelled"));
    }
    let samples = synthesize(config, text)?;
    if cancelled() {
        return Err(SpeechFailure::new(None, "cancelled"));
    }
    Ok(samples)
}

/// [`synthesize`] with the transport injected: one call, classified, no retry.
pub fn synthesize_with(
    config: &elevenlabs::Config,
    text: &str,
    send: impl FnOnce(&SpeechRequest) -> Result<SpeechResponse, String>,
) -> Result<Vec<f32>, SpeechFailure> {
    let request = elevenlabs::speech_request(config, text);
    if request.text.is_empty() {
        return Err(SpeechFailure::new(None, "empty reply text"));
    }
    let response = send(&request).map_err(|detail| SpeechFailure::new(None, detail))?;
    elevenlabs::classify(response)
}

/// Write the samples as a WAV and play them through the shared player. Kokoro
/// does the same with its own 24 kHz samples; the format here is the 22.05 kHz
/// one [`elevenlabs::SAMPLE_RATE`] declares, so no resampling is involved.
pub fn play(samples: &[f32]) -> Result<(), VoiceError> {
    play_cancellable(samples, || false)
}

/// As [`play`], stopping the player promptly when `cancelled` turns true.
pub fn play_cancellable(samples: &[f32], cancelled: impl Fn() -> bool) -> Result<(), VoiceError> {
    if cancelled() {
        return Ok(());
    }
    let player = player::resolve_player()?; // fail fast, before the WAV
    let temp = tempfile::Builder::new()
        .prefix("nova-elevenlabs-")
        .tempdir()
        .map_err(|err| VoiceError::audio_write_failed(&err.to_string()))?;
    let wav = temp.path().join("reply.wav");
    write_wav(&wav, samples)?;
    if cancelled() {
        return Ok(());
    }
    player::play_wav_cancellable(&wav, &player, &cancelled)?; // tempdir cleans up
    Ok(())
}

fn write_wav(path: &Path, samples: &[f32]) -> Result<(), VoiceError> {
    std::fs::write(path, pcm_wav_bytes(samples, elevenlabs::SAMPLE_RATE)?)
        .map_err(|err| VoiceError::audio_write_failed(&err.to_string()))
}

/// Duration of one mouth-envelope frame at ElevenLabs' rate: the same
/// window/hop Kokoro uses, measured at 22.05 kHz instead of 24 kHz, so the
/// waifu lip-syncs to the remote voice exactly as it does to the local one.
pub fn envelope_frame_ms() -> u64 {
    let rate = u64::from(elevenlabs::SAMPLE_RATE);
    (kokoro::ENVELOPE_HOP as u64 * 1_000 + rate / 2) / rate
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use super::*;

    fn config() -> elevenlabs::Config {
        elevenlabs::resolve_config(|name| match name {
            elevenlabs::ENV_API_KEY => Some("k-123".to_owned()),
            _ => None,
        })
        .expect("a configured provider")
    }

    fn audio_response(bytes: &[u8]) -> SpeechResponse {
        SpeechResponse {
            status: 200,
            content_type: Some("audio/pcm".to_owned()),
            body: bytes.to_vec(),
        }
    }

    /// One canned HTTP/1.1 response with a known body length.
    fn response(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
        let mut raw = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(body);
        raw
    }

    /// A listener on a free local port, and its base URL.
    fn listener() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        (listener, url)
    }

    fn accept_one(listener: &TcpListener) -> std::net::TcpStream {
        let deadline = Instant::now() + Duration::from_secs(10);
        let (stream, _) = loop {
            match listener.accept() {
                Ok(pair) => break pair,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("no client connected: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        stream
    }

    /// One whole HTTP request (head plus its declared body) as text.
    fn read_request(stream: &mut std::net::TcpStream) -> String {
        let mut sent = Vec::new();
        let mut byte = [0_u8; 1];
        while !sent.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).unwrap() == 0 {
                break;
            }
            sent.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&sent).into_owned();
        let header_end = sent.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let content_length: usize = head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| value.trim().parse().unwrap())
            .unwrap_or(0);
        let mut chunk = [0_u8; 4096];
        while sent.len() < header_end + content_length {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            sent.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8(sent).unwrap()
    }

    /// Serve one request, returning its base URL and the bytes it carried.
    fn serve(answer: Vec<u8>) -> (String, JoinHandle<String>) {
        let (listener, url) = listener();
        let server = std::thread::spawn(move || {
            let mut stream = accept_one(&listener);
            let sent = read_request(&mut stream);
            stream.write_all(&answer).unwrap();
            sent
        });
        (url, server)
    }

    /// A request aimed at a local server, keeping the wire shape the builder
    /// produced (method, headers, body).
    fn local_request(base: &str, config: &elevenlabs::Config, text: &str) -> SpeechRequest {
        let mut request = elevenlabs::speech_request(config, text);
        request.url = format!("{base}/v1/text-to-speech/voice-x?output_format=pcm_22050");
        request
    }

    #[test]
    fn a_failed_call_is_one_attempt_and_its_reason_survives() {
        let mut calls = 0;
        let failure = synthesize_with(&config(), "hola", |request| {
            calls += 1;
            assert_eq!(request.method, "POST");
            Err("connection refused".to_owned())
        })
        .unwrap_err();
        assert_eq!(calls, 1, "exactly one attempt per reply");
        assert_eq!(failure.status(), None);
        assert_eq!(failure.reason(), "connection refused");
    }

    #[test]
    fn a_reply_that_sanitizes_to_nothing_spends_no_request() {
        let failure = synthesize_with(&config(), "😀 **  **", |_| {
            panic!("no request for text without words")
        })
        .unwrap_err();
        assert_eq!(failure.reason(), "empty reply text");
    }

    #[test]
    fn a_successful_response_becomes_samples() {
        let samples = synthesize_with(&config(), "**hola**", |_| {
            Ok(audio_response(&[0x00, 0x00, 0xff, 0x7f]))
        })
        .unwrap();
        assert_eq!(samples, vec![0.0, 32767.0 / 32768.0]);
    }

    #[test]
    fn http_errors_are_classified_not_retried() {
        let failure = synthesize_with(&config(), "hola", |_| {
            Ok(SpeechResponse {
                status: 401,
                content_type: Some("application/json".to_owned()),
                body: b"{}".to_vec(),
            })
        })
        .unwrap_err();
        assert_eq!(failure.status(), Some(401));
        assert!(failure.reason().contains("Text to Speech permission"));
    }

    /// The real transport: method, URL, key header and JSON body reach the
    /// wire, and the canned 200 becomes samples.
    #[test]
    fn the_built_request_is_what_the_socket_receives() {
        let (base, server) = serve(response("200 OK", "audio/pcm", &[0x00, 0x00, 0xff, 0xff]));
        let request = local_request(&base, &config(), "hola, ¿qué tal?");
        let sent = send(&request).unwrap();
        let samples = elevenlabs::classify(sent).unwrap();
        assert_eq!(samples.len(), 2);

        let wire = server.join().expect("the server thread");
        let head = wire.lines().next().unwrap();
        assert_eq!(
            head,
            "POST /v1/text-to-speech/voice-x?output_format=pcm_22050 HTTP/1.1"
        );
        let lower = wire.to_ascii_lowercase();
        assert!(lower.contains("\r\nxi-api-key: k-123\r\n"), "{wire}");
        assert!(
            lower.contains("\r\ncontent-type: application/json\r\n"),
            "{wire}"
        );
        assert!(
            wire.contains(r#""model_id":"eleven_multilingual_v2""#),
            "{wire}"
        );
        assert!(wire.contains(r#""text":"hola, ¿qué tal?""#), "{wire}");
    }

    /// A 401 from the wire is reported with its status and never with the
    /// body the server chose (which may repeat the key).
    #[test]
    fn a_wire_error_is_reported_without_its_body() {
        let (base, server) = serve(response(
            "401 Unauthorized",
            "application/json",
            br#"{"detail":{"message":"xi-api-key k-123 is not valid"}}"#,
        ));
        let request = local_request(&base, &config(), "hola");
        let failure = elevenlabs::classify(send(&request).unwrap()).unwrap_err();
        let printed = format!("nova: elevenlabs speech failed ({failure}); using kokoro");
        assert_eq!(failure.status(), Some(401));
        assert!(!printed.contains("k-123"), "{printed}");
        assert!(printed.contains("Text to Speech permission"), "{printed}");
        let _ = server.join().expect("the server thread");
    }

    #[test]
    fn the_envelope_frame_is_measured_at_the_remote_rate() {
        assert_eq!(elevenlabs::SAMPLE_RATE, 22_050);
        assert_eq!(envelope_frame_ms(), 23);
        assert_ne!(
            envelope_frame_ms(),
            super::super::kokoro::envelope_frame_ms(),
            "each voice measures its own rate"
        );
    }

    #[test]
    fn the_wav_carries_the_remote_samples_at_the_remote_rate() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("reply.wav");
        let samples = vec![0.0_f32, 0.5, -0.5, 0.25];
        write_wav(&wav, &samples).unwrap();
        let bytes = std::fs::read(&wav).unwrap();
        assert_eq!(
            gentle_core::voice::wav_frame_count(&bytes),
            Some(samples.len())
        );
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            22_050
        );
    }

    /// Live: one real request with the user's key, through this module's own
    /// path. Needs `ELEVENLABS_API_KEY` in the environment (the wrapper that
    /// sources `~/.config/nova/api.env` puts it there).
    #[test]
    #[ignore = "live: needs the user's ELEVENLABS_API_KEY and outbound network"]
    fn live_spanish_sentence_comes_back_as_pcm() {
        let config = config_from_env().expect("ELEVENLABS_API_KEY must be set for the live test");
        eprintln!(
            "live elevenlabs: voice {} model {} format {}",
            config.voice_id(),
            config.model_id(),
            elevenlabs::OUTPUT_FORMAT
        );
        let samples = synthesize(
            &config,
            "**Hola**, ¿me escuchas bien? Esta es la voz remota de Nova.",
        )
        .expect("the live call must answer with audio");
        let seconds = samples.len() as f64 / f64::from(elevenlabs::SAMPLE_RATE);
        eprintln!(
            "live elevenlabs: {} samples, {seconds:.2}s at {} Hz",
            samples.len(),
            elevenlabs::SAMPLE_RATE
        );
        assert!(seconds > 0.5, "duration {seconds:.2}s must exceed 0.5s");
        assert!(
            samples.iter().any(|sample| sample.abs() > 0.01),
            "the audio must not be silence"
        );

        // The WAV the player receives: a real file, at the locked rate. It is
        // left behind (a unique name, outside the repository) so the round can
        // be heard and checked with `file` after the test.
        let wav =
            std::env::temp_dir().join(format!("nova-elevenlabs-live-{}.wav", std::process::id()));
        write_wav(&wav, &samples).expect("the live WAV must be written");
        let bytes = std::fs::read(&wav).expect("the live WAV must be readable");
        eprintln!(
            "live elevenlabs: wrote {} at {}",
            bytes.len(),
            wav.display()
        );
    }
}
