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

pub(super) fn listen(cap: Duration, mut on_event: impl FnMut(HotkeyEvent) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("nova-hotkey".into())
        .spawn(move || {
            if let Err(err) = portal::run(cap, &mut on_event) {
                eprintln!("nova: global-shortcuts portal unavailable ({err}); trying an X11 grab");
                if let Err(err) = x11::run(cap, &mut on_event) {
                    eprintln!("nova: push-to-talk hotkey unavailable: {err}");
                }
            }
        });
    if let Err(err) = spawned {
        eprintln!("nova: could not start the hotkey thread: {err}");
    }
}

/// `org.freedesktop.portal.GlobalShortcuts`: `Activated` is the press,
/// `Deactivated` the release, and the timer enforces the recording cap.
mod portal {
    use std::time::{Duration, Instant};

    use ashpd::desktop::CreateSessionOptions;
    use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
    use futures_lite::{StreamExt, future};
    use gentle_core::hotkey::HotkeyEvent;

    use super::{SHORTCUT_ID, TRIGGER};

    /// The desktop entry id: the portal appends `.desktop` and looks up
    /// that entry to know who binds, so this must be the installed entry's
    /// name without the suffix (packaging installs the Nova entry).
    const APP_ID: &str = "dev.nova.app";

    pub(super) fn run(cap: Duration, on_event: &mut impl FnMut(HotkeyEvent)) -> Result<(), String> {
        future::block_on(events(cap, on_event))
    }

    async fn events(cap: Duration, on_event: &mut impl FnMut(HotkeyEvent)) -> Result<(), String> {
        // xdg-desktop-portal ≥ 1.21 refuses CreateSession from a host
        // (non-sandboxed) app with no app id: `NotAllowed — An app id is
        // required`. Register ours on a dedicated connection: the
        // process-wide shared one may already be associated (auto-detected
        // with an empty id by other portal users), and the portal refuses
        // to re-register it. Best effort — an older portal resolves the id
        // from the process instead, and a sandboxed app is a no-op. A real
        // failure still surfaces below as a portal-unavailable error.
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| err.to_string())?;
        if let Ok(app_id) = ashpd::AppID::try_from(APP_ID) {
            let _ = ashpd::register_host_app_with_connection(connection.clone(), app_id).await;
        }
        let portal = GlobalShortcuts::with_connection(connection)
            .await
            .map_err(|err| err.to_string())?;
        let session = portal
            .create_session(CreateSessionOptions::default())
            .await
            .map_err(|err| err.to_string())?;
        let shortcut =
            NewShortcut::new(SHORTCUT_ID, "Nova push-to-talk").preferred_trigger(TRIGGER);
        let request = portal
            .bind_shortcuts(&session, &[shortcut], None, BindShortcutsOptions::default())
            .await
            .map_err(|err| err.to_string())?;
        request.response().map_err(|err| err.to_string())?;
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

    use gentle_core::hotkey::HotkeyEvent;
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
                    // Auto-repeat is off by default: a held key produces
                    // Release/Press pairs with the same timestamp. Drop the
                    // pair, so a hold stays one press.
                    match peek_within(&conn, Duration::from_millis(5))? {
                        Some(Event::KeyPress(press))
                            if press.detail == z_keycode && press.time == release.time => {}
                        other => {
                            queued = other;
                            deadline = None;
                            on_event(HotkeyEvent::Released);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// The next queued event, waiting at most `window` for it to arrive
    /// (used to tell an auto-repeat pair from a real release).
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
