//! The display server the window uses on Linux: the native Wayland one under
//! a Wayland session, where the desktop overlay (a layer surface) and the
//! compositor's own scaling live. `GENTLE_SHELL_GPUI_WAYLAND=0` (or `false`)
//! puts it back on X11, through XWayland under a Wayland session, so the
//! in-app browser can embed WebKitGTK as a child window (Wayland has none);
//! WSLg gets the native window like any other Wayland session
//! (`gentle_core::display_server::linux_window`). Only GPUI is told: the
//! process keeps `WAYLAND_DISPLAY`, so terminals and agents still run
//! Wayland programs natively.

use gentle_core::display_server::DisplayServer;

/// The display server the window connects to (Linux; elsewhere `None`).
pub fn window() -> DisplayServer {
    if !cfg!(target_os = "linux") {
        return DisplayServer::None;
    }
    gentle_core::display_server::linux_window(
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        std::env::var_os("DISPLAY").as_deref(),
        std::env::var_os(gentle_core::display_server::NATIVE_WAYLAND_ENV).as_deref(),
        std::env::var_os("WSL_DISTRO_NAME").as_deref(),
    )
}

/// The windowing GPUI starts in when it isn't the one it would pick itself:
/// X11 under a Wayland session, which now only happens where the session's
/// variables asked for it (`GENTLE_SHELL_GPUI_WAYLAND=0`, the in-app browser's
/// opt-out). Programs GPUI launches for the app (a URL's browser, `xdg-open`)
/// get this environment, so they start on XWayland with the window unless they
/// are already running.
#[cfg(target_os = "linux")]
pub fn windowing() -> Option<gpui_kit::WindowingRequest> {
    let detected = gpui_kit::GraphicalEnvironment::detect();
    let on_wayland = detected
        .wayland_display
        .as_ref()
        .is_some_and(|display| !display.is_empty());
    (on_wayland && window() == DisplayServer::X11).then_some(gpui_kit::WindowingRequest::Windowed(
        gpui_kit::GraphicalEnvironment {
            wayland_display: None,
            ..detected
        },
    ))
}
