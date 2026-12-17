//! Pure LangCore Live2D Studio integration (S2/T1): where the studio lives,
//! the argv that registers its MCP bridge with `gentle-shell mcp add`, the dev
//! server launch command, the status URL and a typed decoder for
//! `GET /api/agent/status`. No IO: the app runs the commands and the request.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The MCP server's name, so its tools are `mcp__langcore-live2d__…`.
pub const SERVER: &str = "langcore-live2d";
/// The env var the studio's MCP server reads to reach the bridge.
pub const BRIDGE_ENV: &str = "AGENT_DRIVER_URL";
/// The bridge's default URL: the dev server's pinned address.
pub const DEFAULT_BRIDGE_URL: &str = "http://127.0.0.1:5173";
/// The port the dev server is pinned to (`--strictPort`).
pub const DEFAULT_PORT: u16 = 5173;
/// The studio folder, relative to the user's home.
pub const STUDIO_FOLDER: &str = "Projects/langcore-live2d-studio";
/// The app-data-dir file that remembers which dev server it started.
pub const DEV_SERVER_STATE_FILE: &str = "live2d-dev-server.json";
/// The dev server's output log, beside the state file.
pub const DEV_SERVER_LOG_FILE: &str = "live2d-dev-server.log";
/// The app settings key that enables mirroring agent session state (off when
/// absent, false or unreadable).
pub const MIRROR_SETTINGS_KEY: &str = "live2dMirrorSessionState";
/// The app settings key that opens the avatar window when Nova starts (on when
/// absent, unreadable or anything but a literal `false`).
pub const OPEN_WINDOW_SETTINGS_KEY: &str = "live2dOpenWindowOnStart";
/// The character the avatar window opens with.
pub const CHARACTER_ID: &str = "shuangxian";
/// How recently a pet-view client must have connected for its connection to
/// still count as the window Nova just opened (seconds).
pub const PET_CLIENT_FRESH_SECS: u64 = 120;
/// The description the agent's `mcp list` shows for this server.
pub const DESCRIPTION: &str = "LangCore Live2D Studio avatar: link the assistant to a Live2D character \
(switch characters, set expressions and state, and perform clips) through the studio's Agent \
Driver bridge.";

/// A program and its ordered arguments, ready to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argv {
    pub program: String,
    pub args: Vec<String>,
}

/// The studio dev server: `npm run dev -- --port <port> --strictPort`,
/// started inside the studio folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevServer {
    pub argv: Argv,
    pub cwd: PathBuf,
}

/// The studio folder under a home directory.
pub fn studio_folder(home: &Path) -> PathBuf {
    home.join(STUDIO_FOLDER)
}

/// A bridge URL without trailing slashes, the way the MCP server reads it.
fn bridge_base(bridge_url: &str) -> &str {
    bridge_url.trim().trim_end_matches('/')
}

/// `gentle-shell mcp add langcore-live2d --env AGENT_DRIVER_URL=<url>
/// --description <desc> -- node <studio>/scripts/agent-mcp-server.mjs`.
pub fn mcp_add_argv(studio: &Path, bridge_url: &str) -> Argv {
    let env = format!("{BRIDGE_ENV}={}", bridge_base(bridge_url));
    let server = studio.join("scripts").join("agent-mcp-server.mjs");
    Argv {
        program: "gentle-shell".to_string(),
        args: vec![
            "mcp".to_string(),
            "add".to_string(),
            SERVER.to_string(),
            "--env".to_string(),
            env,
            "--description".to_string(),
            DESCRIPTION.to_string(),
            "--".to_string(),
            "node".to_string(),
            server.to_string_lossy().into_owned(),
        ],
    }
}

/// `npm` on Unix, `npm.cmd` on Windows, where npm is a batch shim.
pub fn npm_program(windows: bool) -> &'static str {
    if windows { "npm.cmd" } else { "npm" }
}

/// `npm run dev -- --port <port> --strictPort`, run in `studio`.
pub fn dev_server(studio: &Path, port: u16) -> DevServer {
    dev_server_for(studio, port, cfg!(windows))
}

/// [`dev_server`] for a named OS, so both npm programs are testable here.
pub fn dev_server_for(studio: &Path, port: u16, windows: bool) -> DevServer {
    DevServer {
        argv: Argv {
            program: npm_program(windows).to_string(),
            args: vec![
                "run".to_string(),
                "dev".to_string(),
                "--".to_string(),
                "--port".to_string(),
                port.to_string(),
                "--strictPort".to_string(),
            ],
        },
        cwd: studio.to_path_buf(),
    }
}

/// The dev server the app started (or saw running on its pinned port).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevServerState {
    pub pid: u32,
    pub port: u16,
}

/// Whether Nova should start the studio dev server as it opens: the
/// integration is registered, the studio is there, the bridge isn't answering
/// and no live dev server was persisted by a previous Nova.
pub fn should_autostart_dev_server(
    registered: bool,
    studio_ready: bool,
    bridge_online: bool,
    persisted_pid_running: bool,
) -> bool {
    registered && studio_ready && !bridge_online && !persisted_pid_running
}

/// What a launch should do before spawning: a live bridge wins, then a
/// persisted server still starting gets waited on, else spawn a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevServerLaunch {
    AlreadyRunning,
    WaitForExisting(u32),
    Spawn,
}

/// The launch plan for the bridge state and the persisted pid that still runs.
pub fn dev_server_launch(
    bridge_online: bool,
    persisted_pid_running: Option<u32>,
) -> DevServerLaunch {
    if bridge_online {
        DevServerLaunch::AlreadyRunning
    } else if let Some(pid) = persisted_pid_running {
        DevServerLaunch::WaitForExisting(pid)
    } else {
        DevServerLaunch::Spawn
    }
}

/// Where the app keeps the dev server state in its own data folder.
pub fn dev_server_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DEV_SERVER_STATE_FILE)
}

/// Where the app keeps the dev server's output log in its own data folder.
pub fn dev_server_log_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DEV_SERVER_LOG_FILE)
}

/// JSON for the dev server state file.
pub fn encode_dev_server_state(state: &DevServerState) -> Result<String, serde_json::Error> {
    serde_json::to_string(state)
}

/// Reads a dev server state file; garbage or zeroed ids mean there is none.
pub fn parse_dev_server_state(text: &str) -> Option<DevServerState> {
    let state: DevServerState = serde_json::from_str(text).ok()?;
    (state.pid > 0 && state.port > 0).then_some(state)
}

/// `GET <bridge>/api/agent/status`.
pub fn status_url(bridge_url: &str) -> String {
    format!("{}/api/agent/status", bridge_base(bridge_url))
}

/// `POST <bridge>/api/agent/state`.
pub fn state_url(bridge_url: &str) -> String {
    format!("{}/api/agent/state", bridge_base(bridge_url))
}

/// `POST <bridge>/api/agent/perform`.
pub fn perform_url(bridge_url: &str) -> String {
    format!("{}/api/agent/perform", bridge_base(bridge_url))
}

/// `<bridge>/?mode=pet&character=<character>`: the studio's character-only view
/// without the Studio UI overlay. Trailing slashes are trimmed like
/// [`status_url`].
pub fn pet_url(bridge_url: &str, character: &str) -> String {
    format!(
        "{}/?mode=pet&character={character}",
        bridge_base(bridge_url)
    )
}

/// [`pet_url`] on the local studio port.
pub fn pet_url_on_port(port: u16, character: &str) -> String {
    pet_url(&format!("http://127.0.0.1:{port}"), character)
}

/// What the avatar is doing, as the studio's Agent Driver bridge names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarState {
    Idle,
    Listening,
    Thinking,
    Speaking,
}

impl AvatarState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Listening => "listening",
            Self::Thinking => "thinking",
            Self::Speaking => "speaking",
        }
    }
}

/// The expression the avatar wears while a state is active, or `None` to
/// keep the pack's default.
pub fn state_expression(state: AvatarState) -> Option<&'static str> {
    match state {
        AvatarState::Idle | AvatarState::Listening => None,
        AvatarState::Thinking => Some("focused"),
        AvatarState::Speaking => Some("happy"),
    }
}

/// The JSON body for `POST /api/agent/state`.
pub fn state_body(state: AvatarState) -> Value {
    match state_expression(state) {
        Some(expression) => json!({"state": state.as_str(), "expression": expression}),
        None => json!({"state": state.as_str()}),
    }
}

/// The JSON body for `POST /api/agent/perform` with a text-only speech clip
/// whose visemes the studio derives from `text` over `duration_sec`.
pub fn perform_body(text: &str, duration_sec: f64) -> Value {
    json!({"speech": {"text": text, "durationSec": duration_sec}})
}

/// Estimated seconds of speech audio from its sample count and sample rate,
/// rounded to whole milliseconds; an unknown rate estimates nothing.
pub fn speech_duration_sec(sample_count: usize, sample_rate: u32) -> f64 {
    if sample_rate == 0 {
        return 0.0;
    }
    let ms = (sample_count as f64 * 1_000.0 / f64::from(sample_rate)).round();
    ms / 1_000.0
}

/// The avatar state an RPC event asks for, or `None` when the event does not
/// change it. Conservative: unknown updates keep the previous state, a turn
/// settles to idle and assistant text streaming speaks.
pub fn avatar_state_for_rpc_event(
    kind: &str,
    assistant_event: Option<&str>,
    message_role: Option<&str>,
    stop_reason: Option<&str>,
) -> Option<AvatarState> {
    match kind {
        "agent_start" => Some(AvatarState::Thinking),
        "message_update" => match assistant_event {
            Some(
                "thinking_start" | "thinking_delta" | "thinking_end" | "toolcall_start"
                | "toolcall_delta" | "toolcall_end",
            ) => Some(AvatarState::Thinking),
            Some("text_start" | "text_delta" | "text_end") => Some(AvatarState::Speaking),
            _ => None,
        },
        "tool_execution_start" => Some(AvatarState::Thinking),
        "message_end" if message_role == Some("assistant") => match stop_reason {
            Some("toolUse") => Some(AvatarState::Thinking),
            Some("stop" | "error" | "aborted") => Some(AvatarState::Idle),
            _ => None,
        },
        "agent_settled" => Some(AvatarState::Idle),
        _ => None,
    }
}

/// Whether the persisted app settings JSON enables mirroring: only a literal
/// `true` under [`MIRROR_SETTINGS_KEY`] does; absent, invalid or any other
/// value is off.
pub fn parse_mirror_enabled(settings_json: &str) -> bool {
    serde_json::from_str::<Value>(settings_json)
        .ok()
        .and_then(|value| value.get(MIRROR_SETTINGS_KEY).and_then(Value::as_bool))
        .unwrap_or(false)
}

/// The settings value written under [`MIRROR_SETTINGS_KEY`].
pub fn encode_mirror_enabled(enabled: bool) -> Value {
    Value::Bool(enabled)
}

/// Whether Nova should open the avatar window as it starts: the integration
/// is registered, the user kept the toggle on, this process has not opened it
/// yet, and no pet-view client connected recently (a fresh connection means
/// the body was just opened, e.g. by a quick Nova restart; a stale one must not
/// block because its window is gone).
pub fn should_open_avatar_window(
    registered: bool,
    toggle_on: bool,
    already_opened: bool,
    recent_pet_client_seconds_ago: Option<u64>,
) -> bool {
    let fresh_pet_client =
        recent_pet_client_seconds_ago.is_some_and(|age| age < PET_CLIENT_FRESH_SECS);
    registered && toggle_on && !already_opened && !fresh_pet_client
}

/// The minimum number of seconds since any pet-view client (`role: "pet"`)
/// reported its `connectedAt`, or `None` when no pet client has a timestamp.
pub fn pet_client_age_seconds(status: &BridgeStatus, now_ms: u64) -> Option<u64> {
    status
        .clients
        .iter()
        .filter(|client| client.role == "pet")
        .filter_map(|client| client.connected_at)
        .map(|connected_at| now_ms.saturating_sub(connected_at) / 1000)
        .min()
}

/// Whether the persisted app settings JSON opens the avatar window on startup:
/// on unless the setting is a literal `false`.
pub fn parse_open_window_on_start(settings_json: &str) -> bool {
    serde_json::from_str::<Value>(settings_json)
        .ok()
        .and_then(|value| value.get(OPEN_WINDOW_SETTINGS_KEY).and_then(Value::as_bool))
        .unwrap_or(true)
}

/// The settings value written under [`OPEN_WINDOW_SETTINGS_KEY`].
pub fn encode_open_window_on_start(enabled: bool) -> Value {
    Value::Bool(enabled)
}

/// One client connected to the bridge (the studio page or the desktop pet),
/// as `GET /api/agent/status` lists it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct StatusClient {
    #[serde(default, rename = "clientId")]
    pub client_id: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub role: String,
    #[serde(default, rename = "connectedAt")]
    pub connected_at: Option<u64>,
    #[serde(default, rename = "characterId")]
    pub character_id: String,
    #[serde(default, rename = "availableCharacters")]
    pub available_characters: Vec<String>,
}

/// The bridge's answer to `GET /api/agent/status`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct BridgeStatus {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub state: String,
    #[serde(default, rename = "connectedClients")]
    pub connected_clients: usize,
    #[serde(default, rename = "primaryClientId")]
    pub primary_client_id: Option<String>,
    #[serde(default)]
    pub clients: Vec<StatusClient>,
}

/// Decodes a `GET /api/agent/status` body; unreadable JSON is an error.
pub fn parse_status(json: &str) -> Result<BridgeStatus, serde_json::Error> {
    serde_json::from_str(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_mcp_add_argv_is_the_exact_gentle_shell_command() {
        let argv = mcp_add_argv(
            Path::new("/home/devel/Projects/langcore-live2d-studio"),
            "http://127.0.0.1:5173",
        );
        assert_eq!(argv.program, "gentle-shell");
        assert_eq!(
            argv.args,
            vec![
                "mcp".to_string(),
                "add".to_string(),
                "langcore-live2d".to_string(),
                "--env".to_string(),
                "AGENT_DRIVER_URL=http://127.0.0.1:5173".to_string(),
                "--description".to_string(),
                DESCRIPTION.to_string(),
                "--".to_string(),
                "node".to_string(),
                "/home/devel/Projects/langcore-live2d-studio/scripts/agent-mcp-server.mjs"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn npm_resolves_to_npm_cmd_on_windows_and_npm_elsewhere() {
        assert_eq!(npm_program(false), "npm");
        assert_eq!(npm_program(true), "npm.cmd");
        let studio = Path::new("/studio");
        assert_eq!(
            dev_server_for(studio, DEFAULT_PORT, false).argv.program,
            "npm"
        );
        assert_eq!(
            dev_server_for(studio, DEFAULT_PORT, true).argv.program,
            "npm.cmd"
        );
        assert_eq!(
            dev_server_for(studio, DEFAULT_PORT, true).argv.args,
            dev_server_for(studio, DEFAULT_PORT, false).argv.args
        );
    }

    #[test]
    fn dev_server_state_round_trips_in_the_apps_own_data_dir() {
        let data = Path::new("/home/devel/.local/share/nova");
        assert_eq!(
            dev_server_state_path(data),
            data.join("live2d-dev-server.json")
        );
        assert_eq!(
            dev_server_log_path(data),
            data.join("live2d-dev-server.log")
        );
        let state = DevServerState {
            pid: 4242,
            port: DEFAULT_PORT,
        };
        let encoded = encode_dev_server_state(&state).expect("state encodes");
        assert_eq!(parse_dev_server_state(&encoded), Some(state));
        assert!(encoded.contains("\"pid\":4242"));
        assert!(encoded.contains("\"port\":5173"));
        assert_eq!(parse_dev_server_state("not json"), None);
        assert_eq!(parse_dev_server_state(r#"{"pid":0,"port":5173}"#), None);
        assert_eq!(parse_dev_server_state(r#"{"pid":42,"port":0}"#), None);
        assert_eq!(parse_dev_server_state(r#"{"pid":42}"#), None);
    }

    #[test]
    fn a_bridge_url_keeps_no_trailing_slash_and_the_studio_folder_is_under_home() {
        let studio = studio_folder(Path::new("/home/devel"));
        assert_eq!(
            studio,
            Path::new("/home/devel/Projects/langcore-live2d-studio")
        );
        let argv = mcp_add_argv(&studio, "http://127.0.0.1:5173/");
        assert!(
            argv.args
                .contains(&"AGENT_DRIVER_URL=http://127.0.0.1:5173".to_string())
        );
        assert_eq!(
            status_url("http://127.0.0.1:5173/"),
            "http://127.0.0.1:5173/api/agent/status"
        );
        assert_eq!(
            status_url("http://127.0.0.1:5173"),
            "http://127.0.0.1:5173/api/agent/status"
        );
    }

    #[test]
    fn the_dev_server_runs_npm_with_the_pinned_port_and_strict_port_in_the_studio() {
        let studio = Path::new("/home/devel/Projects/langcore-live2d-studio");
        let server = dev_server(studio, DEFAULT_PORT);
        assert_eq!(server.cwd, studio);
        assert_eq!(server.argv.program, npm_program(cfg!(windows)));
        assert_eq!(
            server.argv.args,
            vec!["run", "dev", "--", "--port", "5173", "--strictPort"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
        let custom = dev_server(studio, 5181);
        assert_eq!(
            custom.argv.args,
            vec!["run", "dev", "--", "--port", "5181", "--strictPort"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
    }

    /// A real `GET /api/agent/status` answer from the studio with one studio
    /// client rendering Shuangxian.
    #[test]
    fn a_connected_status_is_decoded_with_its_clients_and_characters() {
        let payload = r#"{
            "ok": true,
            "connectedClients": 1,
            "primaryClientId": "studio-1",
            "clients": [
                {
                    "clientId": "studio-1",
                    "primary": true,
                    "connectedAt": 1730000000000,
                    "role": "studio",
                    "characterId": "shuangxian",
                    "availableCharacters": ["shuangxian", "seria"],
                    "expressions": ["neutral", "smile"],
                    "props": [],
                    "canRecord": true
                }
            ],
            "state": "speaking",
            "activeRequestId": "perform-1",
            "queueLength": 0,
            "lastEvent": { "type": "event", "event": "started", "requestId": "perform-1" }
        }"#;
        let status = parse_status(payload).expect("valid status");
        assert!(status.ok);
        assert_eq!(status.state, "speaking");
        assert_eq!(status.connected_clients, 1);
        assert_eq!(status.primary_client_id.as_deref(), Some("studio-1"));
        assert_eq!(status.clients.len(), 1);
        let client = &status.clients[0];
        assert_eq!(client.client_id, "studio-1");
        assert!(client.primary);
        assert_eq!(client.role, "studio");
        assert_eq!(client.connected_at, Some(1_730_000_000_000));
        assert_eq!(client.character_id, "shuangxian");
        assert_eq!(client.available_characters, vec!["shuangxian", "seria"]);
    }

    /// The bridge reachable with the studio open but no sheet connected yet.
    #[test]
    fn an_idle_status_with_no_clients_is_decoded() {
        let payload = r#"{
            "ok": true,
            "connectedClients": 0,
            "primaryClientId": null,
            "clients": [],
            "state": "idle",
            "activeRequestId": null,
            "queueLength": 0,
            "lastEvent": null
        }"#;
        let status = parse_status(payload).expect("valid status");
        assert!(status.ok);
        assert_eq!(status.state, "idle");
        assert_eq!(status.connected_clients, 0);
        assert_eq!(status.primary_client_id, None);
        assert!(status.clients.is_empty());
    }

    /// A client that has not reported capabilities yet still decodes.
    #[test]
    fn a_status_without_optional_fields_decodes_to_defaults_and_garbage_is_an_error() {
        let status = parse_status(r#"{"ok": true, "state": "idle"}"#).expect("valid status");
        assert!(status.ok);
        assert_eq!(status.state, "idle");
        assert!(status.clients.is_empty());
        assert!(parse_status("<html>not json</html>").is_err());
    }

    #[test]
    fn the_state_post_url_and_body_match_the_bridge_protocol() {
        assert_eq!(
            state_url("http://127.0.0.1:5173/"),
            "http://127.0.0.1:5173/api/agent/state"
        );
        assert_eq!(
            state_url("http://127.0.0.1:5173"),
            "http://127.0.0.1:5173/api/agent/state"
        );
        assert_eq!(AvatarState::Idle.as_str(), "idle");
        assert_eq!(AvatarState::Listening.as_str(), "listening");
        assert_eq!(AvatarState::Thinking.as_str(), "thinking");
        assert_eq!(AvatarState::Speaking.as_str(), "speaking");
        assert_eq!(
            state_body(AvatarState::Idle),
            serde_json::json!({"state": "idle"}),
            "idle keeps the pack's default expression"
        );
        assert_eq!(
            state_body(AvatarState::Listening),
            serde_json::json!({"state": "listening"})
        );
        assert_eq!(
            state_body(AvatarState::Thinking),
            serde_json::json!({"state": "thinking", "expression": "focused"})
        );
        assert_eq!(
            state_body(AvatarState::Speaking),
            serde_json::json!({"state": "speaking", "expression": "happy"})
        );
    }

    #[test]
    fn each_avatar_state_maps_to_its_bridge_expression() {
        assert_eq!(state_expression(AvatarState::Idle), None);
        assert_eq!(state_expression(AvatarState::Listening), None);
        assert_eq!(state_expression(AvatarState::Thinking), Some("focused"));
        assert_eq!(state_expression(AvatarState::Speaking), Some("happy"));
    }

    #[test]
    fn the_perform_post_builds_the_speech_body_the_bridge_expects() {
        assert_eq!(
            perform_url("http://127.0.0.1:5173/"),
            "http://127.0.0.1:5173/api/agent/perform"
        );
        assert_eq!(
            perform_url("http://127.0.0.1:5173"),
            "http://127.0.0.1:5173/api/agent/perform"
        );
        assert_eq!(
            perform_body("Hola, ¿cómo estás?", 1.5),
            serde_json::json!({
                "speech": {"text": "Hola, ¿cómo estás?", "durationSec": 1.5}
            })
        );
    }

    #[test]
    fn the_speech_duration_is_estimated_from_the_audio_length_and_rate() {
        assert_eq!(speech_duration_sec(24_000, 24_000), 1.0);
        assert_eq!(speech_duration_sec(12_000, 24_000), 0.5);
        assert_eq!(speech_duration_sec(22_050, 22_050), 1.0);
        assert_eq!(speech_duration_sec(1_000, 24_000), 0.042);
        assert_eq!(speech_duration_sec(0, 24_000), 0.0);
        assert_eq!(
            speech_duration_sec(24_000, 0),
            0.0,
            "an unknown rate cannot invent a duration"
        );
    }

    #[test]
    fn session_events_map_conservatively_to_thinking_speaking_and_idle() {
        use AvatarState::{Idle, Speaking, Thinking};
        let map =
            |kind, assistant, role, stop| avatar_state_for_rpc_event(kind, assistant, role, stop);
        assert_eq!(map("agent_start", None, None, None), Some(Thinking));
        for update in ["thinking_start", "thinking_delta", "thinking_end"] {
            assert_eq!(
                map("message_update", Some(update), None, None),
                Some(Thinking)
            );
        }
        for update in ["text_start", "text_delta", "text_end"] {
            assert_eq!(
                map("message_update", Some(update), None, None),
                Some(Speaking)
            );
        }
        for update in ["toolcall_start", "toolcall_delta", "toolcall_end"] {
            assert_eq!(
                map("message_update", Some(update), None, None),
                Some(Thinking)
            );
        }
        assert_eq!(
            map("message_update", Some("unknown_update"), None, None),
            None
        );
        assert_eq!(
            map("tool_execution_start", None, None, None),
            Some(Thinking)
        );
        assert_eq!(
            map("message_end", None, Some("assistant"), Some("stop")),
            Some(Idle)
        );
        assert_eq!(
            map("message_end", None, Some("assistant"), Some("error")),
            Some(Idle)
        );
        assert_eq!(
            map("message_end", None, Some("assistant"), Some("aborted")),
            Some(Idle)
        );
        assert_eq!(
            map("message_end", None, Some("assistant"), Some("toolUse")),
            Some(Thinking)
        );
        assert_eq!(
            map("message_end", None, Some("assistant"), None),
            None,
            "an unknown stop reason keeps the previous state"
        );
        assert_eq!(map("message_end", None, Some("user"), None), None);
        assert_eq!(map("agent_settled", None, None, None), Some(Idle));
        assert_eq!(map("message_start", None, None, None), None);
        assert_eq!(map("something_else", None, None, None), None);
    }

    #[test]
    fn autostart_needs_registration_studio_offline_bridge_and_no_existing_pid() {
        assert!(should_autostart_dev_server(true, true, false, false));
        for (registered, studio, bridge, persisted) in [
            (false, true, false, false),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, true),
        ] {
            assert!(!should_autostart_dev_server(
                registered, studio, bridge, persisted
            ));
        }
    }

    #[test]
    fn launch_waits_for_an_existing_or_starting_server_instead_of_spawning() {
        assert_eq!(
            dev_server_launch(true, None),
            DevServerLaunch::AlreadyRunning
        );
        assert_eq!(
            dev_server_launch(true, Some(42)),
            DevServerLaunch::AlreadyRunning
        );
        assert_eq!(
            dev_server_launch(false, Some(42)),
            DevServerLaunch::WaitForExisting(42)
        );
        assert_eq!(dev_server_launch(false, None), DevServerLaunch::Spawn);
    }

    #[test]
    fn the_mirroring_toggle_defaults_off_and_only_a_literal_true_enables_it() {
        assert!(!parse_mirror_enabled("{}"));
        assert!(!parse_mirror_enabled("not json"));
        assert!(!parse_mirror_enabled(
            r#"{"live2dMirrorSessionState":false}"#
        ));
        assert!(!parse_mirror_enabled(
            r#"{"live2dMirrorSessionState":"true"}"#
        ));
        assert!(!parse_mirror_enabled(r#"{"live2dMirrorSessionState":1}"#));
        assert!(parse_mirror_enabled(r#"{"live2dMirrorSessionState":true}"#));
        assert_eq!(encode_mirror_enabled(true), serde_json::json!(true));
        assert_eq!(encode_mirror_enabled(false), serde_json::json!(false));
    }

    #[test]
    fn the_pet_url_opens_the_character_view_without_the_studio_ui() {
        assert_eq!(CHARACTER_ID, "shuangxian");
        assert_eq!(
            pet_url("http://127.0.0.1:5173", CHARACTER_ID),
            "http://127.0.0.1:5173/?mode=pet&character=shuangxian"
        );
        assert_eq!(
            pet_url("http://127.0.0.1:5173/", CHARACTER_ID),
            "http://127.0.0.1:5173/?mode=pet&character=shuangxian"
        );
        assert_eq!(
            pet_url_on_port(DEFAULT_PORT, CHARACTER_ID),
            "http://127.0.0.1:5173/?mode=pet&character=shuangxian"
        );
        assert_eq!(
            pet_url_on_port(5181, "seria"),
            "http://127.0.0.1:5181/?mode=pet&character=seria"
        );
    }

    #[test]
    fn the_avatar_window_skips_only_for_a_fresh_pet_client() {
        assert!(should_open_avatar_window(true, true, false, None));
        assert!(!should_open_avatar_window(true, true, false, Some(30)));
        assert!(should_open_avatar_window(true, true, false, Some(600)));
        assert!(
            should_open_avatar_window(true, true, false, Some(PET_CLIENT_FRESH_SECS)),
            "a connection at the boundary is no longer fresh"
        );
        assert!(!should_open_avatar_window(
            true,
            true,
            false,
            Some(PET_CLIENT_FRESH_SECS - 1)
        ));
        for (registered, toggle, opened, age) in [
            (false, true, false, None),
            (true, false, false, None),
            (true, true, true, None),
            (false, false, true, Some(600)),
        ] {
            assert!(!should_open_avatar_window(registered, toggle, opened, age));
        }
    }

    #[test]
    fn pet_client_age_is_the_minimum_since_a_pet_connected() {
        const NOW_MS: u64 = 1_730_000_100_000;
        assert_eq!(
            pet_client_age_seconds(&BridgeStatus::default(), NOW_MS),
            None
        );
        let studio_only = parse_status(
            r#"{"ok":true,"clients":[{"clientId":"studio-1","role":"studio","connectedAt":1730000000000}]}"#,
        )
        .expect("valid status");
        assert_eq!(pet_client_age_seconds(&studio_only, NOW_MS), None);
        let fresh_pet = parse_status(
            r#"{"ok":true,"clients":[{"clientId":"studio-1","role":"studio","connectedAt":1730000000000},{"clientId":"pet-1","role":"pet","connectedAt":1730000070000}]}"#,
        )
        .expect("valid status");
        assert_eq!(pet_client_age_seconds(&fresh_pet, NOW_MS), Some(30));
        let stale_pet = parse_status(
            r#"{"ok":true,"clients":[{"clientId":"pet-1","role":"pet","connectedAt":1729999500000}]}"#,
        )
        .expect("valid status");
        assert_eq!(pet_client_age_seconds(&stale_pet, NOW_MS), Some(600));
        let two_pets = parse_status(
            r#"{"ok":true,"clients":[{"clientId":"pet-1","role":"pet","connectedAt":1730000000000},{"clientId":"pet-2","role":"pet","connectedAt":1730000080000}]}"#,
        )
        .expect("valid status");
        assert_eq!(pet_client_age_seconds(&two_pets, NOW_MS), Some(20));
        let pet_without_timestamp =
            parse_status(r#"{"ok":true,"clients":[{"clientId":"pet-1","role":"pet"}]}"#)
                .expect("valid status");
        assert_eq!(
            pet_client_age_seconds(&pet_without_timestamp, NOW_MS),
            None,
            "a pet client with no connectedAt cannot prove it is fresh"
        );
    }

    #[test]
    fn the_open_window_toggle_defaults_on_and_only_a_literal_false_disables_it() {
        assert!(parse_open_window_on_start("{}"));
        assert!(parse_open_window_on_start("not json"));
        assert!(parse_open_window_on_start(
            r#"{"live2dOpenWindowOnStart":true}"#
        ));
        assert!(parse_open_window_on_start(
            r#"{"live2dOpenWindowOnStart":"false"}"#
        ));
        assert!(parse_open_window_on_start(
            r#"{"live2dOpenWindowOnStart":0}"#
        ));
        assert!(!parse_open_window_on_start(
            r#"{"live2dOpenWindowOnStart":false}"#
        ));
        assert_eq!(encode_open_window_on_start(true), serde_json::json!(true));
        assert_eq!(encode_open_window_on_start(false), serde_json::json!(false));
    }
}
