//! Which reply-speech providers are enabled (Configuration › Integrations ›
//! Voice).
//!
//! Reply speech runs on its own worker thread with no GPUI context, so the
//! switches live in process-wide atomics, like the recording flag in
//! `voice/mod.rs`. The choice persists in `<app data dir>/settings.json` as
//! `ttsKokoro`, `ttsElevenlabs` and `ttsXtts` (opt-in slow local voice,
//! default off), plus the string `ttsXttsVoice` naming a reference clip stem.
//! A missing file or missing key defaults Kokoro and ElevenLabs to on and
//! XTTS to off; an unreadable or non-boolean store keeps Kokoro on and turns
//! ElevenLabs and XTTS off, so a corrupt store never sends reply text to the
//! cloud or starts the slow local model against the user's choice. A failed
//! save leaves the switch where it was.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::shared::themes;

const KOKORO_KEY: &str = "ttsKokoro";
const ELEVENLABS_KEY: &str = "ttsElevenlabs";
const XTTS_KEY: &str = "ttsXtts";
const XTTS_VOICE_KEY: &str = "ttsXttsVoice";

static KOKORO: AtomicBool = AtomicBool::new(true);
static ELEVENLABS: AtomicBool = AtomicBool::new(true);
static XTTS: AtomicBool = AtomicBool::new(false);

/// What the settings file says about one switch: the saved value, nothing
/// saved yet, or a store that exists but cannot be read as a boolean.
enum Saved {
    Value(bool),
    Absent,
    Invalid(String),
}

/// A missing file or missing key is `Absent`; an unreadable file, malformed
/// JSON, a non-object root or a non-boolean value is `Invalid` with the
/// reason for the log.
fn read_saved(path: &Path, key: &str) -> Saved {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Saved::Absent,
        Err(err) => return Saved::Invalid(err.to_string()),
    };
    match serde_json::from_str::<Value>(&text) {
        Err(err) => Saved::Invalid(format!("not valid JSON: {err}")),
        Ok(Value::Object(map)) => match map.get(key) {
            None => Saved::Absent,
            Some(Value::Bool(on)) => Saved::Value(*on),
            Some(_) => Saved::Invalid("not a boolean".into()),
        },
        Ok(_) => Saved::Invalid("not a JSON object".into()),
    }
}

/// The switch for `key`: `on_when_absent` when nothing was ever saved, the
/// saved value otherwise, and `on_when_invalid` for a broken store —
/// ElevenLabs passes false so a store it cannot read never re-enables the
/// cloud provider, Kokoro passes true because local synthesis carries no such
/// risk, and XTTS (opt-in slow mode) defaults off either way.
fn read_enabled(path: &Path, key: &str, on_when_absent: bool, on_when_invalid: bool) -> bool {
    match read_saved(path, key) {
        Saved::Value(on) => on,
        Saved::Absent => on_when_absent,
        Saved::Invalid(reason) => {
            eprintln!("nova: settings store: {key} is {reason}; defaulting to {on_when_invalid}");
            on_when_invalid
        }
    }
}

/// Persist `key = on` into `path` and only then flip `flag`, so the UI —
/// which re-reads the flag on notify — never shows a change that did not
/// save; a failed write keeps the old value and is logged.
fn persist_at(flag: &AtomicBool, key: &str, on: bool, path: Option<&Path>) {
    match path {
        Some(path) => match themes::write_key(path, key, Value::Bool(on)) {
            Ok(()) => flag.store(on, Ordering::Release),
            Err(err) => eprintln!("nova: could not save {key}: {err}"),
        },
        None => {
            // No store at all: the session flag is the only place left.
            eprintln!("nova: no settings store; {key} applies to this session only");
            flag.store(on, Ordering::Release);
        }
    }
}

fn read_switches(path: &Path) -> (bool, bool) {
    (
        read_enabled(path, KOKORO_KEY, true, true),
        read_enabled(path, ELEVENLABS_KEY, true, false),
    )
}

fn read_xtts_enabled(path: &Path) -> bool {
    read_enabled(path, XTTS_KEY, false, false)
}

/// `ttsXttsVoice` holds a reference clip stem inside `<app data dir>/voice-refs/`;
/// anything but a non-empty string is unset.
fn read_xtts_voice(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let stem = value.get(XTTS_VOICE_KEY)?.as_str()?.trim();
    (!stem.is_empty()).then(|| stem.to_owned())
}

fn load_from(path: &Path) {
    let (kokoro, elevenlabs) = read_switches(path);
    KOKORO.store(kokoro, Ordering::Release);
    ELEVENLABS.store(elevenlabs, Ordering::Release);
    XTTS.store(read_xtts_enabled(path), Ordering::Release);
}

/// Read the saved switches at startup; no settings file keeps Kokoro and
/// ElevenLabs on and XTTS off.
pub fn init() {
    match themes::store_path() {
        Some(path) => load_from(&path),
        None => {
            KOKORO.store(true, Ordering::Release);
            ELEVENLABS.store(true, Ordering::Release);
            XTTS.store(false, Ordering::Release);
        }
    }
}

pub fn kokoro_enabled() -> bool {
    KOKORO.load(Ordering::Acquire)
}

pub fn elevenlabs_enabled() -> bool {
    ELEVENLABS.load(Ordering::Acquire)
}

pub fn xtts_enabled() -> bool {
    XTTS.load(Ordering::Acquire)
}

/// The configured reference clip stem (`ttsXttsVoice`), if any.
pub fn xtts_voice() -> Option<String> {
    themes::store_path().as_deref().and_then(read_xtts_voice)
}

pub fn set_kokoro(on: bool) {
    persist_at(&KOKORO, KOKORO_KEY, on, themes::store_path().as_deref());
}

pub fn set_elevenlabs(on: bool) {
    persist_at(
        &ELEVENLABS,
        ELEVENLABS_KEY,
        on,
        themes::store_path().as_deref(),
    );
}

pub fn set_xtts(on: bool) {
    persist_at(&XTTS, XTTS_KEY, on, themes::store_path().as_deref());
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{
        ELEVENLABS_KEY, KOKORO_KEY, Saved, XTTS_KEY, persist_at, read_saved, read_switches,
        read_xtts_enabled, read_xtts_voice,
    };

    #[test]
    fn a_fresh_store_defaults_both_switches_on() {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = dir.path().join("settings.json");
        assert_eq!(read_switches(&settings), (true, true));

        std::fs::write(&settings, r#"{"theme": "Gentle"}"#).expect("write settings");
        assert_eq!(read_switches(&settings), (true, true));
    }

    #[test]
    fn a_broken_store_keeps_kokoro_on_and_turns_elevenlabs_off() {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = dir.path().join("settings.json");

        std::fs::write(&settings, r#"{"ttsKokoro": "off", "ttsElevenlabs": 0}"#)
            .expect("write settings");
        assert_eq!(read_switches(&settings), (true, false));

        std::fs::write(&settings, r#"{not json"#).expect("write malformed settings");
        assert_eq!(read_switches(&settings), (true, false));
        assert!(matches!(
            read_saved(&settings, ELEVENLABS_KEY),
            Saved::Invalid(_)
        ));
    }

    #[test]
    fn switches_persist_roundtrip_and_keep_other_settings() {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = dir.path().join("settings.json");
        std::fs::write(&settings, r#"{"theme": "Gentle"}"#).expect("write settings");

        let kokoro = AtomicBool::new(true);
        persist_at(&kokoro, KOKORO_KEY, false, Some(&settings));
        assert!(!kokoro.load(Ordering::Acquire));

        let elevenlabs = AtomicBool::new(true);
        persist_at(&elevenlabs, ELEVENLABS_KEY, false, Some(&settings));
        assert!(!elevenlabs.load(Ordering::Acquire));
        assert_eq!(read_switches(&settings), (false, false));

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).expect("read settings"))
                .expect("parse settings");
        assert_eq!(saved.get("theme").and_then(|v| v.as_str()), Some("Gentle"));

        persist_at(&kokoro, KOKORO_KEY, true, Some(&settings));
        assert!(kokoro.load(Ordering::Acquire));
        assert_eq!(read_switches(&settings), (true, false));
    }

    #[test]
    fn a_failed_save_never_flips_the_switch() {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = dir.path().join("settings.json");
        std::fs::create_dir(&settings).expect("create directory at settings path");

        let flag = AtomicBool::new(true);
        persist_at(&flag, ELEVENLABS_KEY, false, Some(&settings));
        assert!(flag.load(Ordering::Acquire));

        let xtts = AtomicBool::new(false);
        persist_at(&xtts, XTTS_KEY, true, Some(&settings));
        assert!(!xtts.load(Ordering::Acquire));
    }

    #[test]
    fn xtts_defaults_off_when_absent_or_non_boolean_while_the_others_stay_on() {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = dir.path().join("settings.json");
        assert_eq!(read_switches(&settings), (true, true));
        assert!(!read_xtts_enabled(&settings));

        std::fs::write(&settings, r#"{"theme": "Gentle"}"#).expect("write settings");
        assert_eq!(read_switches(&settings), (true, true));
        assert!(!read_xtts_enabled(&settings));

        std::fs::write(&settings, r#"{"ttsXtts": "on"}"#).expect("write settings");
        assert!(!read_xtts_enabled(&settings));

        std::fs::write(&settings, r#"{"ttsXtts": true}"#).expect("write settings");
        assert!(read_xtts_enabled(&settings));

        std::fs::write(&settings, r#"{not json"#).expect("write malformed settings");
        assert!(!read_xtts_enabled(&settings));
    }

    #[test]
    fn xtts_persists_roundtrip_and_keeps_other_settings() {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = dir.path().join("settings.json");
        std::fs::write(&settings, r#"{"theme": "Gentle", "ttsKokoro": false}"#)
            .expect("write settings");

        let xtts = AtomicBool::new(false);
        persist_at(&xtts, XTTS_KEY, true, Some(&settings));
        assert!(xtts.load(Ordering::Acquire));
        assert!(read_xtts_enabled(&settings));

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).expect("read settings"))
                .expect("parse settings");
        assert_eq!(saved["theme"], "Gentle");
        assert_eq!(saved["ttsKokoro"], false);

        persist_at(&xtts, XTTS_KEY, false, Some(&settings));
        assert!(!xtts.load(Ordering::Acquire));
        assert!(!read_xtts_enabled(&settings));
    }

    #[test]
    fn xtts_voice_reads_only_a_non_empty_string_setting() {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = dir.path().join("settings.json");
        assert_eq!(read_xtts_voice(&settings), None);

        std::fs::write(&settings, r#"{"ttsXttsVoice": 7}"#).expect("write settings");
        assert_eq!(read_xtts_voice(&settings), None);

        std::fs::write(&settings, r#"{"ttsXttsVoice": "  rem  "}"#).expect("write settings");
        assert_eq!(read_xtts_voice(&settings).as_deref(), Some("rem"));

        std::fs::write(&settings, r#"{"ttsXttsVoice": "   "}"#).expect("write settings");
        assert_eq!(read_xtts_voice(&settings), None);

        std::fs::write(&settings, r#"{not json"#).expect("write malformed settings");
        assert_eq!(read_xtts_voice(&settings), None);
    }
}
