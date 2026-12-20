//! LangCore Live2D Studio integration: the MCP bridge registration, the
//! studio folder, the bridge's status endpoint and the agent's `mcp.json`.
//! The work runs here; Settings drives it. The pure argv, URLs and status
//! decoder live in `gentle_core::live2d`.

use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gentle_core::live2d::{
    AvatarState, BridgeStatus, CHARACTER_ID, DEFAULT_BRIDGE_URL, DEFAULT_PORT, DevServerLaunch,
    DevServerState, IDLE_CLIP_DURATION_SEC, MIRROR_SETTINGS_KEY, OPEN_WINDOW_SETTINGS_KEY, SERVER,
    avatar_state_for_rpc_event, dev_server, dev_server_launch, dev_server_log_path,
    dev_server_state_path, encode_dev_server_state, encode_mirror_enabled,
    encode_open_window_on_start, idle_perform_body, mcp_add_argv, parse_dev_server_state,
    parse_live2d_character, parse_mirror_enabled, parse_open_window_on_start, parse_status,
    perform_body, perform_url, pet_client_age_seconds, pet_url_on_port,
    should_autostart_dev_server, should_open_avatar_window, state_body, state_url, status_url,
    studio_folder,
};
use serde_json::Value;

use super::probe::{DEADLINE, FIRST_RUN, run_logged};
use super::{Log, Words, node_just_provisioned, user_home};
use crate::features::backend;

/// How long the bridge has to answer a status check.
const BRIDGE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the bridge has to accept a mirrored session state.
const STATE_TIMEOUT: Duration = Duration::from_millis(800);
/// How long the bridge has to accept a mirrored speech performance.
const PERFORM_TIMEOUT: Duration = Duration::from_millis(800);
/// How often the health check asks the bridge while the dev server starts.
const HEALTH_POLL: Duration = Duration::from_millis(250);
/// How often the idle clip scheduler re-checks the mirrored state while it has
/// nothing to post, so a state change stops the sway promptly.
const IDLE_CLIP_POLL: Duration = Duration::from_secs(1);
/// How long before the running idle clip ends the next one is queued behind it,
/// so the sway continues without a gap.
const IDLE_CLIP_LEAD: Duration = Duration::from_millis(1500);
/// The shortest sleep the idle clip scheduler takes, so it can never spin.
const IDLE_CLIP_MIN_WAIT: Duration = Duration::from_millis(50);

/// The dev server the app started, kept so Settings can stop it if asked.
static SPAWNED: Mutex<Option<Child>> = Mutex::new(None);
/// Serializes launches: a second launch waits for the one in flight and then
/// reuses the running or starting server instead of spawning another.
static LAUNCH_GATE: SingleFlight = SingleFlight::new();
/// Why the last launch failed, until the next launch, stop or live bridge.
static LAST_FAILURE: Mutex<Option<String>> = Mutex::new(None);
/// The last session state the mirror considered, so repeated streaming deltas
/// do not re-check the files or re-post.
static MIRROR_GATE: Mutex<MirrorGate> = Mutex::new(MirrorGate {
    last: None,
    epoch: 0,
});
/// The avatar window this app process already opened; never a second one.
static AVATAR_WINDOW_OPENED: AtomicBool = AtomicBool::new(false);

/// One launch at a time; `busy` is what Settings reads as Launching.
struct SingleFlight {
    lock: Mutex<()>,
    busy: AtomicBool,
}

impl SingleFlight {
    const fn new() -> Self {
        Self {
            lock: Mutex::new(()),
            busy: AtomicBool::new(false),
        }
    }

    fn enter(&self) -> SingleFlightGuard<'_> {
        let lock = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.busy.store(true, Ordering::Release);
        SingleFlightGuard {
            gate: self,
            _lock: lock,
        }
    }

    fn busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }
}

struct SingleFlightGuard<'a> {
    gate: &'a SingleFlight,
    _lock: std::sync::MutexGuard<'a, ()>,
}

impl Drop for SingleFlightGuard<'_> {
    fn drop(&mut self) {
        self.gate.busy.store(false, Ordering::Release);
    }
}

/// Pi's global `mcp.json` has an enabled `langcore-live2d` server.
pub fn registered(mcp_json: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(mcp_json) else {
        return false;
    };
    let server = &value["mcpServers"][SERVER];
    server.is_object() && server["enabled"] != false
}

fn is_registered(agent: &Path) -> bool {
    std::fs::read_to_string(agent.join("mcp.json")).is_ok_and(|text| registered(&text))
}

/// `langcore-live2d: connected, 5 tools (…)` from `gentle-shell mcp list`.
pub fn server_line(list: &str) -> Option<String> {
    list.lines()
        .map(str::trim)
        .find(|line| line.starts_with(&format!("{SERVER}:")))
        .map(str::to_string)
}

/// What the studio dev server is doing, as Settings shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevServerStatus {
    /// The bridge answers on the pinned port; `owned` means this app spawned it.
    Running { pid: Option<u32>, owned: bool },
    /// This app is spawning it or waiting for its bridge.
    Launching,
    /// Nothing answers on the pinned port.
    Offline,
    /// The last launch failed, with a short reason.
    Failed(String),
}

/// What Settings shows about the Live2D integration.
#[derive(Clone, Debug, PartialEq)]
pub struct Live2dStatus {
    /// The studio folder under the user's home.
    pub studio: std::path::PathBuf,
    /// Its `scripts/agent-mcp-server.mjs` is there.
    pub studio_ready: bool,
    /// Pi's `mcp.json` has the `langcore-live2d` server.
    pub connected: bool,
    /// The bridge's decoded `GET /api/agent/status` answer, when it answers.
    pub bridge: Option<BridgeStatus>,
    /// The studio dev server's lifecycle state.
    pub dev_server: DevServerStatus,
}

/// The bridge's answer decoded when the response is a 2xx with a valid status
/// body; anything else means it did not answer as the bridge.
fn bridge_answer(http_status: u16, body: &str) -> Option<BridgeStatus> {
    if !(200..300).contains(&http_status) {
        return None;
    }
    parse_status(body).ok()
}

/// Blocking: asks the studio's bridge for its status; `None` when nothing
/// answers (the dev server isn't started here).
fn fetch_bridge(base_url: &str) -> Option<BridgeStatus> {
    let agent: ureq::Agent = crate::shared::http::config()
        .http_status_as_error(false)
        .timeout_global(Some(BRIDGE_TIMEOUT))
        .build()
        .into();
    let mut response = agent.get(&status_url(base_url)).call().ok()?;
    let code = response.status().as_u16();
    let body = response.body_mut().read_to_string().ok()?;
    bridge_answer(code, &body)
}

/// A status check's state precedence: a live bridge wins, then a launch in
/// progress, then the last failure, else offline.
fn dev_server_status(
    bridge_online: bool,
    launching: bool,
    failure: Option<&str>,
    owned_pid: Option<u32>,
    persisted_pid: Option<u32>,
) -> DevServerStatus {
    if bridge_online {
        DevServerStatus::Running {
            pid: owned_pid.or(persisted_pid),
            owned: owned_pid.is_some(),
        }
    } else if launching {
        DevServerStatus::Launching
    } else if let Some(reason) = failure {
        DevServerStatus::Failed(reason.to_string())
    } else {
        DevServerStatus::Offline
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WaitError {
    Exited,
    TimedOut,
}

/// Polls `fetch` until it answers, the process stops (`running` is false), or
/// `deadline` passes.
fn wait_for_bridge(
    base_url: &str,
    deadline: Duration,
    poll_every: Duration,
    mut fetch: impl FnMut(&str) -> Option<BridgeStatus>,
    mut running: impl FnMut() -> bool,
) -> Result<BridgeStatus, WaitError> {
    let started = Instant::now();
    loop {
        if let Some(status) = fetch(base_url) {
            return Ok(status);
        }
        if !running() {
            return Err(WaitError::Exited);
        }
        let elapsed = started.elapsed();
        if elapsed >= deadline {
            return Err(WaitError::TimedOut);
        }
        std::thread::sleep(poll_every.min(deadline - elapsed));
    }
}

fn health_deadline(node_provisioned: bool) -> Duration {
    if node_provisioned {
        FIRST_RUN
    } else {
        DEADLINE
    }
}

/// Blocking: looks for the studio folder, Pi's registration and the bridge.
pub fn status() -> Live2dStatus {
    let studio = studio_folder(&user_home());
    let studio_ready = studio
        .join("scripts")
        .join("agent-mcp-server.mjs")
        .is_file();
    let bridge = fetch_bridge(DEFAULT_BRIDGE_URL);
    if bridge.is_some() {
        clear_failure();
    }
    let owned_pid = spawned_pid();
    let persisted_pid = persisted_pid();
    let failure = failure();
    let dev_server = dev_server_status(
        bridge.is_some(),
        LAUNCH_GATE.busy(),
        failure.as_deref(),
        owned_pid,
        persisted_pid,
    );
    Live2dStatus {
        studio,
        studio_ready,
        connected: is_registered(&pi_rpc::resolve_homes().agent),
        bridge,
        dev_server,
    }
}

/// `gentle-shell` where agents run.
fn launcher(words: &Words) -> Result<pi_rpc::LaunchSpec, String> {
    backend::home_shell_spec().map_err(|_| words.live2d_install_shell_first.clone())
}

/// Blocking: starts the server the way the agent would and reports what Pi
/// sees (`langcore-live2d: connected, 5 tools …`, or the error).
pub fn test_connection(words: &Words) -> Result<String, String> {
    let output = launcher(words)?
        .launcher_command(["mcp", "list"])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("{} {e}", words.live2d_shell_didnt_start))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    server_line(&text).ok_or_else(|| words.live2d_no_server.clone())
}

/// `gentle-shell mcp remove langcore-live2d`: the agent loses the tools.
pub fn disconnect(log: &Log, words: &Words) -> Result<(), String> {
    log(words.live2d_disconnecting.clone());
    run_logged(
        launcher(words)?.launcher_command(["mcp", "remove", SERVER]),
        "gentle-shell mcp remove",
        log,
        words,
    )
}

/// Registers the studio's MCP bridge with Pi through `gentle-shell mcp add`.
/// The dev server itself is not launched here.
pub fn install(log: &Log, words: &Words) -> Result<(), String> {
    let spec = launcher(words)?;
    let studio = studio_folder(&user_home());
    let script = studio.join("scripts").join("agent-mcp-server.mjs");
    if !script.is_file() {
        return Err(format!(
            "{} {}.",
            words.live2d_studio_missing,
            studio.display()
        ));
    }
    log(format!(
        "{} {}.",
        words.live2d_using_studio,
        studio.display()
    ));
    let argv = mcp_add_argv(&studio, DEFAULT_BRIDGE_URL);
    log(format!(
        "{} (gentle-shell mcp add {SERVER})…",
        words.live2d_connecting
    ));
    run_logged(
        spec.launcher_command(&argv.args),
        "gentle-shell mcp add",
        log,
        words,
    )?;
    if is_registered(&pi_rpc::resolve_homes().agent) {
        log(words.live2d_done.clone());
        Ok(())
    } else {
        Err(words.live2d_added_not_in_home.clone())
    }
}

// ── Session-state mirroring ───────────────────────────────────────────────

/// The last avatar state the mirror saw; it only resets when the setting changes.
#[derive(Debug, Default)]
struct MirrorGate {
    last: Option<AvatarState>,
    /// Bumped on every state change so a running idle clip loop knows its idle
    /// entry is over even when the state returns to idle afterwards.
    epoch: u64,
}

impl MirrorGate {
    fn changed(&mut self, state: AvatarState) -> bool {
        if self.last == Some(state) {
            false
        } else {
            self.last = Some(state);
            self.epoch = self.epoch.wrapping_add(1);
            true
        }
    }

    fn reset(&mut self) {
        self.last = None;
        self.epoch = self.epoch.wrapping_add(1);
    }
}

/// The integration is enabled for mirroring when the toggle is on and the
/// `langcore-live2d` MCP server is registered with Pi. Bridge reachability is
/// checked in the background before posting.
fn should_mirror(toggle_on: bool, registered: bool) -> bool {
    toggle_on && registered
}

/// The app's own `settings.json`, when it exists and reads.
fn settings_json() -> Option<String> {
    crate::shared::themes::store_path().and_then(|path| std::fs::read_to_string(path).ok())
}

/// Writes one key into the app's own `settings.json` through the shared writer.
fn write_setting(key: &str, value: Value) -> std::io::Result<()> {
    let path = crate::shared::themes::store_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "this system has no app data folder",
        )
    })?;
    crate::shared::themes::write_key(&path, key, value)
}

/// Whether the user enabled session-state mirroring in the app's own settings
/// (`<app data dir>/settings.json`, default off).
pub fn mirror_enabled() -> bool {
    settings_json().is_some_and(|text| parse_mirror_enabled(&text))
}

/// Saves the mirroring toggle in the app's own settings file and forgets the
/// last mirrored state so the next session event is considered afresh.
pub fn set_mirror_enabled(enabled: bool) -> std::io::Result<()> {
    write_setting(MIRROR_SETTINGS_KEY, encode_mirror_enabled(enabled))?;
    MIRROR_GATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reset();
    Ok(())
}

/// Whether Nova opens the avatar window in the system browser when it starts
/// (`<app data dir>/settings.json`, default on).
pub fn open_window_on_start() -> bool {
    settings_json().is_none_or(|text| parse_open_window_on_start(&text))
}

/// The persisted Live2D character id (or `"seria"` when none is saved).
pub fn persisted_character() -> String {
    settings_json()
        .as_deref()
        .and_then(parse_live2d_character)
        .unwrap_or_else(|| CHARACTER_ID.to_string())
}

/// Saves the avatar-window toggle in the app's own settings file.
pub fn set_open_window_on_start(enabled: bool) -> std::io::Result<()> {
    write_setting(
        OPEN_WINDOW_SETTINGS_KEY,
        encode_open_window_on_start(enabled),
    )
}

/// Mirrors one backend RPC event when it changes the avatar state. Cheap for
/// the many streaming deltas that keep the same state.
pub fn observe_event(event: &Value) {
    let kind = event["type"].as_str().unwrap_or_default();
    let assistant = event["assistantMessageEvent"]["type"].as_str();
    let role = event["message"]["role"].as_str();
    let stop = event["message"]["stopReason"].as_str();
    if let Some(state) = avatar_state_for_rpc_event(kind, assistant, role, stop) {
        mirror(state);
    }
}

/// A session closed, its backend exited or the app quit: the avatar rests.
pub fn session_closed() {
    mirror(AvatarState::Idle);
}

/// Mirrors push-to-talk listening (T8/S7) through the same gate as session
/// state: `true` while the user records, `false` back to idle.
pub fn mirror_listening(listening: bool) {
    mirror(if listening {
        AvatarState::Listening
    } else {
        AvatarState::Idle
    });
}

/// Fire-and-forget state mirroring: never blocks or fails a session. Failures
/// are logged only.
pub fn mirror(state: AvatarState) {
    if cfg!(test) {
        return;
    }
    let mut gate = MIRROR_GATE.lock().unwrap_or_else(|e| e.into_inner());
    if !gate.changed(state) {
        return;
    }
    let epoch = gate.epoch;
    let send = should_mirror(
        mirror_enabled(),
        is_registered(&pi_rpc::resolve_homes().agent),
    );
    drop(gate);
    if !send {
        return;
    }
    if let Err(error) = std::thread::Builder::new()
        .name("nova-live2d-state".into())
        .spawn(move || {
            post_state(state);
            if state == AvatarState::Idle {
                run_idle_clips(epoch);
            }
        })
    {
        eprintln!("nova: couldn't start the live2d state mirror: {error}");
    }
}

fn post_state(state: AvatarState) {
    if fetch_bridge(DEFAULT_BRIDGE_URL).is_none() {
        eprintln!(
            "nova: live2d bridge isn't reachable; skipping avatar state {}",
            state.as_str()
        );
        return;
    }
    let agent: ureq::Agent = crate::shared::http::config()
        .http_status_as_error(false)
        .timeout_global(Some(STATE_TIMEOUT))
        .build()
        .into();
    let body = serde_json::to_string(&state_body(state)).unwrap_or_default();
    let result = agent
        .post(&state_url(DEFAULT_BRIDGE_URL))
        .content_type("application/json")
        .send(body);
    match result {
        Ok(mut response) => {
            let code = response.status().as_u16();
            let _ = response.body_mut().read_to_string();
            if !(200..300).contains(&code) {
                eprintln!(
                    "nova: live2d bridge state {} answered HTTP {code}",
                    state.as_str()
                );
            }
        }
        Err(error) => {
            eprintln!(
                "nova: live2d bridge state {} failed: {error}",
                state.as_str()
            );
        }
    }
}

/// Mirrors a spoken reply so the avatar's mouth moves with the audio (T9/S7):
/// fire-and-forget, gated like state mirroring, failures logged only. Audio
/// playback never waits for this.
pub fn mirror_perform(text: &str, duration_sec: f64) {
    if cfg!(test) || text.trim().is_empty() || !(duration_sec.is_finite() && duration_sec > 0.0) {
        return;
    }
    let send = should_mirror(
        mirror_enabled(),
        is_registered(&pi_rpc::resolve_homes().agent),
    );
    if !send {
        return;
    }
    let text = text.to_owned();
    if let Err(error) = std::thread::Builder::new()
        .name("nova-live2d-perform".into())
        .spawn(move || post_perform(&text, duration_sec))
    {
        eprintln!("nova: couldn't start the live2d speech mirror: {error}");
    }
}

fn post_perform(text: &str, duration_sec: f64) {
    post_perform_body(&perform_body(text, duration_sec), "speech");
}

/// What the idle clip scheduler does on one wake-up, and how long it sleeps
/// before deciding again.
#[derive(Debug, PartialEq, Eq)]
enum IdleClipStep {
    /// Post one `idle_perform_body()` clip, then sleep the returned time.
    Post(Duration),
    /// Post nothing; sleep the returned time and decide again.
    Wait(Duration),
    /// The mirrored state left idle or mirroring is off: stop scheduling.
    Stop,
}

/// One idle clip's length as a duration, from the core constant.
fn idle_clip_duration() -> Duration {
    Duration::from_secs_f64(IDLE_CLIP_DURATION_SEC)
}

/// How long the scheduler sleeps before deciding again: never longer than
/// `IDLE_CLIP_POLL` so a state change stops the sway promptly, and never so
/// short that it spins.
fn idle_clip_wait(until_due: Duration) -> Duration {
    until_due.min(IDLE_CLIP_POLL).max(IDLE_CLIP_MIN_WAIT)
}

/// The idle clip scheduler's pure state (T2/S3): how much of the clip playing
/// now and of the one queued behind it is left. At most one clip waits behind
/// the running one, so the bridge queue never grows while the state stays idle.
#[derive(Debug, Default, PartialEq, Eq)]
struct IdleClipPlan {
    /// Time left in the clip playing now; `None` when none plays.
    running_left: Option<Duration>,
    /// Time left in the clip queued behind the running one, when one waits; it
    /// is never shorter than `running_left`.
    queued_left: Option<Duration>,
}

impl IdleClipPlan {
    /// Advances the plan by `elapsed`, then decides what an avatar whose
    /// mirrored state is still idle (`idle`) should post. `clip_len` is one
    /// clip's duration. `Post` schedules exactly one new clip: right away when
    /// nothing plays, otherwise queued behind the running one as it nears its
    /// end, and never a second clip while one already waits.
    fn advance(&mut self, clip_len: Duration, elapsed: Duration, idle: bool) -> IdleClipStep {
        self.elapse(elapsed);
        if !idle {
            return IdleClipStep::Stop;
        }
        if let Some(left) = self.running_left {
            if self.queued_left.is_some() {
                // One clip already waits behind the running one: wait for it to
                // start instead of queueing more.
                return IdleClipStep::Wait(idle_clip_wait(left));
            }
            if left <= IDLE_CLIP_LEAD {
                // The running clip is about to end: queue the next one behind
                // it, then wait for the handover.
                self.queued_left = Some(left + clip_len);
                return IdleClipStep::Post(idle_clip_wait(left));
            }
            return IdleClipStep::Wait(idle_clip_wait(left - IDLE_CLIP_LEAD));
        }
        self.running_left = Some(clip_len);
        IdleClipStep::Post(idle_clip_wait(clip_len.saturating_sub(IDLE_CLIP_LEAD)))
    }

    /// Moves the clock forward: the running clip ends and the queued one takes
    /// over, or nothing plays any more.
    fn elapse(&mut self, elapsed: Duration) {
        self.running_left = self.running_left.map(|left| left.saturating_sub(elapsed));
        self.queued_left = self.queued_left.map(|left| left.saturating_sub(elapsed));
        if self.running_left.is_some_and(|left| left.is_zero()) {
            self.running_left = self.queued_left.take().filter(|left| !left.is_zero());
        }
    }
}

/// Whether the idle entry `epoch` is still the mirrored state and mirroring is
/// still enabled: the idle clip scheduler stops as soon as either changes.
fn idle_mirror_active(epoch: u64) -> bool {
    let gate = MIRROR_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let current = gate.last == Some(AvatarState::Idle) && gate.epoch == epoch;
    drop(gate);
    current
        && should_mirror(
            mirror_enabled(),
            is_registered(&pi_rpc::resolve_homes().agent),
        )
}

/// Keeps the slow AFK "balanceo" clip playing while the mirrored state stays
/// idle (T2/S3): the first clip goes out right away and the next one is queued
/// just before the running one ends — never more than one ahead — until the
/// state leaves idle, mirroring is disabled or a newer idle entry takes over.
/// Gated and fire-and-forget like state mirroring; failures are logged only.
fn run_idle_clips(epoch: u64) {
    let clip_len = idle_clip_duration();
    let mut plan = IdleClipPlan::default();
    let mut elapsed = Duration::ZERO;
    loop {
        let idle = idle_mirror_active(epoch);
        let sleep = match plan.advance(clip_len, elapsed, idle) {
            IdleClipStep::Stop => return,
            IdleClipStep::Post(sleep) => {
                post_perform_body(&idle_perform_body(), "idle clip");
                sleep
            }
            IdleClipStep::Wait(sleep) => sleep,
        };
        std::thread::sleep(sleep);
        elapsed = sleep;
    }
}

fn post_perform_body(body: &Value, what: &str) {
    if fetch_bridge(DEFAULT_BRIDGE_URL).is_none() {
        eprintln!("nova: live2d bridge isn't reachable; skipping avatar {what}");
        return;
    }
    let agent: ureq::Agent = crate::shared::http::config()
        .http_status_as_error(false)
        .timeout_global(Some(PERFORM_TIMEOUT))
        .build()
        .into();
    let body = serde_json::to_string(body).unwrap_or_default();
    let result = agent
        .post(&perform_url(DEFAULT_BRIDGE_URL))
        .content_type("application/json")
        .send(body);
    match result {
        Ok(mut response) => {
            let code = response.status().as_u16();
            let _ = response.body_mut().read_to_string();
            if !(200..300).contains(&code) {
                eprintln!("nova: live2d bridge {what} answered HTTP {code}");
            }
        }
        Err(error) => eprintln!("nova: live2d bridge {what} failed: {error}"),
    }
}

// ── Studio dev server lifecycle ────────────────────────────────────────────

fn save_state_in(dir: &Path, state: &DevServerState) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let text = encode_dev_server_state(state).map_err(|e| e.to_string())?;
    std::fs::write(dev_server_state_path(dir), text).map_err(|e| e.to_string())
}

fn load_state_in(dir: &Path) -> Option<DevServerState> {
    let text = std::fs::read_to_string(dev_server_state_path(dir)).ok()?;
    parse_dev_server_state(&text)
}

fn clear_state_in(dir: &Path) {
    let _ = std::fs::remove_file(dev_server_state_path(dir));
}

fn save_state(dir: &Path, state: &DevServerState, words: &Words) -> Result<(), String> {
    save_state_in(dir, state).map_err(|e| {
        let path = dev_server_state_path(dir);
        format!("{} {}: {e}", words.error_write_into, path.display())
    })
}

fn clear_state() {
    if let Some(dir) = crate::shared::data_dir::app() {
        clear_state_in(&dir);
    }
}

fn set_failure(reason: String) {
    *LAST_FAILURE.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
}

fn clear_failure() {
    *LAST_FAILURE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn failure() -> Option<String> {
    LAST_FAILURE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Whether `pid` is a process of this computer that still runs.
fn process_exists(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    system.process(pid).is_some()
}

/// The pid of the dev server this app spawned while it still runs; a child
/// that ended is reaped and its stale persisted state cleared.
fn spawned_pid() -> Option<u32> {
    let mut guard = SPAWNED.lock().unwrap_or_else(|e| e.into_inner());
    let exited = matches!(guard.as_mut()?.try_wait(), Ok(Some(_)));
    if exited {
        *guard = None;
        drop(guard);
        clear_state();
        None
    } else {
        guard.as_ref().map(|child| child.id())
    }
}

/// The pid in the app's persisted state when it still runs on the pinned port.
fn persisted_pid() -> Option<u32> {
    let dir = crate::shared::data_dir::app()?;
    let state = load_state_in(&dir)?;
    (state.port == DEFAULT_PORT && process_exists(state.pid)).then_some(state.pid)
}

/// Stops the child this app spawned, with its process group on Unix and its
/// process tree on Windows; whether there was one.
fn stop_spawned() -> bool {
    let child = SPAWNED.lock().unwrap_or_else(|e| e.into_inner()).take();
    match child {
        Some(mut child) => {
            pi_rpc::kill_tree(&mut child);
            true
        }
        None => false,
    }
}

fn launch_inner(log: &Log, words: &Words) -> Result<(), String> {
    let data_dir = crate::shared::data_dir::app().ok_or_else(|| words.no_data_dir.clone())?;
    let persisted = load_state_in(&data_dir)
        .filter(|state| state.port == DEFAULT_PORT && process_exists(state.pid))
        .map(|state| state.pid);
    let action = dev_server_launch(fetch_bridge(DEFAULT_BRIDGE_URL).is_some(), persisted);
    match action {
        DevServerLaunch::AlreadyRunning => {
            log(words.live2d_server_already.clone());
            return Ok(());
        }
        DevServerLaunch::WaitForExisting(pid) => {
            log(words.live2d_server_already.clone());
            let deadline = health_deadline(node_just_provisioned());
            return match wait_for_bridge(
                DEFAULT_BRIDGE_URL,
                deadline,
                HEALTH_POLL,
                fetch_bridge,
                || process_exists(pid),
            ) {
                Ok(_) => {
                    log(format!(
                        "{} {DEFAULT_BRIDGE_URL}.",
                        words.live2d_server_ready
                    ));
                    Ok(())
                }
                Err(WaitError::Exited) => {
                    clear_state();
                    Err(words.live2d_server_exited.clone())
                }
                Err(WaitError::TimedOut) => Err(words.live2d_server_timeout.clone()),
            };
        }
        DevServerLaunch::Spawn => {}
    }
    let studio = studio_folder(&user_home());
    if !studio
        .join("scripts")
        .join("agent-mcp-server.mjs")
        .is_file()
    {
        return Err(format!(
            "{} {}.",
            words.live2d_studio_missing,
            studio.display()
        ));
    }
    let server = dev_server(&studio, DEFAULT_PORT);
    let npm = pi_rpc::find_program(&server.argv.program)
        .or_else(|| pi_rpc::find_program("npm"))
        .ok_or_else(|| words.live2d_server_npm_missing.clone())?;
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| format!("{} {}: {e}", words.error_create, data_dir.display()))?;
    let log_path = dev_server_log_path(&data_dir);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
        .map_err(|e| format!("{} {}: {e}", words.error_write_into, log_path.display()))?;
    let errors = file
        .try_clone()
        .map_err(|e| format!("{} {}: {e}", words.error_write_into, log_path.display()))?;
    log(format!(
        "{} {} ({})…",
        words.live2d_server_starting,
        studio.display(),
        server.argv.args.join(" ")
    ));
    let mut command = pi_rpc::command(&npm);
    command
        .args(&server.argv.args)
        .current_dir(&server.cwd)
        .env("PATH", pi_rpc::child_path())
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(errors));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let child = command
        .spawn()
        .map_err(|e| format!("{} {e}", words.live2d_server_spawn_failed))?;
    // Not handed to `pi_rpc::contain`: the studio dev server is independent of
    // Nova and keeps running when the app closes; Stop still ends its group/tree.
    let pid = child.id();
    *SPAWNED.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
    let state = DevServerState {
        pid,
        port: DEFAULT_PORT,
    };
    if let Err(error) = save_state(&data_dir, &state, words) {
        stop_spawned();
        return Err(error);
    }
    log(format!(
        "{} {} (pid {pid}).",
        words.live2d_server_started,
        log_path.display()
    ));
    let deadline = health_deadline(node_just_provisioned());
    match wait_for_bridge(
        DEFAULT_BRIDGE_URL,
        deadline,
        HEALTH_POLL,
        fetch_bridge,
        || spawned_pid().is_some(),
    ) {
        Ok(_) => {
            log(format!(
                "{} {DEFAULT_BRIDGE_URL}.",
                words.live2d_server_ready
            ));
            Ok(())
        }
        Err(WaitError::Exited) => {
            stop_spawned();
            clear_state_in(&data_dir);
            Err(words.live2d_server_exited.clone())
        }
        Err(WaitError::TimedOut) => {
            stop_spawned();
            clear_state_in(&data_dir);
            Err(words.live2d_server_timeout.clone())
        }
    }
}

/// Starts the studio dev server on its pinned port when it is not already
/// answering, and waits for its bridge to answer within the health deadline.
pub fn launch(log: &Log, words: &Words) -> Result<(), String> {
    let _flight = LAUNCH_GATE.enter();
    clear_failure();
    let result = launch_inner(log, words);
    match &result {
        Ok(()) => clear_failure(),
        Err(reason) => set_failure(reason.clone()),
    }
    result
}

/// `xdg-open` on Linux, `open` on macOS, `start` on Windows: the system's
/// default browser, without going through the app's browser catalog. The URL
/// is one argv element; no shell reads it.
fn browser_command(url: &str) -> std::process::Command {
    #[cfg(target_os = "linux")]
    {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    }
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    }
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", "", url]);
        command
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    }
}

/// Opens the studio's character-only view in the system browser for `character`.
fn open_avatar_window(character: &str) {
    let url = pet_url_on_port(DEFAULT_PORT, character);
    let result = browser_command(&url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match result {
        Ok(_) => eprintln!("nova: opened the Live2D avatar window at {url}"),
        Err(error) => {
            eprintln!("nova: couldn't open the Live2D avatar window at {url}: {error}")
        }
    }
}

/// Current wall-clock time in Unix milliseconds.
fn now_ms() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
}

/// Opens the avatar window at most once per app process, and only while the
/// integration is registered, the Settings toggle is on, and no pet-view
/// client connected within the last `PET_CLIENT_FRESH_SECS` seconds (a
/// fresh connection means the body was just opened; a stale one is a leftover
/// socket whose window is gone and must not block). A status fetch that fails
/// fails open: the open still proceeds.
fn open_avatar_window_once(registered: bool) {
    let toggle_on = open_window_on_start();
    let already_opened = AVATAR_WINDOW_OPENED.load(Ordering::Acquire);
    if !should_open_avatar_window(registered, toggle_on, already_opened, None) {
        return;
    }
    let pet_age = now_ms().and_then(|now_ms| {
        let status = fetch_bridge(DEFAULT_BRIDGE_URL)?;
        pet_client_age_seconds(&status, now_ms)
    });
    if !should_open_avatar_window(registered, toggle_on, already_opened, pet_age) {
        return;
    }
    if AVATAR_WINDOW_OPENED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let character = persisted_character();
    open_avatar_window(&character);
}

/// Once per app process, off the startup path: if the integration is
/// registered and the studio is present, connect to the dev server when the
/// bridge answers or start it when it is stopped and no live server is
/// persisted. Once the bridge answers, open the avatar window (when registered
/// and the Settings toggle is on). Failures are logged only; app startup never
/// waits for this.
pub fn autostart_on_open() {
    if cfg!(test) {
        return;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("nova-live2d-autostart".into())
            .spawn(|| {
                let studio = studio_folder(&user_home());
                let studio_ready = studio
                    .join("scripts")
                    .join("agent-mcp-server.mjs")
                    .is_file();
                let registered = is_registered(&pi_rpc::resolve_homes().agent);
                let bridge_online = fetch_bridge(DEFAULT_BRIDGE_URL).is_some();
                let persisted = persisted_pid();
                let log = |line: String| eprintln!("nova: {line}");
                let words = Words::english();
                let online = if should_autostart_dev_server(
                    registered,
                    studio_ready,
                    bridge_online,
                    persisted.is_some(),
                ) {
                    match launch(&log, &words) {
                        Ok(()) => true,
                        Err(error) => {
                            eprintln!("nova: live2d dev server auto-start failed: {error}");
                            false
                        }
                    }
                } else if bridge_online {
                    true
                } else if let Some(pid) = persisted {
                    // A previous Nova's server is still starting: wait for it
                    // instead of spawning another one.
                    let deadline = health_deadline(node_just_provisioned());
                    match wait_for_bridge(
                        DEFAULT_BRIDGE_URL,
                        deadline,
                        HEALTH_POLL,
                        fetch_bridge,
                        || process_exists(pid),
                    ) {
                        Ok(_) => true,
                        Err(WaitError::Exited) => {
                            clear_state();
                            eprintln!("nova: live2d dev server exited before its bridge answered");
                            false
                        }
                        Err(WaitError::TimedOut) => {
                            eprintln!("nova: live2d bridge didn't answer before the deadline");
                            false
                        }
                    }
                } else {
                    false
                };
                if online {
                    open_avatar_window_once(registered);
                }
            });
        if let Err(error) = spawned {
            eprintln!("nova: couldn't start the live2d auto-start thread: {error}");
        }
    });
}

/// Stops the dev server this app spawned from Settings.
pub fn stop(log: &Log, words: &Words) -> Result<(), String> {
    log(words.live2d_server_stopping.clone());
    let stopped = stop_spawned();
    clear_state();
    clear_failure();
    if stopped {
        log(words.live2d_server_stopped.clone());
        Ok(())
    } else {
        Err(words.live2d_server_not_running.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launch_gate_runs_one_launch_at_a_time_and_waits_for_it() {
        use std::sync::Arc;
        use std::sync::mpsc;

        let gate = Arc::new(SingleFlight::new());
        let first = gate.enter();
        assert!(gate.busy());
        let (tx, rx) = mpsc::channel();
        let other = gate.clone();
        let worker = std::thread::spawn(move || {
            let _guard = other.enter();
            let _ = tx.send(());
        });
        assert!(
            rx.try_recv().is_err(),
            "the second launch waits while the first holds the gate"
        );
        drop(first);
        rx.recv_timeout(Duration::from_secs(2))
            .expect("the second launch runs after the first");
        worker.join().expect("worker joined");
        assert!(!gate.busy());
    }

    #[test]
    fn registration_reads_pi_mcp_json() {
        assert!(registered(
            r#"{"mcpServers":{"langcore-live2d":{"command":"node","args":["server.mjs"]}}}"#
        ));
        assert!(!registered(
            r#"{"mcpServers":{"langcore-live2d":{"command":"node","enabled":false}}}"#
        ));
        assert!(!registered(
            r#"{"mcpServers":{"maestro":{"command":"maestro"}}}"#
        ));
        assert!(!registered("not json"));
    }

    #[test]
    fn server_line_from_mcp_list() {
        let list = "maestro: connected, 10 tools\nlangcore-live2d: connected, 5 tools (codemode, global)\n  node server.mjs\n";
        assert_eq!(
            server_line(list).as_deref(),
            Some("langcore-live2d: connected, 5 tools (codemode, global)")
        );
        assert_eq!(server_line("No MCP servers configured."), None);
        assert_eq!(server_line("maestro: connected, 10 tools"), None);
    }

    #[test]
    fn dev_server_state_file_persists_pid_and_port_in_the_app_data_dir() {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = DevServerState {
            pid: 4321,
            port: DEFAULT_PORT,
        };
        save_state_in(dir.path(), &state).expect("state saved");
        let path = dev_server_state_path(dir.path());
        assert!(path.starts_with(dir.path()));
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("live2d-dev-server.json")
        );
        assert_eq!(load_state_in(dir.path()), Some(state));
        clear_state_in(dir.path());
        assert_eq!(load_state_in(dir.path()), None);
        std::fs::write(&path, "not json").expect("garbage written");
        assert_eq!(load_state_in(dir.path()), None);
        std::fs::write(&path, r#"{"pid":0,"port":5173}"#).expect("invalid written");
        assert_eq!(load_state_in(dir.path()), None);
    }

    #[test]
    fn health_deadlines_follow_the_probe_deadline_and_the_first_run() {
        assert_eq!(health_deadline(false), DEADLINE);
        assert_eq!(health_deadline(true), FIRST_RUN);
        assert_eq!(DEADLINE, Duration::from_secs(20));
        assert_eq!(FIRST_RUN, Duration::from_secs(120));
        assert!(health_deadline(true) > health_deadline(false));
    }

    #[test]
    fn health_check_polls_until_the_bridge_answers_or_the_deadline_expires() {
        let attempts = std::cell::Cell::new(0);
        let answer = wait_for_bridge(
            "http://127.0.0.1:5173",
            Duration::from_secs(1),
            Duration::from_millis(1),
            |_| {
                attempts.set(attempts.get() + 1);
                (attempts.get() >= 3).then(BridgeStatus::default)
            },
            || true,
        );
        assert_eq!(answer, Ok(BridgeStatus::default()));
        assert_eq!(attempts.get(), 3);
        assert_eq!(
            wait_for_bridge(
                "http://127.0.0.1:5173",
                Duration::from_millis(15),
                Duration::from_millis(2),
                |_| None,
                || true,
            ),
            Err(WaitError::TimedOut)
        );
        assert_eq!(
            wait_for_bridge(
                "http://127.0.0.1:5173",
                Duration::from_secs(1),
                Duration::from_millis(2),
                |_| None,
                || false,
            ),
            Err(WaitError::Exited)
        );
    }

    #[test]
    fn dev_server_status_prefers_a_live_bridge_then_launching_then_failure() {
        assert_eq!(
            dev_server_status(true, true, Some("stale"), Some(42), Some(99)),
            DevServerStatus::Running {
                pid: Some(42),
                owned: true,
            }
        );
        assert_eq!(
            dev_server_status(true, false, None, None, Some(99)),
            DevServerStatus::Running {
                pid: Some(99),
                owned: false,
            }
        );
        assert_eq!(
            dev_server_status(false, true, Some("old"), None, None),
            DevServerStatus::Launching
        );
        assert_eq!(
            dev_server_status(false, false, Some("boom"), None, None),
            DevServerStatus::Failed("boom".into())
        );
        assert_eq!(
            dev_server_status(false, false, None, None, None),
            DevServerStatus::Offline
        );
    }

    #[test]
    fn bridge_answer_decodes_a_connected_status_and_rejects_non_answers() {
        let payload = r#"{
            "ok": true,
            "connectedClients": 1,
            "primaryClientId": "studio-1",
            "clients": [
                {
                    "clientId": "studio-1",
                    "primary": true,
                    "role": "studio",
                    "characterId": "shuangxian",
                    "availableCharacters": ["shuangxian"]
                }
            ],
            "state": "idle"
        }"#;
        let status = bridge_answer(200, payload).expect("valid status");
        assert!(status.ok);
        assert_eq!(status.connected_clients, 1);
        assert_eq!(status.clients.len(), 1);
        assert_eq!(status.clients[0].character_id, "shuangxian");

        assert_eq!(bridge_answer(500, payload), None);
        assert_eq!(bridge_answer(200, "<html>not json</html>"), None);
    }

    #[test]
    fn the_idle_clip_scheduler_keeps_playing_while_the_state_stays_idle() {
        let clip_len = idle_clip_duration();
        assert_eq!(clip_len, Duration::from_secs(25));
        assert_eq!(IDLE_CLIP_DURATION_SEC, 25.0);
        let mut plan = IdleClipPlan::default();
        let mut elapsed = Duration::ZERO;
        let mut now = Duration::ZERO;
        let mut posts = Vec::new();
        for _ in 0..120 {
            match plan.advance(clip_len, elapsed, true) {
                IdleClipStep::Post(sleep) => {
                    posts.push(now);
                    elapsed = sleep;
                }
                IdleClipStep::Wait(sleep) => elapsed = sleep,
                IdleClipStep::Stop => panic!("an idle avatar never stops its sway"),
            }
            now += elapsed;
        }
        assert!(
            posts.len() >= 3,
            "the sway repeats while the state stays idle: {posts:?}"
        );
        assert_eq!(
            posts[0],
            Duration::ZERO,
            "the first clip goes out as the avatar enters idle"
        );
        for pair in posts.windows(2) {
            let gap = pair[1] - pair[0];
            assert!(
                gap >= clip_len - IDLE_CLIP_LEAD,
                "the next clip is queued as the running one ends, never sooner: {gap:?}"
            );
            assert!(
                gap <= clip_len + IDLE_CLIP_POLL,
                "the sway never lapses between clips: {gap:?}"
            );
        }
    }

    #[test]
    fn the_idle_clip_scheduler_never_queues_more_than_one_clip_ahead() {
        let clip_len = idle_clip_duration();
        let mut plan = IdleClipPlan::default();
        assert!(matches!(
            plan.advance(clip_len, Duration::ZERO, true),
            IdleClipStep::Post(_)
        ));
        let step = plan.advance(clip_len, clip_len - IDLE_CLIP_LEAD, true);
        assert!(
            matches!(step, IdleClipStep::Post(_)),
            "the next clip is queued before the running one ends: {step:?}"
        );
        assert!(
            plan.queued_left.is_some(),
            "one clip waits behind the running one"
        );
        for _ in 0..3 {
            let step = plan.advance(clip_len, IDLE_CLIP_MIN_WAIT, true);
            assert!(
                matches!(step, IdleClipStep::Wait(_)),
                "no second clip queues while one already waits: {step:?}"
            );
        }
    }

    #[test]
    fn the_idle_clip_scheduler_promotes_the_queued_clip_and_stops_when_idle_ends() {
        let clip_len = idle_clip_duration();
        let mut plan = IdleClipPlan::default();
        assert!(matches!(
            plan.advance(clip_len, Duration::ZERO, true),
            IdleClipStep::Post(_)
        ));
        assert!(matches!(
            plan.advance(clip_len, clip_len - IDLE_CLIP_LEAD, true),
            IdleClipStep::Post(_)
        ));
        let step = plan.advance(clip_len, IDLE_CLIP_LEAD, true);
        assert!(
            matches!(step, IdleClipStep::Wait(_)),
            "the queued clip now plays a full length before the next post: {step:?}"
        );
        assert_eq!(plan.running_left, Some(clip_len));
        assert_eq!(plan.queued_left, None);

        let mut plan = IdleClipPlan::default();
        assert_eq!(
            plan.advance(clip_len, Duration::ZERO, false),
            IdleClipStep::Stop,
            "an avatar that is not idle gets no idle clip"
        );
        assert_eq!(
            plan.advance(clip_len, IDLE_CLIP_POLL, false),
            IdleClipStep::Stop
        );
        let mut plan = IdleClipPlan::default();
        assert!(matches!(
            plan.advance(clip_len, Duration::ZERO, true),
            IdleClipStep::Post(_)
        ));
        assert_eq!(
            plan.advance(clip_len, clip_len - IDLE_CLIP_LEAD, false),
            IdleClipStep::Stop,
            "leaving idle mid-clip stops and queues nothing"
        );
        assert_eq!(plan.queued_left, None);
    }

    #[test]
    fn the_idle_clip_scheduler_never_sleeps_zero_or_longer_than_a_poll() {
        let clip_len = idle_clip_duration();
        let mut plan = IdleClipPlan::default();
        let mut elapsed = Duration::ZERO;
        for _ in 0..80 {
            let sleep = match plan.advance(clip_len, elapsed, true) {
                IdleClipStep::Post(sleep) | IdleClipStep::Wait(sleep) => sleep,
                IdleClipStep::Stop => panic!("an idle avatar never stops its sway"),
            };
            assert!(sleep >= IDLE_CLIP_MIN_WAIT, "never spins: {sleep:?}");
            assert!(
                sleep <= IDLE_CLIP_POLL,
                "a state change is noticed within one poll: {sleep:?}"
            );
            elapsed = sleep;
        }
    }

    #[test]
    fn a_new_idle_entry_supersedes_the_previous_idle_clip_scheduler() {
        use gentle_core::live2d::AvatarState::{Idle, Speaking};
        let mut gate = MirrorGate::default();
        assert!(gate.changed(Idle));
        let first = gate.epoch;
        assert!(gate.changed(Speaking));
        assert!(gate.changed(Idle));
        assert_ne!(gate.epoch, first, "a new idle entry is its own epoch");
        assert_eq!(gate.last, Some(Idle));
        let second = gate.epoch;
        gate.reset();
        assert_ne!(gate.epoch, second, "a reset ends the running idle entry");
    }

    #[test]
    fn mirroring_requires_the_toggle_and_registration_and_dedupes_states() {
        use gentle_core::live2d::AvatarState::{Idle, Speaking, Thinking};
        assert!(!should_mirror(false, true));
        assert!(!should_mirror(true, false));
        assert!(!should_mirror(false, false));
        assert!(should_mirror(true, true));

        let mut gate = MirrorGate::default();
        assert!(gate.changed(Thinking));
        assert!(!gate.changed(Thinking));
        assert!(gate.changed(Speaking));
        assert!(!gate.changed(Speaking));
        assert!(gate.changed(Idle));
        assert!(!gate.changed(Idle));
        assert!(gate.changed(Speaking), "a new session event leaves idle");
        assert!(
            gate.changed(Idle),
            "the next idle entry sends the idle clip again"
        );
        assert!(!gate.changed(Idle));
        gate.reset();
        assert!(gate.changed(Idle), "a reset lets the next state be sent");
    }
}
