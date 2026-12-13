//! Linux implementation of the push-to-talk hotkey: the GlobalShortcuts
//! portal first (works on Wayland and X11 sessions alike), an X11 key grab
//! as the fallback when the portal is unavailable or rejects the session.

use std::time::Duration;

use gentle_core::hotkey::HotkeyEvent;

/// Stable shortcut id: the portal keeps it across rebinding, so the
/// compositor's settings UI edits our shortcut instead of forking it.
const SHORTCUT_ID: &str = "nova-talk";
/// Trigger in the XDG shortcuts spec format: `LOGO` is xkbcommon's name
/// for the Super key, `z` the key from `xkbcommon-keysyms.h`.
const TRIGGER: &str = "LOGO+z";
/// The app id the portal files our shortcuts and permissions under: the
/// installed desktop entry's name without `.desktop`. The portal appends the
/// suffix and looks the entry up, refusing an id it cannot find (`Could not
/// register app ID: App info not found for '<id>'`). Both places that install
/// the launcher here ship `nova.desktop` (`packaging/linux/` and
/// `platform::desktop_entry`), so the id is plain `nova` — the same shape the
/// portal derives for a host app it detects from a systemd unit, and the
/// reason it is not reverse-DNS. Changing it forks every user's shortcut.
const APP_ID: &str = "nova";
/// The installed desktop entry [`APP_ID`] has to resolve to.
const APP_ID_ENTRY: &str = "nova.desktop";

pub(super) fn listen(cap: Duration, mut on_event: impl FnMut(HotkeyEvent) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("nova-hotkey".into())
        .spawn(move || {
            if let Err(err) = portal::run(cap, &mut on_event) {
                eprintln!(
                    "nova: global-shortcuts portal unavailable: {err}; trying an X11 grab{}",
                    x11_fallback_note()
                );
                if let Err(err) = x11::run(cap, &mut on_event) {
                    eprintln!("nova: push-to-talk hotkey unavailable: {err}");
                }
            }
        });
    if let Err(err) = spawned {
        eprintln!("nova: could not start the hotkey thread: {err}");
    }
}

/// An X11 grab only sees keys while an X11 window has focus, so on a Wayland
/// session the fallback is worth nothing while Wayland-native windows are
/// focused: say that instead of looking alive.
fn x11_fallback_note() -> &'static str {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        " (an X11 grab only receives keys while an X11 window has focus)"
    } else {
        ""
    }
}

/// `org.freedesktop.portal.GlobalShortcuts`: `Activated` is the press,
/// `Deactivated` the release, and the timer enforces the recording cap.
mod portal {
    use std::collections::HashMap;
    use std::fmt::Display;
    use std::time::{Duration, Instant};

    use ashpd::desktop::CreateSessionOptions;
    use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
    use futures_lite::{StreamExt, future};
    use gentle_core::hotkey::HotkeyEvent;

    use super::{APP_ID, APP_ID_ENTRY, SHORTCUT_ID, TRIGGER};

    pub(super) fn run(cap: Duration, on_event: &mut impl FnMut(HotkeyEvent)) -> Result<(), String> {
        future::block_on(events(cap, on_event))
    }

    /// Associate this connection with [`APP_ID`], through a raw D-Bus proxy
    /// because `ashpd::AppID` only accepts reverse-DNS ids while the portal's
    /// own rule is wider (the id must name an installed desktop entry).
    /// Without this, xdg-desktop-portal ≥ 1.21 answers every portal call from
    /// a host app with `NotAllowed — An app id is required`.
    async fn register(connection: &zbus::Connection) -> Result<(), String> {
        // A sandboxed app already has an id, and the portal rejects a
        // registration attempt from one.
        if ashpd::is_sandboxed() {
            return Ok(());
        }
        let registry = zbus::Proxy::new(
            connection,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.host.portal.Registry",
        )
        .await
        .map_err(register_error)?;
        registry
            .call_method(
                "Register",
                &(APP_ID, HashMap::<String, zbus::zvariant::Value>::new()),
            )
            .await
            .map(|_| ())
            .map_err(register_error)
    }

    /// The portal's own words plus the identity it needed: discarding this
    /// error left only a vague `NotAllowed` in its place.
    pub(super) fn register_error(err: impl Display) -> String {
        format!(
            "could not register app id \"{APP_ID}\" with the portal ({err}); it has to match an \
             installed desktop entry, {APP_ID_ENTRY} (packaging/linux/{APP_ID_ENTRY}, installed \
             to the applications directory of your data dir)"
        )
    }

    pub(super) fn bind_error(err: impl Display) -> String {
        format!("BindShortcuts for \"{SHORTCUT_ID}\" ({TRIGGER}) failed ({err})")
    }

    async fn events(cap: Duration, on_event: &mut impl FnMut(HotkeyEvent)) -> Result<(), String> {
        // A dedicated connection instead of ashpd's process-wide one: another
        // portal user in the process may already have associated that one
        // with an empty app id, and the portal registers a connection only
        // once, before its first portal call.
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| format!("no session bus ({err})"))?;
        register(&connection).await?;
        let portal = GlobalShortcuts::with_connection(connection)
            .await
            .map_err(|err| format!("org.freedesktop.portal.GlobalShortcuts is missing ({err})"))?;
        let session = portal
            .create_session(CreateSessionOptions::default())
            .await
            .map_err(|err| format!("CreateSession as app id \"{APP_ID}\" ({err})"))?;
        let shortcut =
            NewShortcut::new(SHORTCUT_ID, "Nova push-to-talk").preferred_trigger(TRIGGER);
        let request = portal
            .bind_shortcuts(&session, &[shortcut], None, BindShortcutsOptions::default())
            .await
            .map_err(bind_error)?;
        request.response().map_err(bind_error)?;
        let mut activated = portal
            .receive_activated()
            .await
            .map_err(|err| err.to_string())?;
        let mut deactivated = portal
            .receive_deactivated()
            .await
            .map_err(|err| err.to_string())?;

        // The cap timer is armed by a press and disarmed by a release (or
        // by its own firing), so a held key cannot record past the limit.
        let mut deadline: Option<Instant> = None;
        loop {
            let event = future::or(
                future::or(
                    async {
                        loop {
                            match activated.next().await {
                                Some(shortcut) if shortcut.shortcut_id() == SHORTCUT_ID => {
                                    break Some(HotkeyEvent::Pressed);
                                }
                                Some(_) => continue,
                                None => break None,
                            }
                        }
                    },
                    async {
                        loop {
                            match deactivated.next().await {
                                Some(shortcut) if shortcut.shortcut_id() == SHORTCUT_ID => {
                                    break Some(HotkeyEvent::Released);
                                }
                                Some(_) => continue,
                                None => break None,
                            }
                        }
                    },
                ),
                async {
                    match deadline {
                        Some(at) => {
                            async_io::Timer::at(at).await;
                            Some(HotkeyEvent::Timeout)
                        }
                        None => future::pending().await,
                    }
                },
            )
            .await;
            let Some(event) = event else {
                return Err("the portal stopped sending shortcut events".to_owned());
            };
            match event {
                HotkeyEvent::Pressed if deadline.is_none() => {
                    deadline = Some(Instant::now() + cap);
                }
                HotkeyEvent::Released | HotkeyEvent::Timeout => deadline = None,
                _ => {}
            }
            on_event(event);
        }
    }
}

/// X11 fallback: `XGrabKey` on the root window. Wayland compositors route
/// the grabbed key to XWayland, so this also works in a Wayland session
/// when the window runs on XWayland (Nova's Linux default).
mod x11 {
    use std::time::{Duration, Instant};

    use gentle_core::hotkey::{HotkeyEvent, X11_REPEAT_WINDOW, X11Decision, X11Key, x11_decision};
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, Keycode, ModMask};
    use x11rb::rust_connection::RustConnection;

    /// `XKB_KEY_z` from xkbcommon-keysyms.h (lowercase name by upstream
    /// convention: the keysym itself is the lowercase z).
    #[allow(non_upper_case_globals)]
    const XKB_KEY_z: u32 = 0x007a;
    /// `XKB_KEY_Super_L` / `XKB_KEY_Super_R`.
    const XKB_KEY_SUPER_L: u32 = 0xffeb;
    const XKB_KEY_SUPER_R: u32 = 0xffec;

    pub(super) fn run(cap: Duration, on_event: &mut impl FnMut(HotkeyEvent)) -> Result<(), String> {
        let (conn, screen_num) = x11rb::connect(None).map_err(|err| err.to_string())?;
        let setup = conn.setup();
        let root = setup
            .roots
            .get(screen_num)
            .ok_or_else(|| "no X11 screen".to_owned())?
            .root;
        let min = setup.min_keycode;
        let max = setup.max_keycode;
        let mapping = conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?;
        let per_keycode = mapping.keysyms_per_keycode as usize;
        let keysyms = |keycode: Keycode| -> Vec<u32> {
            let start = usize::from(keycode.wrapping_sub(min)) * per_keycode;
            mapping
                .keysyms
                .get(start..start + per_keycode)
                .map(<[u32]>::to_vec)
                .unwrap_or_default()
        };

        // The keycode of the physical Z key and the modifier bit for Super,
        // both derived from the live keymap so non-US layouts keep working.
        let z_keycode = (min..=max)
            .find(|&keycode| keysyms(keycode).contains(&XKB_KEY_z))
            .ok_or_else(|| "no keycode produces Z".to_owned())?;
        let modifiers = conn
            .get_modifier_mapping()
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?;
        let super_bit = modifiers
            .keycodes
            .chunks(modifiers.keycodes.len() / 8)
            .position(|keycodes| {
                keycodes.iter().any(|&keycode| {
                    let syms = keysyms(keycode);
                    syms.contains(&XKB_KEY_SUPER_L) || syms.contains(&XKB_KEY_SUPER_R)
                })
            })
            .ok_or_else(|| "the keymap has no Super modifier".to_owned())?;
        let mask = ModMask::from(1u16 << super_bit);

        conn.grab_key(
            false,
            root,
            mask,
            z_keycode,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        )
        .map_err(|err| err.to_string())?
        .check()
        .map_err(|err| format!("SUPER+Z is already grabbed ({err})"))?;
        conn.flush().map_err(|err| err.to_string())?;

        let mut deadline: Option<Instant> = None;
        let mut queued: Option<Event> = None;
        loop {
            if let Some(at) = deadline
                && Instant::now() >= at
            {
                deadline = None;
                on_event(HotkeyEvent::Timeout);
            }
            let event = match queued.take() {
                Some(event) => Some(event),
                None => {
                    if let Some(at) = deadline {
                        let remaining = at.saturating_duration_since(Instant::now());
                        std::thread::sleep(Duration::from_millis(50).min(remaining));
                    }
                    conn.poll_for_event().map_err(|err| err.to_string())?
                }
            };
            let Some(event) = event else { continue };
            match event {
                Event::KeyPress(press) if press.detail == z_keycode => {
                    // One trigger per press: a press while the cap timer is
                    // armed is auto-repeat or a second physical press.
                    if deadline.is_none() {
                        deadline = Some(Instant::now() + cap);
                        on_event(HotkeyEvent::Pressed);
                    }
                }
                Event::KeyRelease(release) if release.detail == z_keycode => {
                    // X reports auto-repeat as this release plus a press of the
                    // same keycode right behind it, so look for that press. The
                    // peek only feeds the decision: it never reports an event
                    // on its own.
                    let peeked = peek_within(&conn, X11_REPEAT_WINDOW)?;
                    let decision = x11_decision(
                        u32::from(z_keycode),
                        X11Key::Release {
                            keycode: u32::from(release.detail),
                        },
                        peeked.as_ref().and_then(x11_key),
                    );
                    // A repeat pair is dropped whole: the key is still held, so
                    // the recording neither stops nor restarts. Anything else
                    // is the key really coming up.
                    if decision != X11Decision::Repeat {
                        // Whatever the peek took out of the queue still has to
                        // be delivered.
                        queued = peeked;
                        deadline = None;
                        on_event(HotkeyEvent::Released);
                    }
                }
                _ => {}
            }
        }
    }

    /// The repeat filter's view of one X event: only the grabbed key's own two
    /// events matter, everything else is a keep-and-ignore event.
    fn x11_key(event: &Event) -> Option<X11Key> {
        match event {
            Event::KeyPress(press) => Some(X11Key::Press {
                keycode: u32::from(press.detail),
            }),
            Event::KeyRelease(release) => Some(X11Key::Release {
                keycode: u32::from(release.detail),
            }),
            _ => None,
        }
    }

    /// The next queued event, waiting at most `window` for it to arrive (used to
    /// tell an auto-repeat pair from a real release).
    fn peek_within(conn: &RustConnection, window: Duration) -> Result<Option<Event>, String> {
        let expires = Instant::now() + window;
        loop {
            if let Some(event) = conn.poll_for_event().map_err(|err| err.to_string())? {
                return Ok(Some(event));
            }
            if Instant::now() >= expires {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{APP_ID, APP_ID_ENTRY, SHORTCUT_ID, TRIGGER, portal};

    /// The portal appends `.desktop` to the id and looks that entry up, so the
    /// pair has to stay in step — and in step with what both installers ship.
    #[test]
    fn the_app_id_is_the_installed_desktop_entry() {
        assert_eq!(APP_ID, "nova");
        assert_eq!(APP_ID_ENTRY, format!("{APP_ID}.desktop"));
    }

    /// The portal keys every stored shortcut by these two: changing them
    /// silently forks the user's binding.
    #[test]
    fn the_shortcut_identity_is_stable() {
        assert_eq!(SHORTCUT_ID, "nova-talk");
        assert_eq!(TRIGGER, "LOGO+z");
    }

    /// A rejected registration must name the id and the entry the portal
    /// wanted, instead of collapsing into the bare `NotAllowed` that the
    /// portal answers afterwards for every call.
    #[test]
    fn a_rejected_registration_names_the_identity_it_needed() {
        let message = portal::register_error("App info not found for 'nova'");
        assert!(message.contains("\"nova\""), "{message}");
        assert!(message.contains("nova.desktop"), "{message}");
        assert!(
            message.contains("App info not found for 'nova'"),
            "{message}"
        );
    }

    #[test]
    fn a_failed_bind_names_the_shortcut_and_its_trigger() {
        let message = portal::bind_error("Portal request didn't succeed with no information");
        assert!(message.contains("\"nova-talk\""), "{message}");
        assert!(message.contains("LOGO+z"), "{message}");
        assert!(message.contains("didn't succeed"), "{message}");
    }
}
