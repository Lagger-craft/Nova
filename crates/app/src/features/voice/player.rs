//! Shared paplay → aplay playback (port of `ana/voice/tts.py`).
//!
//! Effect module: PATH lookup and subprocess spawning live here, never in
//! `gentle_core::voice`. `find_player_with` is the test seam.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use gentle_core::voice::VoiceError;

/// Resolve the audio player: paplay (PipeWire/PulseAudio) first, then aplay
/// (ALSA). Raises the shared `VoiceError` when neither is installed.
pub fn find_player_with(lookup: impl Fn(&str) -> Option<PathBuf>) -> Result<PathBuf, VoiceError> {
    lookup("paplay")
        .or_else(|| lookup("aplay"))
        .ok_or_else(VoiceError::no_player)
}

/// Locate a binary on PATH (used by the player, recorder and voxtype).
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

pub fn resolve_player() -> Result<PathBuf, VoiceError> {
    find_player_with(which)
}

/// Play a WAV through an already resolved player. `run` is the subprocess
/// seam; a failing exit status becomes `VoiceError`, never a raw error.
pub fn play_wav_with(
    wav: &Path,
    player: &Path,
    run: impl FnOnce(&Path, &Path) -> std::io::Result<ExitStatus>,
) -> Result<(), VoiceError> {
    let name = player.display().to_string();
    match run(player, wav) {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(VoiceError::playback_failed(
            &name,
            status.code().unwrap_or(-1),
        )),
        Err(err) => Err(VoiceError::new(format!("playback failed ({name}: {err})"))),
    }
}

/// The outcome of one playback request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Played {
    Completed,
    Cancelled,
}

/// The child currently playing, so another thread (recording start or a
/// newer reply) can hard-stop it. Serialized speech keeps at most one alive.
static ACTIVE_PLAYER: Mutex<Option<Child>> = Mutex::new(None);

fn active_player() -> std::sync::MutexGuard<'static, Option<Child>> {
    ACTIVE_PLAYER
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// Kill the current playback immediately (recording start / newer speech).
pub fn stop_playback() {
    let mut slot = active_player();
    if let Some(mut child) = slot.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Play `wav` while polling `cancelled`; cancellation or [`stop_playback`]
/// kills the child promptly instead of waiting for the whole audio to end.
pub fn play_wav_cancellable(
    wav: &Path,
    player: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<Played, VoiceError> {
    if cancelled() {
        return Ok(Played::Cancelled);
    }
    let name = player.display().to_string();
    let child = Command::new(player)
        .arg(wav)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| VoiceError::new(format!("playback failed ({name}: {err})")))?;
    {
        let mut slot = active_player();
        if let Some(mut previous) = slot.take() {
            let _ = previous.kill();
            let _ = previous.wait();
        }
        *slot = Some(child);
    }
    loop {
        if cancelled() {
            stop_playback();
            return Ok(Played::Cancelled);
        }
        let waited = {
            let mut slot = active_player();
            let Some(child) = slot.as_mut() else {
                // `stop_playback` took it: hard stop from another thread.
                return Ok(Played::Cancelled);
            };
            child.try_wait()
        };
        match waited {
            Ok(Some(status)) => {
                active_player().take();
                if status.success() {
                    return Ok(Played::Completed);
                }
                return Err(VoiceError::playback_failed(
                    &name,
                    status.code().unwrap_or(-1),
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(err) => {
                active_player().take();
                return Err(VoiceError::new(format!("playback failed ({name}: {err})")));
            }
        }
    }
}

pub fn play_wav(wav: &Path, player: &Path) -> Result<(), VoiceError> {
    play_wav_cancellable(wav, player, || false).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_lookup_prefers_paplay_then_aplay() {
        let player = PathBuf::from("/usr/bin/paplay");
        let found = find_player_with(|name| match name {
            "paplay" => Some(player.clone()),
            "aplay" => Some(PathBuf::from("/usr/bin/aplay")),
            _ => None,
        })
        .unwrap();
        assert_eq!(found, player);

        let found = find_player_with(|name| match name {
            "paplay" => None,
            "aplay" => Some(PathBuf::from("/usr/bin/aplay")),
            _ => None,
        })
        .unwrap();
        assert_eq!(found, PathBuf::from("/usr/bin/aplay"));

        assert_eq!(
            find_player_with(|_| None).unwrap_err().message(),
            VoiceError::no_player().message()
        );
    }

    #[cfg(unix)]
    #[test]
    fn cancellable_playback_stops_promptly_when_cancelled_or_stopped() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let player = dir.path().join("fake-player");
        std::fs::write(&player, "#!/bin/sh\nsleep 5\n").unwrap();
        std::fs::set_permissions(&player, std::fs::Permissions::from_mode(0o755)).unwrap();
        let wav = dir.path().join("reply.wav");
        std::fs::write(&wav, b"RIFF").unwrap();

        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            flag.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let played =
            play_wav_cancellable(&wav, &player, || cancelled.load(Ordering::Acquire)).unwrap();
        trigger.join().unwrap();
        assert_eq!(played, Played::Cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "closure cancellation took {:?}",
            started.elapsed()
        );

        // Recording start calls stop_playback from another thread: hard stop.
        let trigger = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(60));
            stop_playback();
        });
        let started = Instant::now();
        let played = play_wav_cancellable(&wav, &player, || false).unwrap();
        trigger.join().unwrap();
        assert_eq!(played, Played::Cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "external hard stop took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn playback_failure_is_a_voice_error() {
        let status = Command::new("false").status().unwrap();
        let err = play_wav_with(
            Path::new("/tmp/reply.wav"),
            Path::new("/usr/bin/paplay"),
            |_, _| Ok(status),
        )
        .unwrap_err();
        assert!(
            err.message()
                .contains("playback failed (/usr/bin/paplay exit 1)"),
            "{err}"
        );
    }
}
