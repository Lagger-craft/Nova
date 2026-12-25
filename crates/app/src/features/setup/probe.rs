//! Running tools (captured with a deadline, or streamed into the log),
//! version parsing, and the platform label.

use std::io::{BufRead as _, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use super::{Log, Words};

/// `(major, minor, patch)`.
pub type Version = (u64, u64, u64);

/// `v22.19.0`, `22.19`, `go1.25.10`, `1.25rc1` → numbers; missing parts are 0.
pub fn parse_version(text: &str) -> Option<Version> {
    let text = text.trim();
    let text = text.strip_prefix("go").unwrap_or(text);
    let text = text.strip_prefix('v').unwrap_or(text);
    let mut parts = [0u64; 3];
    let mut found = 0;
    for (i, part) in text.split('.').take(3).enumerate() {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            break;
        }
        parts[i] = digits.parse().ok()?;
        found = i + 1;
        if digits.len() != part.len() {
            break;
        }
    }
    (found > 0).then_some((parts[0], parts[1], parts[2]))
}

pub fn show_version(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// `go version go1.25.10 windows/amd64` → `go1.25.10`'s version.
pub fn go_version(output: &str) -> Option<Version> {
    output
        .split_whitespace()
        .find(|w| w.starts_with("go") && w[2..].starts_with(|c: char| c.is_ascii_digit()))
        .and_then(parse_version)
}

/// How long a check gives a tool to answer.
pub const DEADLINE: Duration = Duration::from_secs(20);

/// How long the first run of a tool just installed may take: before it
/// starts, the system can scan its new files (an antivirus on a slow
/// machine), which a later run doesn't wait for.
pub const FIRST_RUN: Duration = Duration::from_secs(120);

/// How a tool run with a deadline went.
#[derive(Debug, PartialEq)]
pub enum Answer {
    /// It exited: whether it succeeded, and its stdout.
    Exited(bool, String),
    /// It couldn't start.
    NotStarted,
    /// It was still running at the deadline (it is killed then).
    Late,
}

/// Run a tool on the merged PATH, giving it `deadline` to answer.
pub fn ask(program: &Path, args: &[&str], deadline: Duration) -> Answer {
    let mut command = pi_rpc::command(program);
    command
        .args(args)
        .env("PATH", pi_rpc::child_path())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let started = Instant::now();
    match pi_rpc::output_within(&mut command, deadline) {
        Some((ok, out)) => Answer::Exited(ok, out),
        // `output_within` gives up on a run it started only at the deadline.
        None if started.elapsed() >= deadline => Answer::Late,
        None => Answer::NotStarted,
    }
}

/// A tool's stdout and whether it succeeded, run on the merged PATH; `None`
/// when it can't start or outlives `DEADLINE` (it is killed then).
pub fn capture(program: &Path, args: &[&str]) -> Option<(bool, String)> {
    match ask(program, args, DEADLINE) {
        Answer::Exited(ok, out) => Some((ok, out)),
        Answer::NotStarted | Answer::Late => None,
    }
}

/// The trimmed stdout of a successful run.
pub fn output_of(program: &Path, args: &[&str]) -> Option<String> {
    capture(program, args)
        .filter(|(ok, _)| *ok)
        .map(|(_, text)| text.trim().to_string())
}

static ANSI: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)").unwrap()
});

/// Every output line, without colors; a line redrawn with `\r` (progress
/// bars, spinners) only reports its final state.
fn pump(stream: impl Read, log: &Log) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf);
                let last = text
                    .split('\r')
                    .map(|part| ANSI.replace_all(part, "").trim_end().to_string())
                    .rfind(|part| part.trim().chars().count() > 1);
                if let Some(line) = last {
                    log(line);
                }
            }
        }
    }
}

/// Run `command` (stdin closed, the merged PATH unless it sets its own),
/// streaming stdout and stderr lines into `log`; an error names `what` and
/// the exit code.
pub fn run_logged(
    mut command: Command,
    what: &str,
    log: &Log,
    words: &Words,
) -> Result<(), String> {
    if !command.get_envs().any(|(key, _)| key == "PATH") {
        command.env("PATH", pi_rpc::child_path());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("{} {what}: {e}", words.error_start))?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    std::thread::scope(|scope| {
        if let Some(out) = stdout {
            scope.spawn(move || pump(out, log));
        }
        if let Some(err) = stderr {
            scope.spawn(move || pump(err, log));
        }
    });
    let status = child
        .wait()
        .map_err(|e| format!("{what} {} {e}", words.error_didnt_finish))?;
    if status.success() {
        Ok(())
    } else {
        Err(match status.code() {
            Some(code) => format!("{what} {} {code}).", words.error_failed_exit),
            None => format!("{what} {}", words.error_was_stopped),
        })
    }
}

// ── Platform ───────────────────────────────────────────────────────────────

fn arch_label(arch: &str) -> &str {
    match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// A `KEY=value` from `/etc/os-release`, unquoted.
pub fn os_release_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let value = line.strip_prefix(key)?.strip_prefix('=')?.trim();
        let value = value.trim_matches(|c| c == '"' || c == '\'');
        (!value.is_empty()).then(|| value.to_string())
    })
}

/// `Ubuntu 24.04` from `/etc/os-release`.
pub fn linux_name(os_release: &str) -> String {
    match (
        os_release_value(os_release, "NAME"),
        os_release_value(os_release, "VERSION_ID"),
    ) {
        (Some(name), Some(version)) => format!("{name} {version}"),
        _ => os_release_value(os_release, "PRETTY_NAME")
            .or_else(|| os_release_value(os_release, "NAME"))
            .unwrap_or_else(|| "Linux".into()),
    }
}

/// `Microsoft Windows [Version 10.0.22631.4602]` → `Windows 11`.
pub fn windows_name(ver: &str) -> String {
    let numbers = ver
        .split("Version")
        .nth(1)
        .map(|rest| rest.trim_matches(|c: char| c == ' ' || c == ']' || c == '\r' || c == '\n'))
        .map(|v| {
            v.split('.')
                .map(|p| p.parse::<u64>().ok())
                .collect::<Vec<_>>()
        });
    match numbers.as_deref() {
        Some([Some(10), Some(0), Some(build), ..]) if *build >= 22000 => "Windows 11".into(),
        Some([Some(10), Some(0), ..]) => "Windows 10".into(),
        _ => "Windows".into(),
    }
}

pub fn platform_label() -> String {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "macos" => {
            let version = output_of(Path::new("/usr/bin/sw_vers"), &["-productVersion"])
                .filter(|v| !v.is_empty())
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            let chip = if arch == "aarch64" {
                "Apple silicon"
            } else {
                "Intel"
            };
            format!("macOS{version} · {chip}")
        }
        "windows" => {
            let ver = output_of(Path::new("cmd"), &["/c", "ver"]).unwrap_or_default();
            format!("{} · {}", windows_name(&ver), arch_label(arch))
        }
        "linux" => {
            let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
            format!("{} · {}", linux_name(&release), arch_label(arch))
        }
        other => format!("{other} · {}", arch_label(arch)),
    }
}

/// The machine's hostname: `COMPUTERNAME` on Windows, `/etc/hostname` on
/// Unix (with `HOSTNAME` as the shell fallback). Empty when none of them
/// says anything, so callers can leave the label out instead of guessing.
pub fn hostname_label() -> String {
    let raw = match std::env::consts::OS {
        "windows" => std::env::var("COMPUTERNAME").ok(),
        _ => std::fs::read_to_string("/etc/hostname")
            .ok()
            .or_else(|| std::env::var("HOSTNAME").ok()),
    };
    raw.map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_compares_versions() {
        assert_eq!(parse_version("v22.19.0"), Some((22, 19, 0)));
        assert_eq!(parse_version("22.19"), Some((22, 19, 0)));
        assert_eq!(parse_version("go1.25.10"), Some((1, 25, 10)));
        assert_eq!(parse_version("1.25rc1"), Some((1, 25, 0)));
        assert_eq!(parse_version("not found"), None);
        assert!(parse_version("v22.18.9") < parse_version("22.19"));
        assert!(parse_version("v22.21.1") >= parse_version("v22.19.0"));
        assert!(parse_version("go1.25.9") < parse_version("go1.25.10"));
        assert_eq!(
            go_version("go version go1.25.10 windows/amd64"),
            Some((1, 25, 10))
        );
        assert_eq!(go_version("nothing"), None);
        assert_eq!(show_version((22, 19, 0)), "22.19.0");
    }

    #[test]
    fn names_platforms() {
        let ubuntu = "PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nID=ubuntu\n";
        assert_eq!(linux_name(ubuntu), "Ubuntu 24.04");
        assert_eq!(
            linux_name("PRETTY_NAME=\"Arch Linux\"\nNAME=\"Arch Linux\"\n"),
            "Arch Linux"
        );
        assert_eq!(linux_name(""), "Linux");
        assert_eq!(
            windows_name("\r\nMicrosoft Windows [Version 10.0.22631.4602]\r\n"),
            "Windows 11"
        );
        assert_eq!(
            windows_name("Microsoft Windows [Version 10.0.19045.5247]"),
            "Windows 10"
        );
        assert_eq!(windows_name(""), "Windows");
    }

    /// A run past its deadline is late, which a program that can't start or
    /// one that fails is not.
    #[cfg(unix)]
    #[test]
    fn a_run_past_its_deadline_is_late() {
        let deadline = Duration::from_millis(300);
        let sh = Path::new("/bin/sh");
        assert_eq!(ask(sh, &["-c", "exec sleep 5"], deadline), Answer::Late);
        let missing = std::env::temp_dir().join(format!("gs-no-tool-{}", std::process::id()));
        assert_eq!(ask(&missing, &[], deadline), Answer::NotStarted);
        assert_eq!(
            ask(sh, &["-c", "echo 1.0; exit 3"], DEADLINE),
            Answer::Exited(false, "1.0\n".into())
        );
    }
}
