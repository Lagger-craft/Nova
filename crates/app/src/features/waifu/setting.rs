//! Whether the waifu overlay shows, saved in the app's `settings.json`
//! under [`SETTINGS_KEY`]. Pure parsing and encoding, so the default and the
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

#[cfg(test)]
mod tests {
    use super::{SETTINGS_KEY, encode_shown, parse_shown};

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
}
