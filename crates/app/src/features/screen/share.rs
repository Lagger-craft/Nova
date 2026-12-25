//! One screen capture on request, shared by the views that offer it: the
//! character empty state's Share button and the session composer's.
//!
//! The capture goes through the same CLI path the `screen` tool uses
//! (`nova --screen --json`), so both see the same monitor rules: the
//! `screenOutput` name in `settings.json`, else the first monitor Hyprland
//! lists. Never a stream or a loop.

use std::path::Path;

/// Output names Hyprland lists (`hyprctl monitors -j`), empty elsewhere.
pub(crate) fn hyprland_monitors() -> Vec<String> {
    use std::process::Stdio;

    let mut command = pi_rpc::command("hyprctl");
    command
        .args(["monitors", "-j"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let Some((true, text)) = pi_rpc::output_within(&mut command, std::time::Duration::from_secs(2))
    else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<serde_json::Value>>(&text)
        .unwrap_or_default()
        .iter()
        .filter_map(|monitor| monitor.get("name")?.as_str().map(str::to_string))
        .collect()
}

/// The monitor `screenOutput` in `settings.json` names, or the first monitor
/// Hyprland lists (the primary one) when the key is absent, blank or not text.
pub(crate) fn resolve_screen_output(
    settings: Option<&Path>,
    monitors: &[String],
) -> Option<String> {
    let configured =
        settings.and_then(|path| crate::shared::themes::read_key(path, "screenOutput"));
    pick_screen_output(configured.as_ref(), monitors)
}

fn pick_screen_output(
    configured: Option<&serde_json::Value>,
    monitors: &[String],
) -> Option<String> {
    if let Some(output) = configured
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|output| !output.is_empty())
    {
        return Some(output.to_string());
    }
    monitors.first().cloned()
}

/// The saved PNG path in a `--screen --json` answer, or its error message.
pub(crate) fn screenshot_path(answer: &str) -> Result<String, String> {
    let answer = answer.trim();
    if answer.is_empty() {
        return Err("the screen tool gave no answer".into());
    }
    let value: serde_json::Value = serde_json::from_str(answer)
        .map_err(|error| format!("the screen tool gave no answer: {error}"))?;
    if let Some(path) = value
        .get("ok")
        .and_then(|ok| ok.get("path"))
        .and_then(serde_json::Value::as_str)
    {
        return Ok(path.to_string());
    }
    if let Some(message) = value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(serde_json::Value::as_str)
    {
        return Err(message.to_string());
    }
    Err("the screen tool gave an unexpected answer".into())
}

/// One capture through the same CLI path the `screen` tool uses, returning
/// the PNG bytes. Never a stream or a loop.
pub(crate) fn capture_screen_png(output: Option<&str>) -> Result<Vec<u8>, String> {
    use std::process::Stdio;

    let exe = std::env::current_exe()
        .map_err(|error| format!("couldn't find this app's executable: {error}"))?;
    let mut request = serde_json::Map::new();
    request.insert("op".into(), serde_json::Value::from("screenshot"));
    if let Some(output) = output {
        request.insert("output".into(), serde_json::Value::from(output));
    }
    let request = serde_json::Value::Object(request).to_string();
    let mut command = pi_rpc::command(&exe);
    command
        .args(["--screen", "--json", &request])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let Some((_, answer)) = pi_rpc::output_within(&mut command, std::time::Duration::from_secs(12))
    else {
        return Err("screen capture timed out".into());
    };
    let path = screenshot_path(&answer)?;
    let bytes = std::fs::read(&path)
        .map_err(|error| format!("couldn't read the captured screenshot: {error}"))?;
    let _ = std::fs::remove_file(&path);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{resolve_screen_output, screenshot_path};
    use std::path::PathBuf;

    fn settings_file(tag: &str, body: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nova-screen-share-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn screen_output_prefers_settings_and_defaults_to_the_first_monitor() {
        let monitors = vec!["DP-1".to_string(), "DP-2".to_string()];
        let configured = settings_file("configured", r#"{"screenOutput":"HDMI-A-1"}"#);
        assert_eq!(
            resolve_screen_output(Some(&configured), &monitors).as_deref(),
            Some("HDMI-A-1")
        );
        let spaced = settings_file("spaced", r#"{"screenOutput":"  DP-2  "}"#);
        assert_eq!(
            resolve_screen_output(Some(&spaced), &monitors).as_deref(),
            Some("DP-2")
        );
        let missing = settings_file("missing", r#"{"theme":"Studio"}"#);
        assert_eq!(
            resolve_screen_output(Some(&missing), &monitors).as_deref(),
            Some("DP-1")
        );
        let blank = settings_file("blank", r#"{"screenOutput":"   "}"#);
        assert_eq!(
            resolve_screen_output(Some(&blank), &monitors).as_deref(),
            Some("DP-1")
        );
        assert_eq!(
            resolve_screen_output(None, &monitors).as_deref(),
            Some("DP-1")
        );
        assert_eq!(resolve_screen_output(Some(&missing), &[]), None);
        for path in [configured, spaced, missing, blank] {
            if let Some(dir) = path.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    #[test]
    fn screenshot_answer_returns_the_path_or_the_error_message() {
        assert_eq!(
            screenshot_path(r#"{"ok":{"path":"/tmp/shot.png","width":2,"height":2}}"#).unwrap(),
            "/tmp/shot.png"
        );
        assert_eq!(
            screenshot_path(
                r#"{"error":{"kind":"failed","message":"wayland screenshot needs grim (install grim)"}}"#
            )
            .unwrap_err(),
            "wayland screenshot needs grim (install grim)"
        );
        assert!(screenshot_path("").is_err());
    }
}
