//! System-wide hotkey registration (T5/S4): the app itself registers the
//! push-to-talk hotkey, so it works while Nova is not focused.
//!
//! On Linux the primary route is the `org.freedesktop.portal.GlobalShortcuts`
//! portal — the key-grab API a Wayland compositor exposes — and an X11 key
//! grab is the fallback when the portal is unavailable. Other platforms are
//! not implemented in T5.

use std::time::Duration;

use gentle_core::hotkey::HotkeyEvent;

#[cfg(target_os = "linux")]
mod linux;

/// Register the push-to-talk hotkey and invoke `on_event` for every press,
/// release and recording timeout from a dedicated thread. `cap` is the
/// recording limit: holding the key past it emits [`HotkeyEvent::Timeout`].
pub fn listen(cap: Duration, on_event: impl FnMut(HotkeyEvent) + Send + 'static) {
    #[cfg(target_os = "linux")]
    linux::listen(cap, on_event);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (cap, on_event);
    }
}
