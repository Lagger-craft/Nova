//! Pure LangCore Live2D Studio integration (S2/T1): where the studio lives,
//! the argv that registers its MCP bridge with `gentle-shell mcp add`, the dev
//! server launch command, the status URL and a typed decoder for
//! `GET /api/agent/status`. No IO: the app runs the commands and the request.

use std::path::{Path, PathBuf};

use serde::Deserialize;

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

/// `npm run dev -- --port <port> --strictPort`, run in `studio`.
pub fn dev_server(studio: &Path, port: u16) -> DevServer {
    DevServer {
        argv: Argv {
            program: "npm".to_string(),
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

/// `GET <bridge>/api/agent/status`.
pub fn status_url(bridge_url: &str) -> String {
    format!("{}/api/agent/status", bridge_base(bridge_url))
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
        assert_eq!(server.argv.program, "npm");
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
}
