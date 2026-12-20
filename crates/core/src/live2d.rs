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
/// The app settings key that embeds the studio's live canvas inside the app
/// window (absent: on when the studio is installed, off otherwise).
pub const NATIVE_CHARACTER_SETTINGS_KEY: &str = "live2dNativeCharacter";
/// The character the avatar window opens with when no saved character exists.
pub const CHARACTER_ID: &str = "seria";
/// The app settings key that stores the chosen Live2D character id.
pub const LIVE2D_CHARACTER_SETTINGS_KEY: &str = "live2dCharacter";
/// The persisted Live2D character id, when it reads and is non-empty.
pub fn parse_live2d_character(settings_json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(settings_json).ok()?;
    let character = value.get(LIVE2D_CHARACTER_SETTINGS_KEY)?.as_str()?.trim();
    (!character.is_empty()).then_some(character.to_string())
}

/// The settings value written under [`LIVE2D_CHARACTER_SETTINGS_KEY`].
pub fn encode_live2d_character(character: &str) -> Value {
    Value::String(character.trim().to_string())
}

/// The persisted character id, else the default [`CHARACTER_ID`].
pub fn live2d_character(settings_json: Option<&str>) -> String {
    settings_json
        .and_then(parse_live2d_character)
        .unwrap_or_else(|| CHARACTER_ID.to_string())
}

/// The pet view's background preset.
pub const PET_BG_PRESET: &str = "cozy";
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

/// `<bridge>/?mode=pet&character=<character>&bg=<preset>`: the studio's
/// character-only view without the Studio UI overlay. Trailing slashes are
/// trimmed like [`status_url`].
pub fn pet_url(bridge_url: &str, character: &str) -> String {
    format!(
        "{}/?mode=pet&character={character}&bg={PET_BG_PRESET}",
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

/// The expression the avatar wears while a state is active. States with no
/// expression of their own reset the bridge to the pack's `default`, so a
/// previous speaking expression does not stay as the mouth's base.
pub fn state_expression(state: AvatarState) -> Option<&'static str> {
    match state {
        AvatarState::Idle | AvatarState::Listening => Some("default"),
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

/// How long one generated gesture or idle keyframe holds before the next one
/// (seconds).
pub const KEYFRAME_STEP_SEC: f64 = 1.0;
/// The slow AFK "balanceo" clip's duration (seconds).
pub const IDLE_CLIP_DURATION_SEC: f64 = 25.0;
/// Speaking arm raises stay inside this range.
const SPEAKING_ARM_MIN: f64 = 0.2;
const SPEAKING_ARM_MAX: f64 = 0.8;

fn clamp_param(value: f64, min: f64, max: f64) -> f64 {
    value.max(min).min(max)
}

/// Rounds a parameter value to four decimals so the generated clip is stable
/// and free of negative zero.
fn round4(value: f64) -> f64 {
    let rounded = (value * 10_000.0).round() / 10_000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Keyframe times from 0 to `duration_sec` every `step_sec`, always ending on
/// `duration_sec`; an unusable duration yields no times.
fn keyframe_times(duration_sec: f64, step_sec: f64) -> Vec<f64> {
    if !duration_sec.is_finite() || duration_sec <= 0.0 || !step_sec.is_finite() || step_sec <= 0.0
    {
        return Vec::new();
    }
    let duration = round4(duration_sec);
    let mut times = Vec::new();
    let mut index = 0u32;
    loop {
        let t = f64::from(index) * step_sec;
        if t > duration + 1e-9 {
            break;
        }
        times.push(round4(t.min(duration)));
        index += 1;
        if index > 10_000 {
            break;
        }
    }
    if times.last().is_none_or(|last| *last < duration - 1e-9) {
        times.push(duration);
    }
    times
}

/// Gesture parameters at time `t`: alternating arm raises, gentle body sway
/// and a slight head tilt. Mouth parameters are left to the studio's visemes.
fn speaking_params(t: f64) -> Value {
    let swing = (2.0 * t).sin();
    let arm_l = clamp_param(0.5 + 0.3 * swing, SPEAKING_ARM_MIN, SPEAKING_ARM_MAX);
    let arm_r = clamp_param(0.5 - 0.3 * swing, SPEAKING_ARM_MIN, SPEAKING_ARM_MAX);
    let body_z = clamp_param(4.0 * (1.2 * t).sin(), -4.0, 4.0);
    let body_x = clamp_param(3.0 * t.sin(), -3.0, 3.0);
    let angle_z = clamp_param(6.0 * (0.8 * t).sin(), -6.0, 6.0);
    json!({
        "ParamArmL": round4(arm_l),
        "ParamArmR": round4(arm_r),
        "ParamBodyAngleZ": round4(body_z),
        "ParamBodyAngleX": round4(body_x),
        "ParamAngleZ": round4(angle_z),
    })
}

/// Idle "balanceo" parameters at time `t`: gentle body sway, breathing-like
/// arm motion and an occasional slow head tilt.
fn idle_params(t: f64) -> Value {
    let arm_l = clamp_param(0.12 * (0.9 * t).sin(), -1.0, 1.0);
    let arm_r = clamp_param(0.12 * (0.9 * t + 0.8).sin(), -1.0, 1.0);
    let body_z = clamp_param(3.5 * (0.5 * t).sin(), -10.0, 10.0);
    let body_x = clamp_param(2.0 * (0.35 * t + 0.7).sin(), -15.0, 15.0);
    let angle_z = clamp_param(5.0 * (0.3 * t).sin(), -30.0, 30.0);
    let angle_x = clamp_param(2.0 * (0.25 * t).sin(), -30.0, 30.0);
    json!({
        "ParamArmL": round4(arm_l),
        "ParamArmR": round4(arm_r),
        "ParamBodyAngleZ": round4(body_z),
        "ParamBodyAngleX": round4(body_x),
        "ParamAngleZ": round4(angle_z),
        "ParamAngleX": round4(angle_x),
    })
}

fn keyframes_for(duration_sec: f64, params_at: impl Fn(f64) -> Value) -> Vec<Value> {
    keyframe_times(duration_sec, KEYFRAME_STEP_SEC)
        .into_iter()
        .map(|t| json!({"t": t, "params": params_at(t)}))
        .collect()
}

/// Keyframes that make the avatar gesture while it speaks over `duration_sec`:
/// alternating arm raises, gentle body sway and a slight head tilt.
/// Deterministic sin-based motion, with no mouth parameters (the studio derives
/// the visemes from the speech text).
pub fn speaking_keyframes(duration_sec: f64) -> Vec<Value> {
    keyframes_for(duration_sec, speaking_params)
}

/// Keyframes for the slow AFK "balanceo" clip over `duration_sec`: gentle body
/// sway, breathing-like arm motion and an occasional slow head tilt.
pub fn idle_keyframes(duration_sec: f64) -> Vec<Value> {
    keyframes_for(duration_sec, idle_params)
}

/// The JSON body for `POST /api/agent/perform` with a text-only speech clip
/// whose visemes the studio derives from `text` over `duration_sec`, plus the
/// gesture keyframes that sway the body and raise the arms while it speaks.
/// It asks for `interrupt` mode so speech starts at once instead of queueing
/// behind the long idle clips.
pub fn perform_body(text: &str, duration_sec: f64) -> Value {
    json!({
        "mode": "interrupt",
        "speech": {"text": text, "durationSec": duration_sec},
        "durationSec": duration_sec,
        "keyframes": speaking_keyframes(duration_sec),
    })
}

/// The JSON body for the slow AFK "balanceo" clip posted when the avatar
/// enters idle: no speech, queued, with gentle body sway, breathing-like arm
/// motion and occasional head tilt.
pub fn idle_perform_body() -> Value {
    json!({
        "mode": "queue",
        "durationSec": IDLE_CLIP_DURATION_SEC,
        "keyframes": idle_keyframes(IDLE_CLIP_DURATION_SEC),
    })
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

// ── In-window Live2D character (S19/T14) ─────────────────────────────────────

/// Whether the persisted app settings JSON shows the studio's live canvas in
/// the app window: a literal bool under [`NATIVE_CHARACTER_SETTINGS_KEY`]
/// wins; absent, invalid or any other value defaults to on when the studio is
/// installed (`studio_installed`) and off otherwise.
pub fn parse_native_character_enabled(settings_json: &str, studio_installed: bool) -> bool {
    serde_json::from_str::<Value>(settings_json)
        .ok()
        .and_then(|value| {
            value
                .get(NATIVE_CHARACTER_SETTINGS_KEY)
                .and_then(Value::as_bool)
        })
        .unwrap_or(studio_installed)
}

/// The settings value written under [`NATIVE_CHARACTER_SETTINGS_KEY`].
pub fn encode_native_character_enabled(enabled: bool) -> Value {
    Value::Bool(enabled)
}

/// What the in-window character renders: the studio's character-only Live2D
/// canvas embedded at this URL, or the 2D frames fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CharacterSource {
    Studio(String),
    Frames,
}

/// The studio's character-only view URL for the persisted dev server state
/// text and the chosen character: the state's port when it parses, else the
/// pinned default port.
pub fn studio_character_url(state_text: Option<&str>, character: &str) -> String {
    let port = state_text
        .and_then(parse_dev_server_state)
        .map(|state| state.port)
        .unwrap_or(DEFAULT_PORT);
    pet_url_on_port(port, character)
}

/// Chooses what the character shows: the studio's live canvas when the toggle
/// is on (or absent and the studio is installed), the studio is installed and
/// its bridge answers; the 2D frames otherwise. `character` is the persisted
/// character id (or [`CHARACTER_ID`] when none is saved).
pub fn character_source(
    settings_json: Option<&str>,
    studio_installed: bool,
    bridge_online: bool,
    state_text: Option<&str>,
    character: &str,
) -> CharacterSource {
    let enabled = parse_native_character_enabled(settings_json.unwrap_or(""), studio_installed);
    if enabled && studio_installed && bridge_online {
        CharacterSource::Studio(studio_character_url(state_text, character))
    } else {
        CharacterSource::Frames
    }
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

// ── Waifu art installation (S21/T13) ─────────────────────────────────────────

/// The four frames the in-app character renders, inside `<data>/nova/waifu`.
pub const WAIFU_FRAME_FILES: [&str; 4] = ["idle.png", "talk.png", "blink.png", "talk-blink.png"];
/// The waifu folder under Nova's app data folder.
pub const WAIFU_FOLDER: &str = "waifu";
/// The state file recording where the installed frames came from.
pub const WAIFU_STATE_FILE: &str = "waifu-install.json";
/// The app settings key that stores a user-configured waifu art `.zip` URL.
pub const WAIFU_DOWNLOAD_URL_SETTINGS_KEY: &str = "waifuArtDownloadUrl";

/// The default character model's folder inside the studio.
pub fn studio_model_folder(studio: &Path) -> PathBuf {
    studio.join("public").join("characters").join(CHARACTER_ID)
}

/// The paths involved in installing the default waifu art.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaifuPaths {
    pub studio: PathBuf,
    pub target: PathBuf,
    pub state: PathBuf,
}

/// Resolves the studio, target and state paths without touching the filesystem.
pub fn waifu_paths(home: &Path, xdg_data_home: Option<&Path>) -> WaifuPaths {
    let base = xdg_data_home
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".local/share"));
    let data = base.join("nova");
    WaifuPaths {
        studio: studio_folder(home),
        target: data.join(WAIFU_FOLDER),
        state: data.join(WAIFU_STATE_FILE),
    }
}

/// The target folder where the character frames live.
pub fn waifu_art_dir(home: &Path, xdg_data_home: Option<&Path>) -> PathBuf {
    waifu_paths(home, xdg_data_home).target
}

/// Whether `dir` has every required frame, judged by `exists`.
pub fn required_art_present(dir: &Path, exists: impl Fn(&Path) -> bool) -> bool {
    WAIFU_FRAME_FILES.iter().all(|file| exists(&dir.join(file)))
}

/// Candidate art folders inside `root`, most specific first.
pub fn studio_art_candidates(root: &Path) -> Vec<PathBuf> {
    let model = studio_model_folder(root);
    let source = root.join("src").join("characters").join(CHARACTER_ID);
    vec![
        model.clone(),
        model.join("waifu"),
        root.join("public").join("waifu"),
        source.clone(),
        source.join("waifu"),
        root.join("assets").join("waifu"),
        root.join("waifu"),
        root.to_path_buf(),
    ]
}

/// Pure detection: the first candidate folder whose required frames exist.
pub fn detect_art_source(root: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    studio_art_candidates(root)
        .into_iter()
        .find(|dir| required_art_present(dir, &exists))
}

/// One image copy from the source folder to the target folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtCopy {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// One copy per required frame from `source` into `target`.
pub fn art_copy_plan(source: &Path, target: &Path) -> Vec<ArtCopy> {
    WAIFU_FRAME_FILES
        .iter()
        .map(|file| ArtCopy {
            from: source.join(file),
            to: target.join(file),
        })
        .collect()
}

/// Whether two folder paths name the same location once `.` and `..`
/// are resolved.
pub fn same_art_folder(a: &Path, b: &Path) -> bool {
    fn normalized(path: &Path) -> PathBuf {
        use std::path::Component;
        let mut out = PathBuf::new();
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => match out.components().next_back() {
                    Some(Component::Normal(_)) => {
                        out.pop();
                    }
                    Some(Component::RootDir) => {}
                    _ => out.push(".."),
                },
                other => out.push(other.as_os_str()),
            }
        }
        out
    }
    normalized(a) == normalized(b)
}

/// Whether `url` is an acceptable waifu art archive URL: HTTPS with a host.
pub fn valid_waifu_download_url(url: &str) -> bool {
    let url = url.trim();
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url.chars().any(char::is_whitespace) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    !host.is_empty() && !host.starts_with('.')
}

/// The configured waifu art download URL from `settings.json`, when valid.
pub fn parse_waifu_download_url(settings_json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(settings_json).ok()?;
    let url = value.get(WAIFU_DOWNLOAD_URL_SETTINGS_KEY)?.as_str()?.trim();
    valid_waifu_download_url(url).then(|| url.to_string())
}

/// The settings value written under [`WAIFU_DOWNLOAD_URL_SETTINGS_KEY`].
pub fn encode_waifu_download_url(url: &str) -> Value {
    Value::String(url.trim().to_string())
}

/// The recorded state of the installed waifu art.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaifuInstallState {
    pub source: String,
    pub files: Vec<String>,
}

/// The state to write for art installed from a labelled source (folder or URL).
pub fn waifu_install_state_from(source: &str) -> WaifuInstallState {
    WaifuInstallState {
        source: source.to_string(),
        files: WAIFU_FRAME_FILES
            .iter()
            .map(|file| (*file).to_string())
            .collect(),
    }
}

/// The state to write for art installed from `source`.
pub fn waifu_install_state(source: &Path) -> WaifuInstallState {
    waifu_install_state_from(&source.to_string_lossy())
}

/// JSON for the waifu install state file.
pub fn encode_waifu_install(state: &WaifuInstallState) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(state)
}

/// Reads a waifu install state file; garbage or an empty source means none.
pub fn parse_waifu_install(text: &str) -> Option<WaifuInstallState> {
    let state: WaifuInstallState = serde_json::from_str(text).ok()?;
    (!state.source.trim().is_empty()).then_some(state)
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
            serde_json::json!({"state": "idle", "expression": "default"}),
            "idle resets the speaking expression"
        );
        assert_eq!(
            state_body(AvatarState::Listening),
            serde_json::json!({"state": "listening", "expression": "default"})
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
        assert_eq!(state_expression(AvatarState::Idle), Some("default"));
        assert_eq!(state_expression(AvatarState::Listening), Some("default"));
        assert_eq!(state_expression(AvatarState::Thinking), Some("focused"));
        assert_eq!(state_expression(AvatarState::Speaking), Some("happy"));
    }

    fn param_value(kf: &Value, name: &str) -> f64 {
        kf["params"][name]
            .as_f64()
            .unwrap_or_else(|| panic!("keyframe {kf} has no numeric {name}"))
    }

    fn assert_gentle_bounds(keyframes: &[Value], limits: &[(&str, f64, f64)]) {
        for kf in keyframes {
            let params = kf["params"].as_object().expect("params object");
            assert!(!params.is_empty(), "keyframe has parameters");
            for (name, min, max) in limits {
                let value = param_value(kf, name);
                assert!(
                    value.is_finite() && value >= *min && value <= *max,
                    "{name}={value} outside [{min}, {max}] at t={}",
                    kf["t"]
                );
            }
        }
    }

    #[test]
    fn the_perform_post_builds_the_speech_body_with_gestures_the_bridge_expects() {
        assert_eq!(
            perform_url("http://127.0.0.1:5173/"),
            "http://127.0.0.1:5173/api/agent/perform"
        );
        assert_eq!(
            perform_url("http://127.0.0.1:5173"),
            "http://127.0.0.1:5173/api/agent/perform"
        );
        let body = perform_body("Hola, ¿cómo estás?", 4.0);
        assert_eq!(
            body["speech"],
            serde_json::json!({"text": "Hola, ¿cómo estás?", "durationSec": 4.0})
        );
        assert_eq!(
            body["mode"],
            serde_json::json!("interrupt"),
            "speech barges in ahead of the queued idle clips"
        );
        assert_eq!(body["durationSec"], serde_json::json!(4.0));
        let keyframes = body["keyframes"].as_array().expect("keyframes array");
        assert_eq!(keyframes.len(), 5, "one keyframe per second from 0 to 4");
        assert_eq!(keyframes[0]["t"], serde_json::json!(0.0));
        assert_eq!(keyframes[4]["t"], serde_json::json!(4.0));
    }

    #[test]
    fn speaking_gestures_sway_arms_body_and_head_within_clamps() {
        let frames = speaking_keyframes(4.0);
        assert_eq!(frames, speaking_keyframes(4.0), "deterministic");
        let times: Vec<f64> = frames
            .iter()
            .map(|kf| kf["t"].as_f64().expect("numeric t"))
            .collect();
        assert_eq!(times, vec![0.0, 1.0, 2.0, 3.0, 4.0]);
        for kf in &frames {
            let params = kf["params"].as_object().expect("params object");
            assert!(
                params.keys().all(|key| !key.starts_with("ParamMouth")),
                "the studio owns the mouth visemes: {params:?}"
            );
            for name in [
                "ParamArmL",
                "ParamArmR",
                "ParamBodyAngleZ",
                "ParamBodyAngleX",
                "ParamAngleZ",
            ] {
                assert!(params.contains_key(name), "missing {name}");
            }
        }
        assert_gentle_bounds(
            &frames,
            &[
                ("ParamArmL", 0.2, 0.8),
                ("ParamArmR", 0.2, 0.8),
                ("ParamBodyAngleZ", -4.0, 4.0),
                ("ParamBodyAngleX", -3.0, 3.0),
                ("ParamAngleZ", -6.0, 6.0),
            ],
        );
        let first = &frames[0];
        assert_eq!(param_value(first, "ParamArmL"), 0.5);
        assert_eq!(param_value(first, "ParamArmR"), 0.5);
        assert_eq!(param_value(first, "ParamBodyAngleZ"), 0.0);
        assert_eq!(param_value(first, "ParamBodyAngleX"), 0.0);
        assert_eq!(param_value(first, "ParamAngleZ"), 0.0);
        let middle = &frames[2];
        assert_eq!(param_value(middle, "ParamArmL"), 0.273);
        assert_eq!(param_value(middle, "ParamArmR"), 0.727);
        assert_eq!(param_value(middle, "ParamBodyAngleZ"), 2.7019);
        assert_eq!(param_value(middle, "ParamBodyAngleX"), 2.7279);
        assert_eq!(param_value(middle, "ParamAngleZ"), 5.9974);
        let last = &frames[4];
        assert_eq!(param_value(last, "ParamArmL"), 0.7968);
        assert_eq!(param_value(last, "ParamArmR"), 0.2032);
        assert_eq!(param_value(last, "ParamBodyAngleZ"), -3.9847);
        assert_eq!(param_value(last, "ParamBodyAngleX"), -2.2704);
        assert_eq!(param_value(last, "ParamAngleZ"), -0.3502);
        let short: Vec<f64> = speaking_keyframes(1.5)
            .iter()
            .map(|kf| kf["t"].as_f64().expect("numeric t"))
            .collect();
        assert_eq!(short, vec![0.0, 1.0, 1.5]);
        assert!(speaking_keyframes(0.0).is_empty());
    }

    #[test]
    fn idle_clip_is_a_slow_queue_balanceo_with_gentle_motion_within_clamps() {
        assert_eq!(IDLE_CLIP_DURATION_SEC, 25.0);
        let body = idle_perform_body();
        assert!(body.get("speech").is_none(), "the idle clip does not speak");
        assert_eq!(body["mode"], serde_json::json!("queue"));
        assert_eq!(body["durationSec"], serde_json::json!(25.0));
        let frames = body["keyframes"].as_array().expect("keyframes array");
        assert_eq!(frames.len(), 26, "one keyframe per second over 25 seconds");
        assert_eq!(frames[0]["t"], serde_json::json!(0.0));
        assert_eq!(frames[25]["t"], serde_json::json!(25.0));
        assert_eq!(frames, &idle_keyframes(25.0), "deterministic");
        for kf in frames {
            let params = kf["params"].as_object().expect("params object");
            assert!(params.keys().all(|key| !key.starts_with("ParamMouth")));
            for name in [
                "ParamArmL",
                "ParamArmR",
                "ParamBodyAngleZ",
                "ParamBodyAngleX",
                "ParamAngleZ",
                "ParamAngleX",
            ] {
                assert!(params.contains_key(name), "missing {name}");
            }
        }
        assert_gentle_bounds(
            frames,
            &[
                ("ParamArmL", -0.2, 0.2),
                ("ParamArmR", -0.2, 0.2),
                ("ParamBodyAngleZ", -4.0, 4.0),
                ("ParamBodyAngleX", -3.0, 3.0),
                ("ParamAngleZ", -6.0, 6.0),
                ("ParamAngleX", -6.0, 6.0),
            ],
        );
        let first = &frames[0];
        let middle = &frames[13];
        let last = &frames[25];
        assert_eq!(param_value(first, "ParamBodyAngleZ"), 0.0);
        assert_eq!(param_value(first, "ParamAngleZ"), 0.0);
        assert_ne!(param_value(middle, "ParamBodyAngleZ"), 0.0);
        assert_ne!(param_value(middle, "ParamAngleZ"), 0.0);
        assert_ne!(param_value(last, "ParamBodyAngleX"), 0.0);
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
        assert_eq!(CHARACTER_ID, "seria");
        assert_eq!(
            pet_url("http://127.0.0.1:5173", CHARACTER_ID),
            "http://127.0.0.1:5173/?mode=pet&character=seria&bg=cozy"
        );
        assert_eq!(
            pet_url("http://127.0.0.1:5173/", CHARACTER_ID),
            "http://127.0.0.1:5173/?mode=pet&character=seria&bg=cozy"
        );
        assert_eq!(
            pet_url_on_port(DEFAULT_PORT, CHARACTER_ID),
            "http://127.0.0.1:5173/?mode=pet&character=seria&bg=cozy"
        );
        assert_eq!(
            pet_url_on_port(5181, "seria"),
            "http://127.0.0.1:5181/?mode=pet&character=seria&bg=cozy"
        );
        assert_eq!(PET_BG_PRESET, "cozy");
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
    #[test]
    fn waifu_paths_use_xdg_data_home_and_default_to_the_app_data_folder() {
        let home = Path::new("/home/devel");
        let default = waifu_paths(home, None);
        assert_eq!(
            default.studio,
            Path::new("/home/devel/Projects/langcore-live2d-studio")
        );
        assert_eq!(
            default.target,
            Path::new("/home/devel/.local/share/nova/waifu")
        );
        assert_eq!(
            default.state,
            Path::new("/home/devel/.local/share/nova/waifu-install.json")
        );
        assert_eq!(
            studio_model_folder(&default.studio),
            Path::new("/home/devel/Projects/langcore-live2d-studio/public/characters/seria")
        );

        let empty = waifu_paths(home, Some(Path::new("")));
        assert_eq!(
            empty.target, default.target,
            "an empty XDG_DATA_HOME is unset"
        );

        let custom = waifu_paths(home, Some(Path::new("/data/home")));
        assert_eq!(custom.target, Path::new("/data/home/nova/waifu"));
        assert_eq!(
            custom.state,
            Path::new("/data/home/nova/waifu-install.json")
        );
        assert_eq!(
            waifu_art_dir(home, Some(Path::new("/data/home"))),
            custom.target
        );
        assert_eq!(
            waifu_art_dir(home, None),
            Path::new("/home/devel/.local/share/nova/waifu")
        );
    }

    #[test]
    fn the_copy_plan_maps_every_required_frame_from_source_to_target() {
        let source = Path::new("/studio/public/characters/shuangxian");
        let target = Path::new("/data/nova/waifu");
        let plan = art_copy_plan(source, target);
        assert_eq!(
            plan,
            vec![
                ArtCopy {
                    from: source.join("idle.png"),
                    to: target.join("idle.png"),
                },
                ArtCopy {
                    from: source.join("talk.png"),
                    to: target.join("talk.png"),
                },
                ArtCopy {
                    from: source.join("blink.png"),
                    to: target.join("blink.png"),
                },
                ArtCopy {
                    from: source.join("talk-blink.png"),
                    to: target.join("talk-blink.png"),
                },
            ]
        );
    }

    #[test]
    fn equivalent_art_folders_are_recognized_without_copying() {
        assert!(same_art_folder(
            Path::new("/data/nova/waifu"),
            Path::new("/data/nova/waifu")
        ));
        assert!(same_art_folder(
            Path::new("/data/nova/waifu/"),
            Path::new("/data/nova/./waifu")
        ));
        assert!(same_art_folder(
            Path::new("/data/nova/x/../waifu"),
            Path::new("/data/nova/waifu")
        ));
        assert!(!same_art_folder(
            Path::new("/data/nova/waifu"),
            Path::new("/studio/waifu")
        ));
    }

    #[test]
    fn only_https_urls_with_a_host_are_accepted_for_waifu_downloads() {
        for good in [
            "https://example.com/waifu.zip",
            "https://cdn.example.com:8443/a/b.zip?x=1",
            "  https://example.com/waifu.zip  ",
        ] {
            assert!(valid_waifu_download_url(good), "{good}");
        }
        for bad in [
            "",
            "http://example.com/waifu.zip",
            "file:///tmp/waifu.zip",
            "ftp://example.com/waifu.zip",
            "https://",
            "https:///waifu.zip",
            "https://:443/waifu.zip",
            "https://example.com/a b.zip",
            "example.com/waifu.zip",
        ] {
            assert!(!valid_waifu_download_url(bad), "{bad}");
        }
        let json = serde_json::json!({
            WAIFU_DOWNLOAD_URL_SETTINGS_KEY: "https://example.com/waifu.zip"
        })
        .to_string();
        assert_eq!(
            parse_waifu_download_url(&json).as_deref(),
            Some("https://example.com/waifu.zip")
        );
        assert_eq!(
            parse_waifu_download_url(r#"{"waifuArtDownloadUrl":"http://example.com/waifu.zip"}"#),
            None
        );
        assert_eq!(parse_waifu_download_url("{}"), None);
        assert_eq!(parse_waifu_download_url("not json"), None);
    }

    #[test]
    fn detection_requires_all_four_frames_and_prefers_the_studio_model_folder() {
        use std::collections::HashSet;
        let studio = Path::new("/studio");
        let model = studio_model_folder(studio);
        let public_waifu = studio.join("public").join("waifu");
        let mut present: HashSet<PathBuf> = WAIFU_FRAME_FILES
            .iter()
            .map(|file| model.join(file))
            .collect();
        assert!(required_art_present(&model, |path| present.contains(path)));
        assert!(!required_art_present(&public_waifu, |path| present.contains(path)));
        assert_eq!(
            detect_art_source(studio, |path| present.contains(path)),
            Some(model.clone())
        );

        // A partial folder never counts, even if another candidate is complete.
        present.remove(&model.join("talk-blink.png"));
        assert_eq!(
            detect_art_source(studio, |path| present.contains(path)),
            None
        );
        for file in WAIFU_FRAME_FILES {
            present.insert(public_waifu.join(file));
        }
        assert!(!required_art_present(&model, |path| present.contains(path)));
        assert_eq!(
            detect_art_source(studio, |path| present.contains(path)),
            Some(public_waifu)
        );
    }

    #[test]
    fn install_state_round_trips_and_rejects_garbage_or_an_empty_source() {
        let source = Path::new("/data/nova/waifu/custom");
        let state = waifu_install_state(source);
        assert_eq!(state.source, "/data/nova/waifu/custom");
        assert_eq!(
            state.files,
            WAIFU_FRAME_FILES
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        );
        let json = encode_waifu_install(&state).expect("state encodes");
        assert_eq!(parse_waifu_install(&json), Some(state));
        assert_eq!(parse_waifu_install("not json"), None);
        assert_eq!(parse_waifu_install("{}"), None);
        assert_eq!(
            parse_waifu_install(r#"{"source":"","files":["idle.png"]}"#),
            None
        );
    }

    #[test]
    fn the_native_character_toggle_defaults_to_the_studio_being_installed() {
        assert!(!parse_native_character_enabled("{}", false));
        assert!(parse_native_character_enabled("{}", true));
        assert!(!parse_native_character_enabled("not json", false));
        assert!(parse_native_character_enabled("not json", true));
        assert!(!parse_native_character_enabled(
            r#"{"live2dNativeCharacter":false}"#,
            true
        ));
        assert!(parse_native_character_enabled(
            r#"{"live2dNativeCharacter":true}"#,
            false
        ));
        assert!(
            parse_native_character_enabled(r#"{"live2dNativeCharacter":"false"}"#, true),
            "a non-boolean value falls back to the studio default"
        );
        assert!(!parse_native_character_enabled(
            r#"{"live2dNativeCharacter":"false"}"#,
            false
        ));
        assert!(!parse_native_character_enabled(
            r#"{"live2dNativeCharacter":1}"#,
            false
        ));
        assert_eq!(
            encode_native_character_enabled(true),
            serde_json::json!(true)
        );
        assert_eq!(
            encode_native_character_enabled(false),
            serde_json::json!(false)
        );
        let json = serde_json::json!({ NATIVE_CHARACTER_SETTINGS_KEY: encode_native_character_enabled(false) })
            .to_string();
        assert!(!parse_native_character_enabled(&json, true));
    }

    #[test]
    fn the_studio_character_url_uses_the_persisted_port_and_falls_back_to_the_pinned_one() {
        assert_eq!(
            studio_character_url(None, "seria"),
            "http://127.0.0.1:5173/?mode=pet&character=seria&bg=cozy"
        );
        assert_eq!(
            studio_character_url(Some("not json"), "seria"),
            "http://127.0.0.1:5173/?mode=pet&character=seria&bg=cozy"
        );
        assert_eq!(
            studio_character_url(Some(r#"{"pid":42,"port":0}"#), "seria"),
            "http://127.0.0.1:5173/?mode=pet&character=seria&bg=cozy"
        );
        assert_eq!(
            studio_character_url(Some(r#"{"pid":42,"port":5181}"#), "seria"),
            "http://127.0.0.1:5181/?mode=pet&character=seria&bg=cozy"
        );
        assert_eq!(
            studio_character_url(None, "lop-demon-maid"),
            "http://127.0.0.1:5173/?mode=pet&character=lop-demon-maid&bg=cozy"
        );
    }

    #[test]
    fn the_character_source_prefers_the_studio_canvas_and_falls_back_to_the_frames() {
        let embedded = CharacterSource::Studio(
            "http://127.0.0.1:5173/?mode=pet&character=seria&bg=cozy".to_string(),
        );
        assert_eq!(
            character_source(Some("{}"), true, true, None, "seria"),
            embedded,
            "the toggle is on by default when the studio is installed"
        );
        assert_eq!(
            character_source(
                Some(r#"{"live2dNativeCharacter":true}"#),
                true,
                true,
                None,
                "seria"
            ),
            embedded
        );
        assert_eq!(
            character_source(
                Some(r#"{"live2dNativeCharacter":false}"#),
                true,
                true,
                None,
                "seria"
            ),
            CharacterSource::Frames,
            "the user's off toggle wins over a live studio"
        );
        assert_eq!(
            character_source(None, false, true, None, "seria"),
            CharacterSource::Frames,
            "an absent toggle with no studio falls back to the 2D frames"
        );
        assert_eq!(
            character_source(
                Some(r#"{"live2dNativeCharacter":true}"#),
                false,
                true,
                None,
                "seria"
            ),
            CharacterSource::Frames,
            "a missing studio never embeds"
        );
        assert_eq!(
            character_source(Some("{}"), true, false, None, "seria"),
            CharacterSource::Frames,
            "an offline bridge falls back to the 2D frames"
        );
        assert_eq!(
            character_source(
                Some("{}"),
                true,
                true,
                Some(r#"{"pid":42,"port":5181}"#),
                "seria"
            ),
            CharacterSource::Studio(
                "http://127.0.0.1:5181/?mode=pet&character=seria&bg=cozy".to_string()
            )
        );
        assert_eq!(
            character_source(Some("{}"), true, true, None, "lop-demon-maid"),
            CharacterSource::Studio(
                "http://127.0.0.1:5173/?mode=pet&character=lop-demon-maid&bg=cozy".to_string()
            ),
            "a saved character is used in the studio URL"
        );
    }

    #[test]
    fn the_persisted_live2d_character_is_read_and_saved() {
        assert_eq!(
            parse_live2d_character(r#"{"live2dCharacter":"lop-demon-maid"}"#),
            Some("lop-demon-maid".to_string())
        );
        assert_eq!(
            parse_live2d_character(r#"{"live2dCharacter":"seria"}"#),
            Some("seria".to_string())
        );
        assert_eq!(parse_live2d_character(r#"{}"#), None);
        assert_eq!(parse_live2d_character(r#"{"live2dCharacter":""}"#), None);
        assert_eq!(parse_live2d_character("not json"), None);
        assert_eq!(parse_live2d_character(r#"{"live2dCharacter": 42}"#), None);

        assert_eq!(
            encode_live2d_character("lop-demon-maid"),
            serde_json::json!("lop-demon-maid")
        );
        assert_eq!(encode_live2d_character("seria"), serde_json::json!("seria"));

        assert_eq!(
            live2d_character(Some(r#"{"live2dCharacter":"lop-demon-maid"}"#)),
            "lop-demon-maid"
        );
        assert_eq!(
            live2d_character(Some(r#"{}"#)),
            "seria",
            "no saved character falls back to the default"
        );
        assert_eq!(live2d_character(None), "seria");
    }
}
