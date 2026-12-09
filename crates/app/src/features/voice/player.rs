//! Shared paplay → aplay playback (port of `ana/voice/tts.py`).
//!
//! Effect module: PATH lookup and subprocess spawning live here, never in
//! `gentle_core::voice`. `find_player_with` is the test seam.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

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

pub fn play_wav(wav: &Path, player: &Path) -> Result<(), VoiceError> {
    play_wav_with(wav, player, |player, wav| {
        Command::new(player).arg(wav).status()
    })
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
