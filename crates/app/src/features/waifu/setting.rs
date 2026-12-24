//! Whether the waifu overlay shows and whether the character page opens at
//! launch, saved in the app's `settings.json` under [`SETTINGS_KEY`] and
//! [`OPEN_ON_START_KEY`]. Pure parsing and encoding, so the default and the
//! edge cases are tested without a GPUI app.

use serde_json::Value;

/// Key of the app's `settings.json`.
pub const SETTINGS_KEY: &str = "showWaifuOverlay";

/// Whether the persisted app settings JSON shows the overlay: on unless the
/// setting is a literal `false`; absent, invalid or any other value keeps
/// today's behavior (shown).
pub fn parse_shown(settings_json: &str) -> bool {
    serde_json::from_str::<Value>(settings_json)
        .ok()
        .and_then(|value| value.get(SETTINGS_KEY).and_then(Value::as_bool))
        .unwrap_or(true)
}

/// The settings value written under [`SETTINGS_KEY`].
pub fn encode_shown(shown: bool) -> Value {
    Value::Bool(shown)
}

/// Key of the app's `settings.json` for the page Nova opens when it starts.
pub const OPEN_ON_START_KEY: &str = "characterOpenOnStart";

/// Whether the persisted app settings JSON opens the character page when
/// Nova starts: on unless the setting is a literal `false`; absent, invalid
/// or any other value keeps the default (on).
pub fn parse_open_on_start(settings_json: &str) -> bool {
    serde_json::from_str::<Value>(settings_json)
        .ok()
        .and_then(|value| value.get(OPEN_ON_START_KEY).and_then(Value::as_bool))
        .unwrap_or(true)
}

/// The settings value written under [`OPEN_ON_START_KEY`].
pub fn encode_open_on_start(enabled: bool) -> Value {
    Value::Bool(enabled)
}

#[cfg(test)]
mod tests {
    use super::{
        OPEN_ON_START_KEY, SETTINGS_KEY, encode_open_on_start, encode_shown, parse_open_on_start,
        parse_shown,
    };

    #[test]
    fn the_overlay_is_shown_unless_the_setting_is_a_literal_false() {
        assert!(parse_shown("{}"));
        assert!(parse_shown("not json"));
        assert!(parse_shown("[]"));
        assert!(parse_shown(r#"{"showWaifuOverlay":true}"#));
        assert!(parse_shown(r#"{"showWaifuOverlay":"false"}"#));
        assert!(parse_shown(r#"{"showWaifuOverlay":0}"#));
        assert!(parse_shown(r#"{"showWaifuOverlay":null}"#));
        assert!(!parse_shown(r#"{"showWaifuOverlay":false}"#));
        assert!(!parse_shown(
            r#"{"theme":"Clay","showWaifuOverlay":false,"inputStyle":"bar"}"#
        ));
    }

    #[test]
    fn encoding_round_trips_the_toggle() {
        assert_eq!(encode_shown(true), serde_json::json!(true));
        assert_eq!(encode_shown(false), serde_json::json!(false));
        let json = serde_json::json!({ SETTINGS_KEY: encode_shown(false) }).to_string();
        assert!(!parse_shown(&json));
        let json = serde_json::json!({ SETTINGS_KEY: encode_shown(true) }).to_string();
        assert!(parse_shown(&json));
    }

    #[test]
    fn the_character_page_opens_at_launch_unless_the_setting_is_a_literal_false() {
        assert!(parse_open_on_start("{}"));
        assert!(parse_open_on_start("not json"));
        assert!(parse_open_on_start("[]"));
        assert!(parse_open_on_start(r#"{"characterOpenOnStart":true}"#));
        assert!(parse_open_on_start(r#"{"characterOpenOnStart":"false"}"#));
        assert!(parse_open_on_start(r#"{"characterOpenOnStart":0}"#));
        assert!(parse_open_on_start(r#"{"characterOpenOnStart":null}"#));
        assert!(!parse_open_on_start(r#"{"characterOpenOnStart":false}"#));
        assert!(!parse_open_on_start(
            r#"{"theme":"Clay","characterOpenOnStart":false,"inputStyle":"bar"}"#
        ));
    }

    #[test]
    fn encoding_round_trips_the_launch_toggle() {
        assert_eq!(encode_open_on_start(true), serde_json::json!(true));
        assert_eq!(encode_open_on_start(false), serde_json::json!(false));
        let json =
            serde_json::json!({ OPEN_ON_START_KEY: encode_open_on_start(false) }).to_string();
        assert!(!parse_open_on_start(&json));
        let json = serde_json::json!({ OPEN_ON_START_KEY: encode_open_on_start(true) }).to_string();
        assert!(parse_open_on_start(&json));
    }
}
