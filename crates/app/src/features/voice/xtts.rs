//! Local XTTS-v2 speech synthesis (S1/S4): a cloned character voice runs on
//! the RX 7600 under `~/.local/share/nova-tts/venv/bin/python`, behind a small
//! loopback HTTP server shipped as `xtts_server.py` and written into the app
//! data folder on first use.
//!
//! Environment, measured on the RX 7600 (2026-12-22):
//! - `HSA_OVERRIDE_GFX_VERSION=11.0.0` is mandatory: the card is gfx1102 and
//!   the torch 2.5.1+rocm6.2 wheel only sees it when asked for gfx1100.
//! - `TORCH_ROCM_AOTRITON_ENABLE_EXPERIMENTAL=1` gives the best measured cell,
//!   RTF 3.59 (vs 6.53 on 2.8 native).
//! - `COQUI_TOS_AGREED=1` skips coqui's interactive TOS prompt.
//! - Every half-precision cell crashes on this stack (fp16 ->
//!   `HSA_STATUS_ERROR_INVALID_ISA`/`HSA_STATUS_ERROR_EXCEPTION`, bf16 ->
//!   segfault), so the model stays in its default fp32 dtype.
//!
//! The HTTP transport is the same `ureq` client `elevenlabs.rs` uses (same
//! timeouts and error style). The server answers raw i16le mono 24 kHz PCM,
//! matching `gentle_core::voice::SAMPLE_RATE`, so the samples drop straight
//! into the Kokoro playback path.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gentle_core::voice::VoiceError;

/// Sample rate of the server's raw PCM output: the same 24 kHz mono the Kokoro
/// player path already expects.
pub const SAMPLE_RATE: u32 = gentle_core::voice::SAMPLE_RATE;

/// Env override for the Python interpreter of the spike venv.
pub const ENV_PYTHON: &str = "NOVA_XTTS_PYTHON";
/// Env override for the loopback port, shared by the server and the client.
pub const ENV_PORT: &str = "XTTS_PORT";
pub const DEFAULT_PORT: u16 = 8477;
pub const DEFAULT_LANGUAGE: &str = "es";
pub const HOST: &str = "127.0.0.1";
/// The server script written into the app data folder.
pub const SERVER_SCRIPT_NAME: &str = "xtts_server.py";
/// Persisted pid of the live server, so a restart reuses the loaded model.
pub const PID_FILE_NAME: &str = "xtts-server.pid";
/// Server stdout/stderr log in the app data folder.
pub const LOG_FILE_NAME: &str = "xtts-server.log";
pub const MAX_TEXT_CHARS: usize = 2000;
/// The embedded Python server, shipped with the app.
pub const SERVER_SCRIPT: &str = include_str!("xtts_server.py");

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Total budget for one synthesis call; T3 requires at least 90 s. A 4-5 s
/// clip takes ~21 s at the measured RTF of 3.59.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// Health poll budget after spawning: the model load is ~13 s, tolerate a
/// cold disk (T3).
const HEALTH_TIMEOUT: Duration = Duration::from_secs(90);
const HEALTH_POLL: Duration = Duration::from_millis(250);
/// Health budget for reusing a live persisted server before replacing it.
const REUSE_HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const USER_AGENT: &str = "Nova/1.0";
const NOT_RUNNING: &str = "local XTTS server is not running (spawn it or check NOVA_XTTS_PYTHON)";
/// Measured-best child environment (see the module docs).
const CHILD_ENV: [(&str, &str); 3] = [
    ("HSA_OVERRIDE_GFX_VERSION", "11.0.0"),
    ("TORCH_ROCM_AOTRITON_ENABLE_EXPERIMENTAL", "1"),
    ("COQUI_TOS_AGREED", "1"),
];

/// Serializes spawns so two first-use calls share one server.
static SPAWN_GATE: Mutex<()> = Mutex::new(());
/// The child this app spawned, kept so it can be reaped and observed.
static SPAWNED: Mutex<Option<Child>> = Mutex::new(None);

/// Connection parameters for the local server; `port` matches the spawn
/// configuration so the client and the child always agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    pub port: u16,
}

impl Params {
    pub fn from_env() -> Self {
        Self {
            port: port_from_env(),
        }
    }
}

/// The localhost port from `XTTS_PORT`, falling back to [`DEFAULT_PORT`] when
/// unset, blank, zero or not a valid port number.
pub fn resolve_port(getenv: impl Fn(&str) -> Option<String>) -> u16 {
    getenv(ENV_PORT)
        .and_then(|raw| raw.trim().parse::<u16>().ok())
        .filter(|port| *port != 0)
        .unwrap_or(DEFAULT_PORT)
}

pub fn port_from_env() -> u16 {
    resolve_port(|key| std::env::var(key).ok())
}

pub fn server_url(port: u16) -> String {
    format!("http://{HOST}:{port}")
}

/// The spike venv's Python unless `NOVA_XTTS_PYTHON` overrides it.
pub fn resolve_python(getenv: impl Fn(&str) -> Option<String>, home: &Path) -> PathBuf {
    getenv(ENV_PYTHON)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share/nova-tts/venv/bin/python"))
}

/// Parse the persisted pid file; zero, blank and garbage are not a pid.
fn parse_pid(text: &str) -> Option<u32> {
    text.trim().parse::<u32>().ok().filter(|pid| *pid != 0)
}

fn encode_pid(pid: u32) -> String {
    format!("{pid}\n")
}

/// A persisted pid is reusable only when the file parses and the process
/// still runs; the caller then checks `/health` before trusting it.
fn live_persisted_pid(contents: Option<&str>, alive: impl FnOnce(u32) -> bool) -> Option<u32> {
    let pid = parse_pid(contents?)?;
    alive(pid).then_some(pid)
}

/// `/health` is ready only when the model has loaded and the server says "ok".
fn health_ready(status: u16, body: &str) -> bool {
    status == 200 && body.trim() == "ok"
}

/// A 503 whose body starts with this is a terminal model-load failure, not
/// the normal "still loading" 503.
fn health_failed(body: &str) -> bool {
    body.trim_start().starts_with("model load failed")
}

/// 16-bit little-endian mono PCM as the f32 samples the player and mouth
/// envelope speak; a trailing odd byte is dropped.
fn decode_pcm16le(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0)
        .collect()
}

fn effective_language(language: &str) -> &str {
    let trimmed = language.trim();
    if trimmed.is_empty() {
        DEFAULT_LANGUAGE
    } else {
        trimmed
    }
}

/// The JSON body for `POST /tts`.
fn request_body(text: &str, reference_path: &Path, language: &str) -> String {
    serde_json::json!({
        "text": text.trim(),
        "reference_path": reference_path.display().to_string(),
        "language": effective_language(language),
    })
    .to_string()
}

fn agent_with_timeout(timeout: Duration) -> ureq::Agent {
    crate::shared::http::config()
        // Non-2xx is a value to classify, not a transport error.
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT.min(timeout)))
        .timeout_global(Some(timeout))
        .user_agent(USER_AGENT)
        .build()
        .into()
}

fn request_error(error: ureq::Error) -> VoiceError {
    match error {
        ureq::Error::Timeout(timeout) => {
            VoiceError::new(format!("local XTTS request timed out ({timeout})"))
        }
        ureq::Error::Io(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
            VoiceError::new(NOT_RUNNING)
        }
        ureq::Error::Io(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            VoiceError::new(format!("local XTTS request timed out ({err})"))
        }
        ureq::Error::ConnectionFailed => VoiceError::new(NOT_RUNNING),
        other => VoiceError::new(format!("local XTTS request failed ({other})")),
    }
}

/// One `/health` probe; `None` when nothing answers.
fn fetch_health(port: u16, timeout: Duration) -> Option<(u16, String)> {
    let agent = agent_with_timeout(timeout);
    let mut response = agent
        .get(&format!("{}/health", server_url(port)))
        .call()
        .ok()?;
    let status = response.status().as_u16();
    let mut body = String::new();
    let _ = response
        .body_mut()
        .as_reader()
        .take(1024)
        .read_to_string(&mut body);
    Some((status, body.trim().to_owned()))
}

/// Poll `/health` until the model is ready or `timeout` elapses.
fn wait_health(port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some((status, body)) = fetch_health(port, HEALTH_PROBE_TIMEOUT)
            && health_ready(status, &body)
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(HEALTH_POLL);
    }
}

/// Whether `pid` is a process of this computer that still runs.
fn process_exists(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    system.process(pid).is_some()
}

fn signal_process(pid: u32, term: bool) {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    if let Some(process) = system.process(pid) {
        // SIGTERM lets the Python server shut down cleanly; Windows has no
        // Term signal, so `kill_with` returns None and the hard kill runs.
        if term && matches!(process.kill_with(Signal::Term), Some(true)) {
            return;
        }
        process.kill();
    }
}

/// Stop a stale server: SIGTERM first, wait up to ~2 s, then hard kill.
fn terminate_pid(pid: u32) {
    signal_process(pid, true);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if !process_exists(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    signal_process(pid, false);
}

fn install_server_script(data_dir: &Path) -> Result<PathBuf, VoiceError> {
    let path = data_dir.join(SERVER_SCRIPT_NAME);
    crate::features::genui::write_if_changed(&path, SERVER_SCRIPT).ok_or_else(|| {
        VoiceError::new(format!(
            "could not write the local XTTS server script to {}",
            path.display()
        ))
    })?;
    Ok(path)
}

fn python_binary() -> Result<PathBuf, VoiceError> {
    let home = dirs::home_dir().ok_or_else(|| {
        VoiceError::new(format!(
            "could not resolve the home folder for the local XTTS venv — set {ENV_PYTHON}"
        ))
    })?;
    let candidate = resolve_python(|key| std::env::var(key).ok(), &home);
    if candidate.is_file() {
        return Ok(candidate);
    }
    if candidate.components().count() == 1
        && let Some(found) = pi_rpc::find_program(&candidate.to_string_lossy())
    {
        return Ok(found);
    }
    Err(VoiceError::new(format!(
        "local XTTS python not found at {} — set {ENV_PYTHON} to the spike venv's python (~/.local/share/nova-tts/venv/bin/python)",
        candidate.display()
    )))
}

fn read_pid_file(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn log_tail(path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let start = text
        .char_indices()
        .rev()
        .nth(400)
        .map_or(0, |(index, _)| index);
    text[start..].trim().to_owned()
}

fn reap_spawned() {
    let mut slot = SPAWNED.lock().unwrap_or_else(|poison| poison.into_inner());
    let exited = matches!(slot.as_mut().map(Child::try_wait), Some(Ok(Some(_))));
    if exited {
        *slot = None;
    }
}

/// Make sure a local XTTS server is running and its model is loaded.
///
/// Writes the server script into the app data folder, reuses a persisted
/// server when its pid is alive and `/health` answers 200 within ~2 s, and
/// otherwise terminates any stale pid, spawns the venv Python with the
/// measured ROCm environment, polls `/health` for up to 90 s and persists the
/// pid only once the model is ready.
pub fn spawn_server() -> Result<(), VoiceError> {
    let _gate = SPAWN_GATE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    reap_spawned();
    let data_dir = crate::shared::data_dir::app()
        .ok_or_else(|| VoiceError::new("no app data folder for the local XTTS server"))?;
    let port = port_from_env();
    let script = install_server_script(&data_dir)?;
    let pid_path = data_dir.join(PID_FILE_NAME);

    // Reuse a server left running by an earlier launch: skips the ~13 s model load.
    if let Some(pid) = live_persisted_pid(read_pid_file(&pid_path).as_deref(), process_exists) {
        if wait_health(port, REUSE_HEALTH_TIMEOUT) {
            return Ok(());
        }
        terminate_pid(pid);
    }
    let _ = std::fs::remove_file(&pid_path);

    let python = python_binary()?;
    let log_path = data_dir.join(LOG_FILE_NAME);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
        .map_err(|err| {
            VoiceError::new(format!(
                "could not open the local XTTS log {} ({err})",
                log_path.display()
            ))
        })?;
    let errors = file.try_clone().map_err(|err| {
        VoiceError::new(format!(
            "could not open the local XTTS log {} ({err})",
            log_path.display()
        ))
    })?;
    let mut command = pi_rpc::command(&python);
    command
        .arg(&script)
        .env("PATH", pi_rpc::child_path())
        .env(ENV_PORT, port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(errors));
    for (name, value) in CHILD_ENV {
        command.env(name, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // Own process group: keeps the loaded model alive for the next launch
        // (the persisted pid is reused) instead of dying with the app's shell.
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|err| {
        VoiceError::new(format!(
            "could not start local XTTS server with {} ({err})",
            python.display()
        ))
    })?;

    let deadline = Instant::now() + HEALTH_TIMEOUT;
    let mut ready = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = log_tail(&log_path);
                return Err(VoiceError::new(format!(
                    "local XTTS server exited during startup ({status}) — see {}{}",
                    log_path.display(),
                    if tail.is_empty() {
                        String::new()
                    } else {
                        format!(": {tail}")
                    }
                )));
            }
            Ok(None) => {}
            Err(err) => {
                pi_rpc::kill_tree(&mut child);
                return Err(VoiceError::new(format!(
                    "could not check the local XTTS server process ({err})"
                )));
            }
        }
        if let Some((status, body)) = fetch_health(port, HEALTH_PROBE_TIMEOUT) {
            if health_ready(status, &body) {
                ready = true;
                break;
            }
            if health_failed(&body) {
                pi_rpc::kill_tree(&mut child);
                let _ = std::fs::remove_file(&pid_path);
                return Err(VoiceError::new(format!(
                    "local XTTS server could not load the model: {body} — see {}",
                    log_path.display()
                )));
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(HEALTH_POLL);
    }
    if !ready {
        pi_rpc::kill_tree(&mut child);
        let _ = std::fs::remove_file(&pid_path);
        let tail = log_tail(&log_path);
        return Err(VoiceError::new(format!(
            "local XTTS server did not answer /health on {HOST}:{port} within {} s — see {}{}",
            HEALTH_TIMEOUT.as_secs(),
            log_path.display(),
            if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            }
        )));
    }

    let pid = child.id();
    if let Err(err) = std::fs::write(&pid_path, encode_pid(pid)) {
        pi_rpc::kill_tree(&mut child);
        return Err(VoiceError::new(format!(
            "could not write the local XTTS pid file {} ({err})",
            pid_path.display()
        )));
    }
    *SPAWNED.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(child);
    Ok(())
}

/// POST `/tts` and return the decoded 24 kHz mono samples.
///
/// The `ureq` call is blocking (the same client and boundary as
/// `elevenlabs.rs`), so `cancelled` is checked before the request and between
/// body reads: cancelling during synthesis takes effect once the response
/// starts arriving rather than aborting the in-flight GPU work.
pub fn synthesize_cancellable(
    params: Params,
    text: &str,
    reference_path: &Path,
    language: &str,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<f32>, VoiceError> {
    if cancelled() {
        return Err(VoiceError::new("speech cancelled"));
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(VoiceError::new("empty reply text"));
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(VoiceError::new(format!(
            "text is too long for the local XTTS server (max {MAX_TEXT_CHARS} characters)"
        )));
    }
    if reference_path.as_os_str().is_empty() {
        return Err(VoiceError::new(
            "no reference audio configured for the local XTTS voice",
        ));
    }
    let body = request_body(text, reference_path, language);
    let url = format!("{}/tts", server_url(params.port));
    let agent = agent_with_timeout(REQUEST_TIMEOUT);
    let mut response = agent
        .post(&url)
        .header("content-type", "application/json")
        .send(body)
        .map_err(request_error)?;
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    {
        let mut reader = response.body_mut().as_reader();
        let mut chunk = [0_u8; 16 * 1024];
        loop {
            if cancelled() {
                return Err(VoiceError::new("speech cancelled"));
            }
            let read = reader.read(&mut chunk).map_err(|err| match err.kind() {
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                    VoiceError::new(format!("local XTTS response timed out ({err})"))
                }
                _ => VoiceError::new(format!("could not read the local XTTS response ({err})")),
            })?;
            if read == 0 {
                break;
            }
            if bytes.len().saturating_add(read) > MAX_RESPONSE_BYTES {
                return Err(VoiceError::new(format!(
                    "local XTTS response is too large (max {MAX_RESPONSE_BYTES} bytes)"
                )));
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
    }
    if cancelled() {
        return Err(VoiceError::new("speech cancelled"));
    }
    if !(200..300).contains(&status) {
        let text = String::from_utf8_lossy(&bytes);
        let detail = text.trim();
        return Err(VoiceError::new(if detail.is_empty() {
            format!("local XTTS server returned HTTP {status}")
        } else {
            format!("local XTTS server returned HTTP {status}: {detail}")
        }));
    }
    let samples = decode_pcm16le(&bytes);
    if samples.is_empty() {
        return Err(VoiceError::new("local XTTS server returned empty audio"));
    }
    Ok(samples)
}

/// Synthesize with the env-configured port and no cancellation.
pub fn synthesize(
    text: &str,
    reference_path: &Path,
    language: &str,
) -> Result<Vec<f32>, VoiceError> {
    synthesize_cancellable(Params::from_env(), text, reference_path, language, || false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn pcm16_little_endian_decodes_to_exact_samples_and_drops_a_trailing_byte() {
        assert!(decode_pcm16le(&[]).is_empty());
        let bytes = [0x00, 0x00, 0xff, 0x7f, 0x00, 0x80, 0x00, 0xc0];
        assert_eq!(
            decode_pcm16le(&bytes),
            vec![0.0, 32767.0 / 32768.0, -1.0, -0.5]
        );
        assert_eq!(decode_pcm16le(&[0xff, 0x7f, 0x01]).len(), 1);
    }

    #[test]
    fn the_port_defaults_and_reads_the_shared_environment_variable() {
        assert_eq!(DEFAULT_PORT, 8477);
        assert_eq!(resolve_port(|_| None), DEFAULT_PORT);
        assert_eq!(resolve_port(env_from(&[(ENV_PORT, "9123")])), 9123);
        assert_eq!(resolve_port(env_from(&[(ENV_PORT, " 9123 ")])), 9123);
        for invalid in ["", "  ", "0", "65536", "not-a-port", "-1"] {
            assert_eq!(
                resolve_port(env_from(&[(ENV_PORT, invalid)])),
                DEFAULT_PORT,
                "{invalid:?} must fall back"
            );
        }
    }

    #[test]
    fn the_python_defaults_to_the_spike_venv_and_can_be_overridden() {
        let home = Path::new("/home/tester");
        let default = PathBuf::from("/home/tester/.local/share/nova-tts/venv/bin/python");
        assert_eq!(resolve_python(|_| None, home), default);
        assert_eq!(
            resolve_python(env_from(&[(ENV_PYTHON, " /opt/py/bin/python ")]), home),
            PathBuf::from("/opt/py/bin/python")
        );
        assert_eq!(
            resolve_python(env_from(&[(ENV_PYTHON, "   ")]), home),
            default
        );
    }

    #[test]
    fn a_persisted_pid_is_reused_only_when_it_parses_and_is_alive() {
        assert_eq!(parse_pid("4321\n"), Some(4321));
        assert_eq!(parse_pid(" 4321 "), Some(4321));
        assert_eq!(parse_pid(""), None);
        assert_eq!(parse_pid("0"), None);
        assert_eq!(parse_pid("not-a-pid"), None);
        assert_eq!(encode_pid(4321), "4321\n");

        let alive = |pid: u32| pid == 4321;
        assert_eq!(live_persisted_pid(Some("4321\n"), alive), Some(4321));
        assert_eq!(live_persisted_pid(Some("9999\n"), alive), None);
        assert_eq!(live_persisted_pid(Some("garbage"), alive), None);
        assert_eq!(live_persisted_pid(None, alive), None);
    }

    #[test]
    fn health_is_ready_only_when_the_model_answered_ok() {
        assert!(health_ready(200, "ok"));
        assert!(health_ready(200, " ok \n"));
        assert!(!health_ready(503, "loading"));
        assert!(!health_ready(500, "ok"));
        assert!(!health_ready(200, "loading"));
        assert!(health_failed("model load failed: boom"));
        assert!(!health_failed("loading"));
        assert!(!health_failed("ok"));
    }

    #[test]
    fn the_request_body_carries_text_reference_and_defaults_language_to_spanish() {
        let value: serde_json::Value =
            serde_json::from_str(&request_body(" hola ", Path::new("/refs/rem.wav"), "")).unwrap();
        assert_eq!(value["text"], "hola");
        assert_eq!(value["reference_path"], "/refs/rem.wav");
        assert_eq!(value["language"], "es");

        let value: serde_json::Value =
            serde_json::from_str(&request_body("hi", Path::new("/r.wav"), "en")).unwrap();
        assert_eq!(value["language"], "en");
    }

    #[test]
    fn a_call_cancelled_before_the_request_returns_immediately() {
        let error = synthesize_cancellable(
            Params { port: 1 },
            "hola",
            Path::new("/tmp/ref.wav"),
            "es",
            || true,
        )
        .unwrap_err();
        assert_eq!(error.message(), "speech cancelled");
    }

    #[test]
    fn empty_text_never_reaches_the_network() {
        let error = synthesize_cancellable(
            Params { port: 1 },
            "   ",
            Path::new("/tmp/ref.wav"),
            "es",
            || false,
        )
        .unwrap_err();
        assert_eq!(error.message(), "empty reply text");
    }

    #[test]
    fn installing_the_server_script_writes_the_embedded_python_into_the_data_folder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = install_server_script(dir.path()).expect("the script writes");
        assert_eq!(path, dir.path().join(SERVER_SCRIPT_NAME));
        let written = std::fs::read_to_string(&path).expect("the script is readable");
        assert_eq!(written, SERVER_SCRIPT);
        assert!(written.contains("ThreadingHTTPServer"));
    }

    #[test]
    #[ignore = "spawns the real XTTS server on the GPU (~13 s model load) and needs ~/.local/share/nova-tts/ref.wav"]
    fn real_spawn_synthesis_and_reuse_via_the_rust_path() {
        let home = std::env::var("HOME").expect("HOME");
        let reference = PathBuf::from(home).join(".local/share/nova-tts/ref.wav");
        assert!(
            reference.is_file(),
            "reference clip missing: {}",
            reference.display()
        );
        let vram_mb = || -> String {
            (0..4)
                .find_map(|card| {
                    std::fs::read_to_string(format!(
                        "/sys/class/drm/card{card}/device/mem_info_vram_used"
                    ))
                    .ok()
                })
                .map(|s| format!("{} MB", s.trim().parse::<u64>().unwrap_or(0) / 1_048_576))
                .unwrap_or_else(|| "n/a".into())
        };

        // Cold spawn: writes the script, starts the venv Python, polls
        // /health until the model is on the GPU.
        let t0 = Instant::now();
        spawn_server().expect("spawn the local XTTS server");
        eprintln!(
            "spawn_server: {:.1}s (vram: {})",
            t0.elapsed().as_secs_f32(),
            vram_mb()
        );

        // The exact call speech.rs makes, through the ureq client.
        let t1 = Instant::now();
        let samples = synthesize("Hola, soy Nova.", &reference, DEFAULT_LANGUAGE)
            .expect("synthesis through the Rust path");
        let dt = t1.elapsed().as_secs_f32();
        let audio = samples.len() as f32 / SAMPLE_RATE as f32;
        eprintln!(
            "synthesize: {dt:.1}s for {audio:.2}s audio (rtf {:.2}, vram: {})",
            dt / audio,
            vram_mb()
        );
        assert!(!samples.is_empty(), "no samples returned");
        assert!(audio > 0.5, "audio too short: {audio:.2}s");

        // A second spawn must reuse the live server, not reload the model.
        let t2 = Instant::now();
        spawn_server().expect("reuse the live server");
        let reuse = t2.elapsed().as_secs_f32();
        eprintln!("reuse spawn_server: {reuse:.2}s");
        assert!(
            reuse < 5.0,
            "reuse took {reuse:.1}s — pid/health reuse is broken"
        );

        // Leave no GPU process behind while the user may be gaming.
        let data_dir = crate::shared::data_dir::app().expect("app data folder");
        let pid_path = data_dir.join(PID_FILE_NAME);
        if let Some(pid) = read_pid_file(&pid_path).as_deref().and_then(parse_pid) {
            terminate_pid(pid);
        }
        let _ = std::fs::remove_file(&pid_path);
    }
}
