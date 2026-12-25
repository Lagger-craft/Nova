//! The web browsers installed on this machine, and opening a page in one.
//! What to look for and how to launch it is `gentle_core::web_browsers`;
//! the places are probed like the editors' (`platform::ides`).

use std::path::PathBuf;
use std::process::Stdio;

use gentle_core::ides::Os;
use gentle_core::web_browsers::{self, BROWSERS, WebBrowser};

use super::ides::find;

/// A browser found on disk.
#[derive(Clone, Debug)]
pub struct Installed {
    pub browser: &'static WebBrowser,
    /// The app bundle (macOS) or the program to run.
    pub path: PathBuf,
}

/// Where `browser` is installed here, if it is. Reads the disk and may run
/// the login shell once for the PATH: call it off the main thread.
pub fn locate(browser: &'static WebBrowser) -> Option<Installed> {
    let path = browser.lookups(Os::CURRENT).iter().find_map(find)?;
    Some(Installed { browser, path })
}

/// Every catalogued browser present here, in catalog order. Off the main
/// thread, like [`locate`].
pub fn detect() -> Vec<Installed> {
    BROWSERS.iter().filter_map(locate).collect()
}

/// The app's own browser profile directory: `<data>/nova/browser-profile`
/// (`XDG_DATA_HOME` or `~/.local/share` on Linux, `%LOCALAPPDATA%` on
/// Windows). `None` when the home cannot be resolved.
fn profile_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir).join("nova/browser-profile"));
    }
    // Linux: `XDG_DATA_HOME` else `~/.local/share`; Windows: `%LOCALAPPDATA%`.
    dirs::data_dir().map(|dir| dir.join("nova/browser-profile"))
}

/// Open `url` (http or https only) in `browser`, which comes to the front,
/// without waiting for it. The URL is one argument of the browser's own
/// program (`open -a` on macOS); no shell runs.
pub fn open(browser: &Installed, url: &str) -> std::io::Result<()> {
    // A container browser runs with the app's own profile directory, so its
    // session never touches the browser's everyday one. Linux and Windows
    // only (macOS's `open -a` cannot forward arguments; see `launch`).
    let profile_path = if browser.browser.container {
        profile_dir()
    } else {
        None
    };
    let profile = profile_path.as_deref();
    let (program, args) = web_browsers::launch(Os::CURRENT, &browser.path, url, profile)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "only http(s) pages open in a browser",
            )
        })?;
    let mut child = pi_rpc::command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reap it whenever it exits (`open` returns at once; a browser that was
    // already running hands the page over and exits too).
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
