//! Which display server the app's window uses on Linux. The window is native
//! Wayland whenever the session has one: the desktop overlay (a wlr-layer-shell
//! surface) and the rest of the compositor's features only exist there. X11 is
//! the opt-out, [`NATIVE_WAYLAND_ENV`] set to `0` or `false`, which puts the
//! window on XWayland so the in-app browser (WebKitGTK) can embed: only X11 has
//! child windows. WSLg names both servers and gets the native window like any
//! other Wayland session, which is also the one without the light title bar its
//! X11 window manager frames every XWayland window with (it lacks
//! `_GTK_FRAME_EXTENTS`, so the window can't draw its own).

use std::ffi::OsStr;

/// The Linux window's opt-OUT of native Wayland: `0` or `false` (trimmed, any
/// case) puts the window back on XWayland under a Wayland session, which is
/// what the in-app browser (WebKitGTK) needs to embed; empty or unset is the
/// default, native Wayland. Any other value asks for Wayland too.
pub const NATIVE_WAYLAND_ENV: &str = "GENTLE_SHELL_GPUI_WAYLAND";

/// The display server a Linux window connects to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    Wayland,
    X11,
    /// Neither variable names one: GPUI starts headless.
    None,
}

/// The window's display server from the session's `WAYLAND_DISPLAY` and
/// `DISPLAY`, the user's [`NATIVE_WAYLAND_ENV`] and `WSL_DISTRO_NAME`
/// (set inside WSL, whose WSLg names both servers). A Wayland session gets the
/// native window, which is where the desktop overlay lives; the variable is
/// the opt-out (`0`/`false`) back to X11 (XWayland under a Wayland session),
/// which is what the in-app browser embeds in. A session with no Wayland
/// server, and one that names neither, stay on X11 and headless as before;
/// `WSL_DISTRO_NAME` no longer changes the default, since WSLg's native window
/// is already the one without its frame. Empty variables name nothing, as in
/// GPUI.
pub fn linux_window(
    wayland_display: Option<&OsStr>,
    x11_display: Option<&OsStr>,
    native_wayland: Option<&OsStr>,
    _wsl_distro: Option<&OsStr>,
) -> DisplayServer {
    let set = |value: Option<&OsStr>| value.is_some_and(|value| !value.is_empty());
    let native = explicit_native_wayland(native_wayland).unwrap_or(true);
    match (set(wayland_display), set(x11_display)) {
        (true, true) if native => DisplayServer::Wayland,
        (_, true) => DisplayServer::X11,
        (true, false) => DisplayServer::Wayland,
        (false, false) => DisplayServer::None,
    }
}

/// What [`NATIVE_WAYLAND_ENV`] says, or `None` where it names nothing and the
/// default decides: empty (or blank) is unset, `0`/`false` is the X11 opt-out,
/// anything else asks for Wayland.
fn explicit_native_wayland(value: Option<&OsStr>) -> Option<bool> {
    let value = value?.to_str()?.trim();
    if value.is_empty() {
        return None;
    }
    let opt_out = value.eq_ignore_ascii_case("0") || value.eq_ignore_ascii_case("false");
    Some(!opt_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(value: &str) -> Option<&OsStr> {
        Some(OsStr::new(value))
    }

    #[test]
    fn a_wayland_session_with_xwayland_runs_the_window_natively_unless_opted_out() {
        let (wayland, x11) = (os("wayland-0"), os(":0"));
        // The default: the native window, which is what the desktop overlay
        // (a layer surface) needs.
        assert_eq!(
            linux_window(wayland, x11, None, None),
            DisplayServer::Wayland
        );
        // An empty variable names nothing, as GPUI reads it: still default.
        assert_eq!(
            linux_window(wayland, x11, os(""), None),
            DisplayServer::Wayland
        );
        // The opt-out, back to XWayland for the in-app browser.
        assert_eq!(
            linux_window(wayland, x11, os("0"), None),
            DisplayServer::X11
        );
        assert_eq!(
            linux_window(wayland, x11, os("false"), None),
            DisplayServer::X11
        );
        assert_eq!(
            linux_window(wayland, x11, os(" FALSE "), None),
            DisplayServer::X11
        );
        // Asking for Wayland explicitly changes nothing now.
        assert_eq!(
            linux_window(wayland, x11, os("1"), None),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(wayland, x11, os("true"), None),
            DisplayServer::Wayland
        );
    }

    #[test]
    fn under_wslg_the_window_is_native_unless_the_user_asks_for_x11() {
        let (wayland, x11, wsl) = (os("wayland-0"), os(":0"), os("Ubuntu"));
        // WSLg names both servers and needs no special default any more: its
        // Wayland windows are the ones without the frame it can't remove.
        assert_eq!(
            linux_window(wayland, x11, None, wsl),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(wayland, x11, os(""), wsl),
            DisplayServer::Wayland
        );
        assert_eq!(linux_window(wayland, x11, os("0"), wsl), DisplayServer::X11);
        assert_eq!(
            linux_window(wayland, x11, os("false"), wsl),
            DisplayServer::X11
        );
        // An empty distro name is no WSL; the same default holds either way,
        // and X11 alone is still X11.
        assert_eq!(
            linux_window(wayland, x11, None, os("")),
            DisplayServer::Wayland
        );
        assert_eq!(linux_window(None, x11, None, wsl), DisplayServer::X11);
    }

    #[test]
    fn only_the_display_servers_the_session_names_are_used() {
        // Wayland without XWayland stays on Wayland, which the opt-out cannot
        // move: there is no X server to use.
        assert_eq!(
            linux_window(os("wayland-0"), None, None, None),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(os("wayland-0"), None, os("0"), None),
            DisplayServer::Wayland
        );
        assert_eq!(
            linux_window(os("wayland-0"), os(""), None, None),
            DisplayServer::Wayland
        );
        // X11 alone is X11, whatever the variable says.
        assert_eq!(
            linux_window(os(""), os(":0"), None, None),
            DisplayServer::X11
        );
        assert_eq!(
            linux_window(None, os(":0"), os("1"), None),
            DisplayServer::X11
        );
        assert_eq!(
            linux_window(os(""), os(":0"), os("1"), None),
            DisplayServer::X11
        );
        assert_eq!(linux_window(os(""), None, None, None), DisplayServer::None);
        assert_eq!(linux_window(None, None, os("1"), None), DisplayServer::None);
    }
}
