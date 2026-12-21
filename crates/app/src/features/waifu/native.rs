//! The in-window Live2D character (S19/T14): the studio's character-only view
//! embedded in the app window with the browser's web view, pointed at the dev
//! server `setup::live2d` launches and tracks. The 2D frames stay as the
//! fallback when the studio, its toggle or its bridge is unavailable.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gentle_core::live2d::{
    CharacterSource, LIVE2D_CHARACTER_SETTINGS_KEY, NATIVE_CHARACTER_SETTINGS_KEY,
    character_source, dev_server_state_path, encode_live2d_character,
    encode_native_character_enabled, live2d_character, parse_native_character_enabled,
};
use gpui_kit::*;

use crate::features::browser::WebSurface;
use crate::shared::themes;

/// How often the background check asks whether the studio bridge answers.
const PROBE_INTERVAL: Duration = Duration::from_secs(3);

/// The in-window character's state, shared by every view that draws it.
pub(super) struct NativeCharacter {
    /// What the character shows now.
    pub(super) source: CharacterSource,
    /// The embedded studio canvas, while the studio answers.
    pub(super) surface: Option<Entity<WebSurface>>,
    /// The URL the embedded surface was built for.
    pub(super) surface_url: Option<String>,
    /// A screen, dialog or card covers the window: the native view conceals.
    covered: bool,
}

impl Global for NativeCharacter {}

/// Creates the global once, before any view draws the character.
pub(super) fn ensure_global(cx: &mut App) {
    if cx.try_global::<NativeCharacter>().is_none() {
        cx.set_global(NativeCharacter {
            source: CharacterSource::Frames,
            surface: None,
            surface_url: None,
            covered: false,
        });
    }
    if cx.try_global::<super::CharacterRequests>().is_none() {
        cx.set_global(super::CharacterRequests::default());
    }
}

/// Whether the user wants the studio's canvas inside the app window: the saved
/// toggle, else on when the studio is installed.
pub(super) fn enabled(studio_installed: bool) -> bool {
    let settings = super::settings_json();
    parse_native_character_enabled(settings.as_deref().unwrap_or_default(), studio_installed)
}

/// Saves the native-character toggle in the app's own settings file.
pub(super) fn set_enabled(enabled: bool) -> std::io::Result<()> {
    let path = themes::store_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "this system has no app data folder",
        )
    })?;
    themes::write_key(
        &path,
        NATIVE_CHARACTER_SETTINGS_KEY,
        encode_native_character_enabled(enabled),
    )
}

/// Runs before the studio page's own scripts: defines the wallpaper hook the
/// app calls and reports the page's ready state and right-clicks over
/// `window.ipc` (installed by `browser::relay`).
const CHARACTER_SCRIPT: &str = r#"
(function () {
  window.__novaSetWallpaper = function (url) {
    var root = document.documentElement;
    if (url) {
      var safe = String(url).replace(/["\\]/g, "\\$&");
      root.style.setProperty(
        "background",
        'url("' + safe + '") center / cover no-repeat',
        "important"
      );
    } else {
      root.style.removeProperty("background");
    }
  };
  function post(message) {
    if (window.ipc && window.ipc.postMessage) {
      window.ipc.postMessage(message);
    }
  }
  addEventListener("contextmenu", function (event) {
    event.preventDefault();
    post("nova:character:menu:" + event.clientX + "," + event.clientY);
  });
  function ready() {
    post("nova:character:ready");
  }
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", ready, { once: true });
  } else {
    ready();
  }
})();
"#;

/// The message the page posts once its DOM is ready.
const READY_MESSAGE: &str = "nova:character:ready";
/// The prefix of the message the page posts on a right-click.
const MENU_PREFIX: &str = "nova:character:menu:";

/// What the embedded character page tells Nova.
#[derive(Debug, PartialEq)]
enum CharacterMessage {
    Ready,
    Menu { x: f32, y: f32 },
}

/// Parses one `window.ipc.postMessage` body from the character page; unknown or
/// empty bodies are ignored.
fn parse_message(body: &str) -> Option<CharacterMessage> {
    if body == READY_MESSAGE {
        return Some(CharacterMessage::Ready);
    }
    let rest = body.strip_prefix(MENU_PREFIX)?;
    let (x, y) = rest.split_once(',')?;
    let x: f32 = x.trim().parse().ok()?;
    let y: f32 = y.trim().parse().ok()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some(CharacterMessage::Menu { x, y })
}

/// Applies a parsed request to the global and repaints every window.
fn apply_message(message: CharacterMessage, cx: &mut App) {
    let requests = cx.default_global::<super::CharacterRequests>();
    match message {
        CharacterMessage::Ready => requests.ready = true,
        CharacterMessage::Menu { x, y } => {
            requests.menu = Some(point(px(x), px(y)));
        }
    }
    cx.refresh_windows();
}

/// The persisted dev server state text in `data_dir`, when it exists and reads.
fn state_text_in(data_dir: &Path) -> Option<String> {
    std::fs::read_to_string(dev_server_state_path(data_dir)).ok()
}

/// Blocking: asks the machine what the character should show right now.
fn source_now() -> CharacterSource {
    let status = crate::features::setup::live2d::status();
    let state_text = crate::shared::data_dir::app().and_then(|dir| state_text_in(&dir));
    let character = live2d_character(super::settings_json().as_deref());
    character_source(
        super::settings_json().as_deref(),
        status.studio_ready,
        status.bridge.is_some(),
        state_text.as_deref(),
        &character,
    )
}

/// The persisted character id (or [`gentle_core::live2d::CHARACTER_ID`] when
/// none is saved).
pub(super) fn persisted_character() -> String {
    live2d_character(super::settings_json().as_deref())
}

/// Saves the chosen Live2D character id in the app's own settings file.
pub(super) fn set_character(character: &str) -> std::io::Result<()> {
    let path = themes::store_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "this system has no app data folder",
        )
    })?;
    themes::write_key(
        &path,
        LIVE2D_CHARACTER_SETTINGS_KEY,
        encode_live2d_character(character),
    )
}

/// Sets up the global and, off `cfg(test)`, the background probe that keeps
/// the character in step with the studio bridge. Runs once per app process.
pub(super) fn start(cx: &mut App) {
    ensure_global(cx);
    if cfg!(test) {
        return;
    }
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            let source = cx.background_executor().spawn(async { source_now() }).await;
            let changed = cx.update(|cx| apply_source(source, cx));
            if changed {
                cx.update(|cx| cx.refresh_windows());
            }
            cx.background_executor().timer(PROBE_INTERVAL).await;
        }
    })
    .detach();
}

/// Applies a probed source to the global, building or dropping the embedded
/// studio surface when the source or its URL changes; whether anything
/// changed for the views to redraw.
pub(super) fn apply_source(source: CharacterSource, cx: &mut App) -> bool {
    ensure_global(cx);
    let desired = match &source {
        CharacterSource::Studio(url) => Some(url.clone()),
        CharacterSource::Frames => None,
    };
    let (changed, rebuild, covered) = {
        let native = cx.global::<NativeCharacter>();
        let rebuild =
            native.surface_url != desired || (desired.is_some() && native.surface.is_none());
        (native.source != source || rebuild, rebuild, native.covered)
    };
    if !changed {
        return false;
    }
    if rebuild {
        let (surface, received) = match &desired {
            Some(url) => {
                let (messages, received) = async_channel::bounded::<String>(16);
                let surface = cx.new(|_| {
                    let mut surface =
                        WebSurface::new(url.clone(), Some(CHARACTER_SCRIPT.to_string()));
                    surface.relay_messages(messages);
                    surface
                });
                if covered {
                    surface.update(cx, |surface, cx| surface.set_covered(true, cx));
                }
                (Some(surface), Some(received))
            }
            None => (None, None),
        };
        if let Some(received) = received {
            cx.spawn(async move |cx| {
                // Ends when the surface (and with it every sender) is dropped.
                while let Ok(body) = received.recv().await {
                    let Some(message) = parse_message(&body) else {
                        continue;
                    };
                    cx.update(|cx| apply_message(message, cx));
                }
            })
            .detach();
        }
        {
            let native = cx.global_mut::<NativeCharacter>();
            native.surface_url = desired;
            native.surface = surface;
        }
        *cx.default_global::<super::CharacterRequests>() = super::CharacterRequests::default();
    }
    cx.global_mut::<NativeCharacter>().source = source;
    true
}

/// A screen, dialog or card covers the window: the embedded studio canvas is
/// a native view above GPUI, so it conceals itself while covered.
pub(super) fn set_covered(covered: bool, cx: &mut App) {
    let Some(native) = cx.try_global::<NativeCharacter>() else {
        return;
    };
    if native.covered == covered {
        return;
    }
    let surface = {
        let native = cx.global_mut::<NativeCharacter>();
        native.covered = covered;
        native.surface.clone()
    };
    if let Some(surface) = surface {
        surface.update(cx, |surface, cx| surface.set_covered(covered, cx));
    }
}

#[cfg(test)]
mod tests {
    use gentle_core::live2d::CharacterSource;
    use gpui_kit::TestAppContext;

    use super::{
        CharacterMessage, NativeCharacter, apply_source, dev_server_state_path, ensure_global,
        parse_message, set_covered, state_text_in,
    };

    #[test]
    fn page_messages_parse_into_character_requests() {
        assert_eq!(
            parse_message("nova:character:ready"),
            Some(CharacterMessage::Ready)
        );
        assert_eq!(
            parse_message("nova:character:menu:320,180"),
            Some(CharacterMessage::Menu { x: 320.0, y: 180.0 }),
            "the page posts integer page coordinates"
        );
        assert_eq!(
            parse_message("nova:character:menu:12.5,-34.25"),
            Some(CharacterMessage::Menu { x: 12.5, y: -34.25 }),
            "coordinates parse as f32"
        );
        for body in [
            "",
            "gentle:escape",
            "nova:character:unknown",
            "nova:character:menu:",
            "nova:character:menu:12",
            "nova:character:menu:abc,4",
            "nova:character:menu:12,",
            "nova:character:menu:12,4,5",
            "nova:character:menu:NaN,4",
            "nova:character:menu:inf,4",
        ] {
            assert_eq!(parse_message(body), None, "{body:?} is ignored");
        }
    }

    const PINNED_URL: &str = "http://127.0.0.1:5173/?mode=pet&character=seria&bg=cozy";

    #[test]
    fn the_persisted_dev_server_state_in_the_data_dir_drives_the_embedded_url() {
        let tmp = tempfile::tempdir().expect("temp dir");
        assert_eq!(state_text_in(tmp.path()), None);
        assert_eq!(
            gentle_core::live2d::character_source(None, true, true, None, "seria"),
            CharacterSource::Studio(PINNED_URL.to_string()),
            "without a persisted state file the studio answers on its pinned port"
        );

        std::fs::write(
            dev_server_state_path(tmp.path()),
            r#"{"pid":4242,"port":5181}"#,
        )
        .expect("state written");
        let text = state_text_in(tmp.path());
        assert_eq!(
            gentle_core::live2d::character_source(Some("{}"), true, true, text.as_deref(), "seria"),
            CharacterSource::Studio(
                "http://127.0.0.1:5181/?mode=pet&character=seria&bg=cozy".to_string()
            ),
            "the state file the app persists names the port the studio serves on"
        );

        std::fs::write(dev_server_state_path(tmp.path()), "not json").expect("garbage written");
        let text = state_text_in(tmp.path());
        assert_eq!(
            gentle_core::live2d::character_source(Some("{}"), true, true, text.as_deref(), "seria"),
            CharacterSource::Studio(PINNED_URL.to_string()),
            "an unreadable state file falls back to the pinned port"
        );
    }

    #[gpui::test]
    fn the_embedded_surface_follows_the_studio_source_and_hides_while_covered(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            ensure_global(cx);
            assert!(
                !apply_source(CharacterSource::Frames, cx),
                "starting on the 2D frames changes nothing"
            );
            assert!(cx.global::<NativeCharacter>().surface.is_none());

            assert!(apply_source(
                CharacterSource::Studio(PINNED_URL.to_string()),
                cx
            ));
            let surface = cx
                .global::<NativeCharacter>()
                .surface
                .clone()
                .expect("the studio canvas is embedded");
            assert!(
                !apply_source(CharacterSource::Studio(PINNED_URL.to_string()), cx),
                "the same studio page does not rebuild the surface"
            );

            set_covered(true, cx);
            assert!(surface.read(cx).is_covered());
            set_covered(false, cx);
            assert!(!surface.read(cx).is_covered());

            let moved = "http://127.0.0.1:5181/?mode=pet&character=seria&bg=cozy";
            assert!(apply_source(CharacterSource::Studio(moved.to_string()), cx));
            let moved_surface = cx
                .global::<NativeCharacter>()
                .surface
                .clone()
                .expect("a surface for the new port");
            assert_ne!(
                moved_surface.entity_id(),
                surface.entity_id(),
                "the embedded page follows the studio's port"
            );

            assert!(apply_source(CharacterSource::Frames, cx));
            assert!(
                cx.global::<NativeCharacter>().surface.is_none(),
                "an offline studio falls back to the 2D frames"
            );
        });
    }

    #[gpui::test]
    fn a_surface_built_while_a_screen_covers_the_window_stays_hidden(cx: &mut TestAppContext) {
        cx.update(|cx| {
            ensure_global(cx);
            set_covered(true, cx);
            assert!(apply_source(
                CharacterSource::Studio(PINNED_URL.to_string()),
                cx
            ));
            let surface = cx
                .global::<NativeCharacter>()
                .surface
                .clone()
                .expect("the studio canvas is embedded");
            assert!(
                surface.read(cx).is_covered(),
                "a screen already over the window hides the canvas it builds"
            );
            set_covered(false, cx);
            assert!(!surface.read(cx).is_covered());
        });
    }
}
