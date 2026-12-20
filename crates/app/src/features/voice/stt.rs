//! Local speech-to-text (port of `ana/voice/stt.py`): 16 kHz mono S16 capture
//! via `pw-record`/`arecord` and transcription via `voxtype transcribe`.
//!
//! The two-Enter REPL UX belongs to T7; this module exposes the primitives
//! plus an explicit `Recorder::stop()` handle. Stopping sends SIGINT so the
//! recorder finalizes its WAV header (ALSA), then reaps the child.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gentle_core::voice::{
    ENV_MIC_DEVICE, ENV_STT_API_URL, VoiceError, config_from_env, wav_frame_count,
};
use regex::Regex;

use super::player::which;

/// A running recording. Dropping it without `stop` leaves the recorder
/// running on purpose: callers own the stop decision (T5's hotkey).
pub struct Recorder {
    child: Child,
    recorder: String,
    out: PathBuf,
    limit: Duration,
    /// Whether to mute the system source for other apps while recording.
    mute_others: bool,
}

impl Recorder {
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// Interrupt the recorder, wait up to 10 s for it to finalize the WAV,
    /// then verify that a file was written.
    pub fn stop(mut self) -> Result<PathBuf, VoiceError> {
        interrupt(&mut self.child);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut status_code = None;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    status_code = status.code();
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = self.child.kill();
                        if let Ok(status) = self.child.wait() {
                            status_code = status.code();
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
        // Reactivate the system source for other apps once Nova's capture ends.
        if self.mute_others {
            let _ = mute_source(false);
        }
        if !self.out.is_file() {
            return Err(VoiceError::recording_incomplete(
                &self.recorder,
                status_code.unwrap_or(-1),
            ));
        }
        Ok(self.out)
    }
}

#[cfg(unix)]
fn interrupt(child: &mut Child) {
    // arecord needs SIGINT (not SIGKILL) to finalize the WAV header.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
}

#[cfg(not(unix))]
fn interrupt(child: &mut Child) {
    let _ = child.kill();
}

fn is_alsa_named(source: &str) -> bool {
    const PREFIXES: [&str; 6] = [
        "hw:",
        "plug:",
        "sysdefault:",
        "front:",
        "surround:",
        "phys:",
    ];
    PREFIXES.iter().any(|prefix| source.starts_with(prefix))
        || matches!(source, "pulse" | "pipewire")
}

/// The exact recorder argv for a source, mirroring Ana's `_record_cmd`.
/// PipeWire node names use `pw-record --target`; ALSA-style names use
/// `arecord -D`. A 16 kHz mono S16 WAV is requested in both cases.
pub fn recorder_argv(
    out: &Path,
    source: &str,
    has_pw_record: bool,
    has_arecord: bool,
) -> Option<Vec<String>> {
    let source = source.trim();
    let name = out.display().to_string();
    let pw = |target: Option<&str>| {
        let mut argv = vec!["pw-record".to_owned()];
        if let Some(target) = target {
            argv.extend(["--target".to_owned(), target.to_owned()]);
        }
        argv.extend([
            "--rate".to_owned(),
            "16000".to_owned(),
            "--channels".to_owned(),
            "1".to_owned(),
            name.clone(),
        ]);
        argv
    };
    let arecord = |device: Option<&str>| {
        let mut argv = vec!["arecord".to_owned()];
        if let Some(device) = device {
            argv.extend(["-D".to_owned(), device.to_owned()]);
        }
        argv.extend([
            "-f".to_owned(),
            "S16_LE".to_owned(),
            "-r".to_owned(),
            "16000".to_owned(),
            "-q".to_owned(),
            name.clone(),
        ]);
        argv
    };

    if is_alsa_named(source) {
        if has_arecord {
            Some(arecord((source != "default").then_some(source)))
        } else if has_pw_record {
            Some(pw(Some(source)))
        } else {
            None
        }
    } else if has_pw_record {
        Some(pw((!source.is_empty()).then_some(source)))
    } else if has_arecord {
        Some(arecord(None))
    } else {
        None
    }
}

/// The round's WAV path is fixed, so a recorder that never writes (a press
/// shorter than the device takes to open it, a busy source) must not leave
/// the previous round's audio to be transcribed as this press's words.
/// Clearing it before the child starts is what makes `Recorder::stop`'s
/// `is_file` check mean "this recording wrote something".
fn clear_previous_recording(out: &Path) {
    let _ = std::fs::remove_file(out);
}

/// Capture source: `$NOVA_MIC_DEVICE`, else `pactl get-default-source`, else
/// "default" (ALSA's default device).
pub fn capture_source() -> String {
    if let Some(env) = std::env::var(ENV_MIC_DEVICE)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return env;
    }
    let output = Command::new("pactl")
        .arg("get-default-source")
        .output()
        .ok()
        .filter(|output| output.status.success());
    output
        .and_then(|output| {
            String::from_utf8(output.stdout)
                .ok()
                .map(|text| text.trim().to_owned())
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "default".to_owned())
}

/// Start a recording; call `Recorder::stop()` when the user releases the
/// hotkey or the timeout fires. When `mute_others` is true, the system
/// source is muted for other apps (Discord, etc.) before capture starts and
/// reactivated once it ends, so they don't hear what the user says to Nova.
/// When `mic_hw_device` is set, capture goes straight to that hardware
/// device (`arecord -D hw:X`) instead of the system source, so Nova keeps
/// hearing the microphone while other apps are muted.
pub fn start_recording(
    out: &Path,
    max_seconds: Option<f32>,
    mute_others: bool,
) -> Result<Recorder, VoiceError> {
    let config = config_from_env()?;
    let limit = max_seconds.unwrap_or(config.max_seconds);
    let hw_device = config.mic_hw_device.as_deref();

    // Mute the system source for other apps before we start capturing.
    if mute_others {
        mute_source(true)?;
    }

    let source = capture_source();
    let argv = match hw_device {
        Some(hw) => {
            let mut argv = vec!["arecord".to_owned()];
            argv.extend([
                "-D".to_owned(),
                hw.to_owned(),
                "-f".to_owned(),
                "S16_LE".to_owned(),
                "-r".to_owned(),
                "16000".to_owned(),
                "-q".to_owned(),
                out.display().to_string(),
            ]);
            Some(argv)
        }
        None => recorder_argv(
            out,
            &source,
            which("pw-record").is_some(),
            which("arecord").is_some(),
        ),
    }
    .ok_or_else(VoiceError::no_recorder)?;
    let recorder = argv[0].clone();
    clear_previous_recording(out);
    let child = Command::new(&argv[0])
        .args(&argv[1..])
        .spawn()
        .map_err(|err| {
            // Unmute if we won't be recording after all.
            let _ = mute_source(false);
            VoiceError::recording_failed(&recorder, &err.to_string())
        })?;
    Ok(Recorder {
        child,
        recorder,
        out: out.to_path_buf(),
        limit: Duration::from_secs_f32(limit.max(0.0)),
        mute_others,
    })
}

/// Mute or unmute the default audio source with `pactl`, so other apps
/// (Discord, etc.) don't hear what the user says to Nova while recording.
/// Only relevant on Linux with PipeWire/PulseAudio.
fn mute_source(mute: bool) -> Result<(), VoiceError> {
    let value = if mute { "1" } else { "0" };
    let output = Command::new("pactl")
        .arg("set-source-mute")
        .arg("@DEFAULT_SOURCE@")
        .arg(value)
        .output()
        .map_err(|err| VoiceError::new(format!("pactl set-source-mute failed ({err})")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(VoiceError::new(format!(
            "pactl set-source-mute {value} failed: {stderr}"
        )));
    }
    Ok(())
}

/// Default stop callback: sleep for the whole cap, then return false (the
/// timeout branch). T7 supplies a real press/release callback instead.
pub fn wait_for_limit(timeout: Duration) -> bool {
    std::thread::sleep(timeout);
    false
}

pub fn record_to_wav(
    out: &Path,
    max_seconds: Option<f32>,
    stop: impl Fn(Duration) -> bool,
    mute_others: bool,
) -> Result<PathBuf, VoiceError> {
    let recorder = start_recording(out, max_seconds, mute_others)?;
    let _ = stop(recorder.limit());
    recorder.stop()
}

/// Last non-empty stdout line with ANSI colour codes removed: voxtype prints
/// progress logs around the transcript.
pub fn last_stdout_line(text: &str) -> String {
    static ANSI: OnceLock<Regex> = OnceLock::new();
    let clean = ANSI
        .get_or_init(|| Regex::new(r"\x1b\[[0-9;]*m").unwrap())
        .replace_all(text, "");
    clean
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("")
        .to_owned()
}

/// voxtype's stdout notice when the VAD found no speech. It is a status
/// line, never the user's words, and must not reach the LLM.
const VOXTYPE_NO_SPEECH: &str = "No speech detected";

/// Transcribe with an explicit binary (test seam). A zero-frame WAV returns
/// "" without spawning voxtype; a failing exit status becomes `VoiceError`
/// with voxtype's final stderr line.
pub fn transcribe_with(wav: &Path, binary: &Path) -> Result<String, VoiceError> {
    if let Ok(bytes) = std::fs::read(wav)
        && wav_frame_count(&bytes) == Some(0)
    {
        return Ok(String::new());
    }
    let output = Command::new(binary)
        .arg("transcribe")
        .arg(wav)
        .output()
        .map_err(|err| VoiceError::new(format!("voxtype transcribe failed ({err})")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().map(str::trim).rfind(|line| !line.is_empty());
        return Err(VoiceError::voxtype_failed(
            output.status.code().unwrap_or(-1),
            detail,
        ));
    }
    let transcript = last_stdout_line(&String::from_utf8_lossy(&output.stdout));
    if transcript.starts_with(VOXTYPE_NO_SPEECH) {
        return Ok(String::new());
    }
    Ok(transcript)
}

pub fn transcribe(wav: &Path) -> Result<String, VoiceError> {
    let binary = which("voxtype").ok_or_else(VoiceError::voxtype_missing)?;
    transcribe_with(wav, &binary)
}

/// Transcribe via a remote STT API (S14 optional): sends the WAV to
/// NOVA_STT_API_URL and returns the transcribed text from the response body.
/// Falls back to an empty string on any transport error so voxtype stays
/// usable as the local fallback.
pub fn transcribe_api(wav: &Path) -> Result<String, VoiceError> {
    let url = std::env::var(ENV_STT_API_URL)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| VoiceError::new("NOVA_STT_API_URL is not set"))?;
    let bytes =
        std::fs::read(wav).map_err(|err| VoiceError::new(format!("failed to read WAV ({err})")))?;
    let agent: ureq::Agent = crate::shared::http::config().build().into();
    let mut call = agent.post(&url);
    call = call.header("Content-Type", "audio/wav");
    call = call.header("User-Agent", "Nova/1.0");
    let mut response = call
        .send(bytes)
        .map_err(|err| VoiceError::new(format!("STT API request failed ({err})")))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(VoiceError::new(format!("STT API returned HTTP {}", status)));
    }
    let mut body_bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .read_to_end(&mut body_bytes)
        .map_err(|err| VoiceError::new(format!("failed to read STT API response ({err})")))?;
    let body_text = String::from_utf8_lossy(&body_bytes).to_string();
    let value: serde_json::Value = serde_json::from_str(&body_text)
        .map_err(|err| VoiceError::new(format!("STT API returned invalid JSON ({err})")))?;
    let text = value
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    Ok(text)
}

pub fn record_and_transcribe(out: &Path, max_seconds: Option<f32>) -> Result<String, VoiceError> {
    let config = config_from_env()?;
    if !config.enabled {
        return Ok(String::new());
    }
    let wav = record_to_wav(out, max_seconds, wait_for_limit, config.mute_others)?;
    if let Some(_url) = &config.stt_api_url {
        transcribe_api(&wav)
    } else {
        transcribe(&wav)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voxtype_failure_becomes_voice_error() {
        let binary = Path::new("/usr/bin/voxtype");
        if !binary.exists() {
            return;
        }
        let err = transcribe_with(Path::new("/tmp/nova-definitely-missing.wav"), binary)
            .expect_err("a missing file must fail");
        assert!(
            err.message().contains("voxtype transcribe failed (exit 1)"),
            "{err}"
        );
        assert!(err.message().contains("No such file or directory"), "{err}");
    }

    #[test]
    fn last_stdout_line_strips_ansi_and_blank_lines() {
        assert_eq!(
            last_stdout_line("Cargando...\n\u{1b}[32m Hola mundo \u{1b}[0m\n\n"),
            "Hola mundo"
        );
        assert_eq!(last_stdout_line("\n\n"), "");
    }

    // The fake voxtype is a `#!/bin/sh` script, so these tests only run on
    // unix; a shebang script cannot be spawned on Windows.
    #[cfg(unix)]
    #[test]
    fn transcribe_takes_last_stdout_line() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-voxtype");
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf 'cargando\\n\\033[32m hola mundo \\033[0m\\n\\n'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            transcribe_with(Path::new("/tmp/any.wav"), &script).unwrap(),
            "hola mundo"
        );
    }

    #[cfg(unix)]
    #[test]
    fn voxtype_no_speech_notice_is_not_a_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-voxtype");
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf 'No speech detected, skipping transcription.\\n'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            transcribe_with(Path::new("/tmp/any.wav"), &script).unwrap(),
            "",
            "voxtype's no-speech notice must not become a transcript"
        );
    }

    #[test]
    fn a_previous_rounds_wav_never_survives_into_the_next_press() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("nova-push-to-talk.wav");
        std::fs::write(&out, b"last round's words").unwrap();
        clear_previous_recording(&out);
        assert!(
            !out.exists(),
            "the previous round's audio must be gone before the recorder starts"
        );
        // A missing file is the normal case for a first press: no error.
        clear_previous_recording(&out);
        assert!(!out.exists());
    }

    #[test]
    fn recorder_argv_matches_pipewire_and_alsa_paths() {
        let out = Path::new("/tmp/take.wav");
        assert_eq!(
            recorder_argv(out, "alsa_input.usb-mic.mono-fallback", true, true),
            Some(vec![
                "pw-record".into(),
                "--target".into(),
                "alsa_input.usb-mic.mono-fallback".into(),
                "--rate".into(),
                "16000".into(),
                "--channels".into(),
                "1".into(),
                "/tmp/take.wav".into(),
            ])
        );
        assert_eq!(
            recorder_argv(out, "default", false, true),
            Some(vec![
                "arecord".into(),
                "-f".into(),
                "S16_LE".into(),
                "-r".into(),
                "16000".into(),
                "-q".into(),
                "/tmp/take.wav".into(),
            ])
        );
        assert_eq!(
            recorder_argv(out, "hw:0", true, true),
            Some(vec![
                "arecord".into(),
                "-D".into(),
                "hw:0".into(),
                "-f".into(),
                "S16_LE".into(),
                "-r".into(),
                "16000".into(),
                "-q".into(),
                "/tmp/take.wav".into(),
            ])
        );
        assert_eq!(recorder_argv(out, "default", false, false), None);
    }
}
