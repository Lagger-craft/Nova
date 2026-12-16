//! LangCore Live2D Studio integration: the MCP bridge registration, the
//! studio folder, the bridge's status endpoint and the agent's `mcp.json`.
//! The work runs here; Settings drives it. The pure argv, URLs and status
//! decoder live in `gentle_core::live2d`.

use std::path::Path;
use std::time::Duration;

use gentle_core::live2d::{
    BridgeStatus, DEFAULT_BRIDGE_URL, SERVER, mcp_add_argv, parse_status, status_url, studio_folder,
};
use serde_json::Value;

use super::probe::run_logged;
use super::{Log, Words, user_home};
use crate::features::backend;

/// How long the bridge has to answer a status check.
const BRIDGE_TIMEOUT: Duration = Duration::from_secs(1);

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

/// Blocking: looks for the studio folder, Pi's registration and the bridge.
pub fn status() -> Live2dStatus {
    let studio = studio_folder(&user_home());
    let studio_ready = studio
        .join("scripts")
        .join("agent-mcp-server.mjs")
        .is_file();
    Live2dStatus {
        studio,
        studio_ready,
        connected: is_registered(&pi_rpc::resolve_homes().agent),
        bridge: fetch_bridge(DEFAULT_BRIDGE_URL),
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
