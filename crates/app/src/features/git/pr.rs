//! Pull requests through the GitHub CLI (`gh`): whether it runs where the
//! repository's git runs, and creating the request. Call everything here off
//! the UI thread.

use std::path::Path;
use std::process::Stdio;

use gentle_core::git::pr::{PrRequest, parse_pr_url};

/// `gh` for the repository at `cwd`, run where its agents run (as the git
/// feature runs `git`), with `args`. Never prompts: there is no terminal to
/// answer.
fn command(cwd: &Path, args: &[&str]) -> std::process::Command {
    let mut argv = vec!["gh"];
    argv.extend(args);
    let mut command = match crate::features::backend::in_folder(cwd, &argv) {
        Some(command) => command,
        None => {
            let mut command = pi_rpc::command("gh");
            command.current_dir(cwd).args(args);
            command
        }
    };
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null());
    command
}

/// Whether `gh` runs where the repository's git runs: its `--version`
/// answers.
pub fn available(toplevel: &Path) -> bool {
    command(toplevel, &["--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success())
}

/// Open the pull request with `gh pr create`. On success, the URL `gh`
/// printed (or what it printed when there was no link); on failure, `gh`'s
/// own message, for [`gentle_core::git::pr::error_text`] to read.
pub fn create(toplevel: &Path, request: &PrRequest) -> Result<String, String> {
    let args = request.args();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = command(toplevel, &args)
        .output()
        .map_err(|e| format!("gh: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.status.success() {
        let printed = if stdout.trim().is_empty() {
            stderr.as_ref()
        } else {
            stdout.as_ref()
        };
        let url = parse_pr_url(printed)
            .or_else(|| parse_pr_url(&stdout))
            .or_else(|| parse_pr_url(&stderr));
        return Ok(url.unwrap_or_else(|| printed.trim().to_string()));
    }
    let detail = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    Err(detail.trim().to_string())
}
