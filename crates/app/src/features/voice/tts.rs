//! Which reply-speech providers are enabled (Configuration › Integrations ›
//! Voice).
//!
//! Reply speech runs on its own worker thread with no GPUI context, so the
//! switches live in process-wide atomics, like the recording flag in
//! `voice/mod.rs`. The choice persists in `<app data dir>/settings.json` as
//! `ttsKokoro` and `ttsElevenlabs`. A missing file or missing key defaults
//! both to on; an unreadable or non-boolean store keeps Kokoro on and turns
//! ElevenLabs off, so a corrupt store never sends reply text to the cloud
//! against the user's choice. A failed save leaves the switch where it was.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::shared::themes;

const KOKORO_KEY: &str = "ttsKokoro";
const ELEVENLABS_KEY: &str = "ttsElevenlabs";

static KOKORO: AtomicBool = AtomicBool::new(true);
static ELEVENLABS: AtomicBool = AtomicBool::new(true);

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

/// The switch for `key`: on when nothing was ever saved, the saved value
/// otherwise, and `on_when_invalid` for a broken store — ElevenLabs passes
/// false so a store it cannot read never re-enables the cloud provider,
/// Kokoro passes true because local synthesis carries no such risk.
fn read_enabled(path: &Path, key: &str, on_when_invalid: bool) -> bool {
    match read_saved(path, key) {
        Saved::Value(on) => on,
        Saved::Absent => true,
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
        read_enabled(path, KOKORO_KEY, true),
        read_enabled(path, ELEVENLABS_KEY, false),
    )
}

fn load_from(path: &Path) {
    let (kokoro, elevenlabs) = read_switches(path);
    KOKORO.store(kokoro, Ordering::Release);
    ELEVENLABS.store(elevenlabs, Ordering::Release);
}

/// Read the saved switches at startup; no settings file keeps both on.
pub fn init() {
    match themes::store_path() {
        Some(path) => load_from(&path),
        None => {
            KOKORO.store(true, Ordering::Release);
            ELEVENLABS.store(true, Ordering::Release);
        }
    }
}

pub fn kokoro_enabled() -> bool {
    KOKORO.load(Ordering::Acquire)
}

pub fn elevenlabs_enabled() -> bool {
    ELEVENLABS.load(Ordering::Acquire)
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{ELEVENLABS_KEY, KOKORO_KEY, Saved, persist_at, read_saved, read_switches};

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
    }
}
