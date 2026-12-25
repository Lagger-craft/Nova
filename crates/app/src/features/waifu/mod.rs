//! The waifu overlay (S3/T6): one small, frameless, click-through surface
//! showing the four idle/talk/blink frames from `<data dir>/waifu/`.
//!
//! On a Wayland compositor it is a wlr-layer-shell surface on the `overlay`
//! layer (S7/T5), which the compositor draws on every workspace of its output,
//! so the companion stays on the desktop instead of in one workspace. Every
//! other session gets the floating, click-through toplevel it had before.
//!
//! It also moves out of a fullscreen window's way (S6/T4): while the focused
//! workspace shows one, the layer surface is recreated on `HDMI-A-1`, and it
//! comes back to the output the pointer is on when the window stops being
//! fullscreen. niri's IPC supplies the windows and outputs, XWayland supplies
//! the pointer (see [`poll_placement`]).
//!
//! Animation and state transitions come from `gentle_core::waifu`; this
//! module only owns the surface, the images and the bridge from the hotkey
//! thread into GPUI. T7 can publish speech through [`set_speaking`].

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gentle_core::display_server::DisplayServer;
use gentle_core::live2d::CharacterSource;
use gentle_core::waifu::{
    BlinkScheduler, DEFAULT_MOUTH_INTERVAL_MS, Frame, SpeechEnvelope, WaifuEvent, WaifuState,
    frame as pick_frame, mouth_open, mouth_open_from_envelope,
};
#[cfg(target_os = "linux")]
use gentle_core::waifu::{
    OverlayPlacement, PlacementPoll, has_fullscreen_window, overlay_bounds, primary_display_index,
};
// `layer_shell` exists only in GPUI's Linux platform build (the wayland
// feature comes on by default there); macOS and Windows never see it, so
// every use of the types is gated behind Linux, and the non-Linux stub
// keeps the shared callers meaningful.
#[cfg(target_os = "linux")]
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::*;

use crate::features::browser::WebSurface;
use crate::shared::{themes, ui};

pub mod install;
mod native;
mod setting;

use setting::{
    OPEN_ON_START_KEY, SETTINGS_KEY, encode_open_on_start, encode_shown, parse_open_on_start,
    parse_shown,
};

const WIDTH: f32 = 260.;
/// 260 × 1364/934 ≈ 380, the art's portrait ratio.
const HEIGHT: f32 = 380.;
/// The layer-shell namespace, so niri layer-rules can target this surface
/// without touching any other (S7/T4). Linux-only with the surface itself.
#[cfg(target_os = "linux")]
const LAYER_NAMESPACE: &str = "nova-waifu";
const BLINK_PERIOD_MS: u64 = 4_200;
const BLINK_FIRST_MS: u64 = 3_000;
const BLINK_DURATION_MS: u64 = 120;
const FRAME_DELAY: Duration = Duration::from_millis(33);

/// Events from any thread are queued here and applied on the GPUI thread.
static EVENTS: OnceLock<async_channel::Sender<WaifuEvent>> = OnceLock::new();
/// Every overlay surface alive: there is one, except while the layer surface
/// is being recreated on another output (S6/T4), when the new handle joins
/// before the old one closes.
static SURFACES: Mutex<Vec<AnyWindowHandle>> = Mutex::new(Vec::new());

fn surfaces() -> std::sync::MutexGuard<'static, Vec<AnyWindowHandle>> {
    SURFACES.lock().unwrap_or_else(|poison| poison.into_inner())
}

struct Overlay {
    state: WaifuState,
    view: Option<WeakEntity<WaifuView>>,
    /// The view held strongly, so a surface recreated on another output keeps
    /// its frames and blink phase instead of starting over (S6/T4).
    view_entity: Option<Entity<WaifuView>>,
    /// The amplitude timeline of the speech currently playing, when T7 has
    /// one. `None` keeps T6's timer-driven mouth for plain `set_speaking`.
    envelope: Option<SpeechEnvelope>,
    speech_started_at: Option<Instant>,
    /// The layer surface and the output it was asked for (S6/T4).
    #[cfg(target_os = "linux")]
    surface: Option<Surface>,
    /// normal → dodging → normal, with its debounce (S6/T4).
    #[cfg(target_os = "linux")]
    placement: OverlayPlacement,
    /// Whether the placement watch loop already runs (S6/T4).
    #[cfg(target_os = "linux")]
    placement_watch: bool,
}

/// The one layer surface, and the output it was created on.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
struct Surface {
    handle: AnyWindowHandle,
    display: Option<DisplayId>,
}

impl Global for Overlay {}

/// Create the global once, before any event can arrive.
fn ensure_global(cx: &mut App) {
    if cx.try_global::<Overlay>().is_none() {
        cx.set_global(Overlay {
            state: WaifuState::Idle,
            view: None,
            view_entity: None,
            envelope: None,
            speech_started_at: None,
            #[cfg(target_os = "linux")]
            surface: None,
            #[cfg(target_os = "linux")]
            placement: OverlayPlacement::new(),
            #[cfg(target_os = "linux")]
            placement_watch: false,
        });
    }
}

/// Whether the studio's live Live2D canvas draws inside the app window
/// (S19/T14): the saved toggle, else on when the studio is installed.
pub fn native_character_enabled(studio_installed: bool) -> bool {
    native::enabled(studio_installed)
}

/// Saves the native-character toggle in the app's own settings file.
pub fn set_native_character_enabled(enabled: bool) -> std::io::Result<()> {
    native::set_enabled(enabled)
}

/// The persisted Live2D character id (or the default `"seria"` when none is saved).
pub fn persisted_character() -> String {
    native::persisted_character()
}

/// Saves the chosen Live2D character id in the app's own settings file.
pub fn set_character(character: &str) -> std::io::Result<()> {
    native::set_character(character)
}

/// A screen, dialog or card covers the window: the embedded studio canvas is
/// a native web view above GPUI, so it hides while covered.
pub(crate) fn set_native_covered(covered: bool, cx: &mut App) {
    native::set_covered(covered, cx);
}

/// Requests the embedded character page sent Nova: it finished loading, and
/// the right-click that should open the background menu (in page pixels).
#[derive(Clone, Debug, Default)]
pub struct CharacterRequests {
    /// The page is ready and its script listens.
    pub ready: bool,
    /// Where the page last asked for the background menu, if anywhere.
    pub menu: Option<Point<Pixels>>,
}

impl Global for CharacterRequests {}

/// The embedded studio canvas, while the character is showing the studio page.
pub fn character_surface(cx: &App) -> Option<Entity<WebSurface>> {
    let character = cx.try_global::<native::NativeCharacter>()?;
    if !matches!(character.source, CharacterSource::Studio(_)) {
        return None;
    }
    let surface = character.surface.as_ref()?;
    surface
        .read(cx)
        .failure()
        .is_none()
        .then(|| surface.clone())
}

/// Whether the user chose to show the overlay; on until settings say otherwise.
struct WaifuShown(bool);

impl Global for WaifuShown {}

/// The app's own `settings.json`, when it exists and reads.
fn settings_json() -> Option<String> {
    themes::store_path().and_then(|path| std::fs::read_to_string(path).ok())
}

/// Whether the persisted settings show the overlay (default on).
fn persisted_shown() -> bool {
    settings_json().is_none_or(|text| parse_shown(&text))
}

/// Whether Nova opens the character page when it starts (`<app data dir>/settings.json`, default on).
pub fn character_open_on_start() -> bool {
    settings_json().is_none_or(|text| parse_open_on_start(&text))
}

/// Saves the character-page-at-launch toggle in the app's own settings file.
pub fn set_character_open_on_start(enabled: bool) {
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, OPEN_ON_START_KEY, encode_open_on_start(enabled))
    {
        eprintln!("nova: could not save whether the character page opens at launch: {err}");
    }
}

/// Whether the overlay is shown now.
pub fn shown(cx: &App) -> bool {
    cx.try_global::<WaifuShown>().is_none_or(|shown| shown.0)
}

/// Idempotent: both the overlay and the hotkey can ask for the bridge.
pub fn ensure_bridge(cx: &mut App) {
    ensure_global(cx);
    if EVENTS.get().is_none() {
        let (tx, rx) = async_channel::unbounded::<WaifuEvent>();
        if EVENTS.set(tx).is_err() {
            return;
        }
        cx.spawn(async move |cx| {
            while let Ok(event) = rx.recv().await {
                cx.update(|cx| apply(event, cx));
            }
        })
        .detach();
    }
}

/// Publish an event from any thread; a dropped receiver (shutdown) is fine.
pub fn publish(event: WaifuEvent) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.try_send(event);
    }
}

/// T7's lip-sync entry point: true while speech is playing.
pub fn set_speaking(speaking: bool) {
    publish(WaifuEvent::Speaking(speaking));
}

/// T7's real amplitude timeline: frames of RMS amplitude at `frame_ms`
/// intervals, played from the moment this event lands.
pub fn set_speech_envelope(frame_ms: u64, levels: Vec<f32>) {
    publish(WaifuEvent::Envelope(SpeechEnvelope::new(frame_ms, levels)));
}

/// SUPER+Z's entry point: true from the press until the round is finalized.
pub fn set_listening(listening: bool) {
    publish(WaifuEvent::Listening(listening));
}

/// Whether a closing window is this overlay, so the main window still owns
/// the app's lifetime.
pub fn is_overlay(window: &AnyWindowHandle) -> bool {
    surfaces().contains(window)
}

fn apply(event: WaifuEvent, cx: &mut App) {
    let overlay = cx.global_mut::<Overlay>();
    match &event {
        WaifuEvent::Envelope(envelope) => {
            overlay.envelope = Some(envelope.clone());
            overlay.speech_started_at = Some(Instant::now());
        }
        // A new speech segment (or a new press) invalidates the old
        // timeline; only `Envelope` starts a fresh one.
        WaifuEvent::Speaking(_) | WaifuEvent::Listening(_) => {
            overlay.envelope = None;
            overlay.speech_started_at = None;
        }
    }
    overlay.state = overlay.state.transition(event);
    let view = cx.try_global::<Overlay>().and_then(|o| o.view.clone());
    if let Some(view) = view {
        let _ = view.update(cx, |_, cx| cx.notify());
    }
}

/// Open the one overlay surface when the setting shows it. Starting without
/// art is fine: every frame falls back to a plain coloured shape.
pub fn init(cx: &mut App) {
    install::ensure_default_art_best_effort();
    ensure_bridge(cx);
    native::start(cx);
    let show = persisted_shown();
    cx.set_global(WaifuShown(show));
    if show {
        open_overlay(cx);
    }
}

/// Show or hide the overlay and save the choice. Hiding closes the surfaces
/// that are open; showing again opens a fresh one.
pub fn set_shown(show: bool, cx: &mut App) {
    ensure_bridge(cx);
    cx.set_global(WaifuShown(show));
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, SETTINGS_KEY, encode_shown(show))
    {
        eprintln!("nova: could not save whether the waifu overlay shows: {err}");
    }
    if show {
        open_overlay(cx);
    } else {
        close_overlay(cx);
    }
}

/// Open the overlay surface when it is not already open.
fn open_overlay(cx: &mut App) {
    ensure_global(cx);
    if cx
        .try_global::<Overlay>()
        .is_some_and(|overlay| overlay.view_entity.is_some())
    {
        return;
    }
    let display = requested_display(cx);
    // `layered` only decides Linux behavior (the surface registry below);
    // other platforms have no use for it, and -D warnings would stop on it.
    #[cfg(target_os = "linux")]
    let (handle, view, layered) = match open_layer_surface(cx, display, None) {
        Ok((handle, view)) => (handle, view, true),
        Err(reason) => {
            // Loud on purpose: this session lost a desktop-level overlay, not
            // just some window. The fallback below keeps the companion
            // visible and voice working.
            eprintln!(
                "nova: waifu layer-shell unavailable ({reason}); using the floating companion window"
            );
            let (handle, view) = open_floating_window(cx);
            (handle, view, false)
        }
    };
    #[cfg(not(target_os = "linux"))]
    let (handle, view) = match open_layer_surface(cx, display, None) {
        Ok(pair) => pair,
        Err(_) => open_floating_window(cx),
    };
    // An empty input region makes every click pass through to the surface
    // below; the overlay never takes focus from the conversation. A layer
    // surface keeps receiving frames with an empty region, so this is the
    // click-through half on both paths.
    let _ = handle.update(cx, |_, window, _| window.set_input_region(Some(&[])));
    {
        let overlay = cx.global_mut::<Overlay>();
        overlay.view = Some(view.downgrade());
        overlay.view_entity = Some(view);
    }
    surfaces().push(handle);
    #[cfg(target_os = "linux")]
    if layered {
        // Only the layer surface can be moved between outputs, and only its
        // session has anything to ask (S6/T4).
        cx.global_mut::<Overlay>().surface = Some(Surface { handle, display });
        cx.global_mut::<Overlay>().placement = OverlayPlacement::new();
        start_placement_watch(cx);
    }
}

/// Close every overlay surface; the next show opens a fresh one.
fn close_overlay(cx: &mut App) {
    ensure_global(cx);
    let handles: Vec<AnyWindowHandle> = {
        let mut open = surfaces();
        std::mem::take(&mut *open)
    };
    for handle in handles {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    let overlay = cx.global_mut::<Overlay>();
    overlay.view = None;
    overlay.view_entity = None;
    #[cfg(target_os = "linux")]
    {
        overlay.surface = None;
        overlay.placement = OverlayPlacement::new();
    }
}

/// The output the layer surface opens on: the primary one, as far as this
/// session can tell (the compositor picks when it cannot).
fn requested_display(cx: &App) -> Option<DisplayId> {
    #[cfg(target_os = "linux")]
    {
        primary_display_id(cx)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        None
    }
}

/// The desktop-level overlay (S7): a wlr-layer-shell surface on the `overlay`
/// layer, anchored to the top-left corner of `display`, which the compositor
/// draws on every workspace of that output — so the companion follows the
/// user across workspace switches by construction instead of living in one
/// workspace like a toplevel. `view` recreates the surface that is already on
/// screen on another output (S6/T4), keeping the character's state.
///
/// `None` when this session cannot have one: the window is not a Wayland
/// client (macOS, Windows, or the X11 opt-out this fork documents as
/// `GENTLE_SHELL_GPUI_WAYLAND=0`) or the compositor lacks wlr-layer-shell. The
/// caller then keeps the floating companion window, so voice never depends on
/// the protocol; the reason it could not is what it says out loud.
#[cfg(target_os = "linux")]
fn open_layer_surface(
    cx: &mut App,
    display: Option<DisplayId>,
    view: Option<Entity<WaifuView>>,
) -> Result<(AnyWindowHandle, Entity<WaifuView>), String> {
    // The surface only exists where the window itself is a Wayland client.
    // Without one, `WindowKind::LayerShell` silently becomes a plain X11
    // window (verified live before S8: the surface showed up in
    // `niri msg windows` instead of `niri msg layers`), so the server is
    // checked before trying, not after.
    let server = window_display_server();
    if server != Some(DisplayServer::Wayland) {
        // Wayland is the default on a Wayland session (S8/T6), so landing
        // here with a compositor at hand means the opt-out is set: the honest
        // hint is what to unset, not what to set.
        return Err(match server {
            Some(DisplayServer::X11) if std::env::var_os("WAYLAND_DISPLAY").is_some() => {
                "X11 through GENTLE_SHELL_GPUI_WAYLAND=0, which opts out of the \
                 Wayland default: unset it for the desktop overlay"
                    .to_string()
            }
            Some(_) => "no Wayland session".to_string(),
            None => "no display server".to_string(),
        });
    }
    let options = WindowOptions {
        // A layer surface is placed by `anchor` and `margin`; only the size
        // in these bounds reaches the compositor.
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(WIDTH), px(HEIGHT)),
        ))),
        window_background: WindowBackgroundAppearance::Transparent,
        titlebar: None,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: LAYER_NAMESPACE.into(),
            layer: Layer::Overlay,
            // TOP-LEFT corner of the output, with no gap (S5(b)/L6), fixed.
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: Some((px(0.), px(0.), px(0.), px(0.))),
            // The surface never takes keyboard focus.
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        }),
        display_id: display,
        focus: false,
        show: true,
        app_id: Some("dev.nova.app.waifu".into()),
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |_, cx| {
        // The surface being recreated on another output keeps its view; a
        // fresh one starts with the art loaded.
        view.unwrap_or_else(|| cx.new(|_| WaifuView::new()))
    });
    opened.map_err(|err| err.to_string())
}

/// Non-Linux builds have no layer-shell surface to open: the caller's
/// fallback (the floating companion) is the only presentation there, and the
/// reason is the one this name would report anyway.
#[cfg(not(target_os = "linux"))]
fn open_layer_surface(
    _cx: &mut App,
    _display: Option<DisplayId>,
    _view: Option<Entity<WaifuView>>,
) -> Result<(AnyWindowHandle, Entity<WaifuView>), String> {
    Err("no Wayland session".to_string())
}

/// Today's companion window (T6/T3): one small, frameless, click-through
/// toplevel pinned to the primary output's top-left corner. It is the
/// fallback for sessions without layer-shell, and the only presentation on
/// X11, macOS and Windows.
fn open_floating_window(cx: &mut App) -> (AnyWindowHandle, Entity<WaifuView>) {
    let screen = cx
        .primary_display()
        .map(|display| display.bounds())
        .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(px(WIDTH), px(HEIGHT))));
    // `primary_display().bounds()` is the whole virtual screen (the union
    // of monitors, with dead zones above/below real outputs), so Linux asks
    // RandR for the primary OUTPUT's rect instead. Either way the overlay
    // anchors to the TOP-LEFT corner, fixed (S5(b)/L6), and never follows
    // the cursor. RandR is X11-only; other platforms anchor to the
    // virtual-screen corner.
    #[cfg(target_os = "linux")]
    let bounds = match primary_output_rect() {
        Some(rect) => {
            let (x, y, width, height) = overlay_bounds(rect, (WIDTH, HEIGHT));
            Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
        }
        None => Bounds::new(screen.origin, size(px(WIDTH), px(HEIGHT))),
    };
    #[cfg(not(target_os = "linux"))]
    let bounds = Bounds::new(screen.origin, size(px(WIDTH), px(HEIGHT)));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_background: WindowBackgroundAppearance::Transparent,
        titlebar: None,
        kind: WindowKind::PopUp,
        focus: false,
        show: true,
        app_id: Some("dev.nova.app.waifu".into()),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| WaifuView::new()))
        .expect("failed to open the waifu overlay")
}

/// The display server GPUI's window is on, the same choice the app makes in
/// `platform::display` (Linux; nowhere else). Only the Linux surface asks.
#[cfg(target_os = "linux")]
fn window_display_server() -> Option<DisplayServer> {
    #[cfg(target_os = "linux")]
    {
        Some(crate::platform::display::window())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// The primary physical output as GPUI names it, so the layer surface can ask
/// for that output (`WindowOptions::display_id`). Linux-only with the probe.
#[cfg(target_os = "linux")]
fn primary_display_id(cx: &App) -> Option<DisplayId> {
    #[cfg(target_os = "linux")]
    {
        // Reuse the T3 probe: it is the only source of "which output is the
        // primary one" this session offers (GPUI reports no primary display
        // on Wayland). Its rect then names the GPUI display by origin.
        let (x, y, _, _) = primary_output_rect()?;
        display_at(cx, (x, y))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        None
    }
}

/// The GPUI display whose origin is `(x, y)`, in layout pixels.
///
/// GPUI names displays by its own ids and never by the compositor's output
/// names, so an output is matched by where it starts: that is the one thing
/// both niri's IPC and RandR report for the same monitor (S6/T4).
#[cfg(target_os = "linux")]
fn display_at(cx: &App, (x, y): (i32, i32)) -> Option<DisplayId> {
    let displays = cx.displays();
    let rects: Vec<(i32, i32, i32, i32)> = displays.iter().map(display_rect).collect();
    let index = primary_display_index((x, y, 0, 0), &rects)?;
    Some(displays[index].id())
}

/// Where a GPUI display starts, in the same units niri's IPC uses.
#[cfg(target_os = "linux")]
fn display_origin(cx: &App, id: DisplayId) -> Option<(i32, i32)> {
    let display = cx
        .displays()
        .into_iter()
        .find(|display| display.id() == id)?;
    let (x, y, _, _) = display_rect(&display);
    Some((x, y))
}

#[cfg(target_os = "linux")]
fn display_rect(display: &std::rc::Rc<dyn PlatformDisplay>) -> (i32, i32, i32, i32) {
    let bounds = display.bounds();
    (
        f32::from(bounds.origin.x).round() as i32,
        f32::from(bounds.origin.y).round() as i32,
        f32::from(bounds.size.width).round() as i32,
        f32::from(bounds.size.height).round() as i32,
    )
}

/// The primary physical output's rect `(x, y, width, height)` in X screen
/// coordinates (RandR); `None` when RandR is unavailable, so the caller falls
/// back to the virtual screen.
#[cfg(target_os = "linux")]
fn primary_output_rect() -> Option<(i32, i32, i32, i32)> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::randr::ConnectionExt as _;
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let screen = conn.setup().roots.get(screen_num)?;
    let reply = conn
        .randr_get_monitors(screen.root, true)
        .ok()?
        .reply()
        .ok()?;
    let monitor = reply
        .monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| reply.monitors.first())?;
    Some((
        i32::from(monitor.x),
        i32::from(monitor.y),
        i32::from(monitor.width),
        i32::from(monitor.height),
    ))
}

/// How often the layer surface asks where it should be (S6). Two agreeing
/// polls are needed before it moves, so a fullscreen window or its end is
/// followed within two intervals — well inside the beat a person notices.
#[cfg(target_os = "linux")]
const PLACEMENT_POLL: Duration = Duration::from_millis(1_800);

/// The output the overlay stands aside to while the focused workspace shows a
/// fullscreen window: the user's own second monitor (S6, "moverse al monitor
/// HDMI-A-1").
#[cfg(target_os = "linux")]
const DODGE_OUTPUT: &str = "HDMI-A-1";

/// Keep the layer surface out of fullscreen windows' way (S6/T4): a timer
/// that asks niri what the focused workspace holds, then moves the surface to
/// `HDMI-A-1` or back to the pointer's output.
///
/// Started only where a layer surface exists and the session is niri's; a
/// session without its socket keeps the placement it opened with, silently.
#[cfg(target_os = "linux")]
fn start_placement_watch(cx: &mut App) {
    if std::env::var_os("NIRI_SOCKET").is_none_or(|socket| socket.is_empty()) {
        return;
    }
    if cx.global::<Overlay>().placement_watch {
        return;
    }
    cx.global_mut::<Overlay>().placement_watch = true;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(PLACEMENT_POLL).await;
            // Both reads block: they stay off the UI thread, which only gets
            // the finished answer.
            let (niri, pointer) = cx
                .background_executor()
                .spawn(async move { (niri::snapshot(), pointer_output()) })
                .await;
            let Some(niri) = niri else { continue };
            cx.update(|cx| poll_placement(cx, &niri, pointer));
        }
    })
    .detach();
}

/// One poll, on the GPUI thread: what niri and XWayland say, the debounced
/// decision, and the move when it asks for one.
#[cfg(target_os = "linux")]
fn poll_placement(cx: &mut App, niri: &niri::Snapshot, pointer: Option<String>) {
    let Some(surface) = cx.global::<Overlay>().surface else {
        return;
    };
    // The focused workspace's own output decides what "fullscreen" means: a
    // window's tile has to fill the monitor it is on.
    let Some((workspace, output)) = niri.focused_workspace() else {
        return;
    };
    let Some(size) = niri.size(output) else {
        return;
    };
    let poll = PlacementPoll {
        fullscreen: has_fullscreen_window(&niri.windows, workspace, size),
        dodge: niri.origin(DODGE_OUTPUT),
        pointer: pointer.as_deref().and_then(|name| niri.origin(name)),
        current: surface
            .display
            .and_then(|display| display_origin(cx, display)),
    };
    let Some(target) = cx.global_mut::<Overlay>().placement.poll(poll) else {
        return;
    };
    move_surface(cx, surface, target);
}

/// Move the layer surface to the output starting at `origin` (S6).
///
/// A wlr-layer-shell surface's output is fixed when it is created and GPUI has
/// no re-target call, so the surface is recreated there with the same view and
/// the old one closes — the character keeps its frames and blink phase, and
/// the bridge is untouched. A move that cannot be made leaves the surface
/// where it is: the companion is never lost to it.
#[cfg(target_os = "linux")]
fn move_surface(cx: &mut App, current: Surface, origin: (i32, i32)) {
    let Some(display) = display_at(cx, origin) else {
        return;
    };
    let Some(view) = cx.global::<Overlay>().view_entity.clone() else {
        return;
    };
    let Ok((handle, _)) = open_layer_surface(cx, Some(display), Some(view)) else {
        // The surface cannot be recreated here, so the old one stays: a move
        // that fails never leaves the desktop without its companion.
        eprintln!(
            "nova: the waifu overlay could not move to another output ({display:?}); it stays where it is"
        );
        return;
    };
    // The new surface is click-through before it is shown over the old one.
    let _ = handle.update(cx, |_, window, _| window.set_input_region(Some(&[])));
    surfaces().push(handle);
    cx.global_mut::<Overlay>().surface = Some(Surface {
        handle,
        display: Some(display),
    });
    let _ = current
        .handle
        .update(cx, |_, window, _| window.remove_window());
    surfaces().retain(|surface| *surface != current.handle);
}

/// The name of the output the pointer is on, as XWayland reports both (S6).
///
/// niri's IPC has no pointer position (`Outputs`, `Workspaces`, `Windows`,
/// `FocusedOutput` and the rest describe windows and focus, not the cursor),
/// and `FocusedOutput` follows the keyboard, so X11 answers instead: XWayland
/// runs beside a Wayland session and names its RandR monitors after the
/// compositor's outputs. `None` where X is unreachable, which leaves the
/// overlay where it is — S6's silent degradation.
#[cfg(target_os = "linux")]
fn pointer_output() -> Option<String> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::ConnectionExt as _;
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let screen = conn.setup().roots.get(screen_num)?;
    let pointer = conn.query_pointer(screen.root).ok()?.reply().ok()?;
    let monitors = conn
        .randr_get_monitors(screen.root, true)
        .ok()?
        .reply()
        .ok()?;
    let (x, y) = (i32::from(pointer.root_x), i32::from(pointer.root_y));
    let monitor = monitors.monitors.iter().find(|monitor| {
        let (left, top) = (i32::from(monitor.x), i32::from(monitor.y));
        let (width, height) = (i32::from(monitor.width), i32::from(monitor.height));
        x >= left && x < left.saturating_add(width) && y >= top && y < top.saturating_add(height)
    })?;
    // RandR names a monitor with an atom, and XWayland's are the compositor's
    // output names (`HDMI-A-1`, `DP-1`), which is what niri's IPC speaks too.
    let name = conn.get_atom_name(monitor.name).ok()?.reply().ok()?;
    String::from_utf8(name.name).ok()
}

/// niri's IPC, read only: one JSON request per line on the session's
/// `$NIRI_SOCKET`, answered on the next line. Verified live against niri
/// 26.04 (`"Outputs"` answers `{"Ok":{"Outputs":{"HDMI-A-1":{"name":…}}}`, and
/// the same shape holds for `"Workspaces"` and `"Windows"`).
#[cfg(target_os = "linux")]
mod niri {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use gentle_core::waifu::PlacedWindow;
    use serde::Deserialize;
    use serde::de::DeserializeOwned;

    /// The socket is local and niri answers at once; this only keeps a wedged
    /// compositor from holding the poll.
    const TIMEOUT: Duration = Duration::from_millis(800);

    /// One poll's answer: the outputs, the focused workspace and every
    /// window's tile.
    pub(super) struct Snapshot {
        outputs: HashMap<String, Output>,
        focused: Option<(u64, String)>,
        pub(super) windows: Vec<PlacedWindow>,
    }

    #[derive(Deserialize)]
    struct Output {
        logical: Logical,
    }

    #[derive(Deserialize)]
    struct Logical {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    }

    #[derive(Deserialize)]
    struct Workspace {
        id: u64,
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        is_focused: bool,
    }

    #[derive(Deserialize)]
    struct Window {
        #[serde(default)]
        workspace_id: Option<u64>,
        layout: Layout,
    }

    #[derive(Deserialize)]
    struct Layout {
        tile_size: (f64, f64),
        window_offset_in_tile: (f64, f64),
    }

    impl Snapshot {
        /// The focused workspace's id and the output it is on.
        pub(super) fn focused_workspace(&self) -> Option<(u64, &str)> {
            self.focused
                .as_ref()
                .map(|(id, output)| (*id, output.as_str()))
        }

        /// An output's top-left corner, in layout pixels.
        pub(super) fn origin(&self, name: &str) -> Option<(i32, i32)> {
            self.outputs.get(name).map(|output| {
                (
                    output.logical.x.round() as i32,
                    output.logical.y.round() as i32,
                )
            })
        }

        /// An output's size, in layout pixels: what a fullscreen window's tile
        /// on it is.
        pub(super) fn size(&self, name: &str) -> Option<(f64, f64)> {
            self.outputs
                .get(name)
                .map(|output| (output.logical.width, output.logical.height))
        }
    }

    /// Ask the compositor where everything is. `None` when the session has no
    /// niri, its socket refuses or an answer does not parse — every one of
    /// those means "change nothing".
    pub(super) fn snapshot() -> Option<Snapshot> {
        let socket = std::env::var_os("NIRI_SOCKET")?;
        let stream = UnixStream::connect(socket).ok()?;
        stream.set_read_timeout(Some(TIMEOUT)).ok()?;
        stream.set_write_timeout(Some(TIMEOUT)).ok()?;
        let mut writer = stream.try_clone().ok()?;
        let mut reader = BufReader::new(stream);
        // One connection for the three reads: niri answers one request per
        // line, in the order they arrive. Each answer tags its payload with
        // the same name the request used (`{"Ok":{"Outputs":…}}`).
        let outputs: HashMap<String, Output> = ask(&mut writer, &mut reader, "Outputs")?;
        let workspaces: Vec<Workspace> = ask(&mut writer, &mut reader, "Workspaces")?;
        let windows: Vec<Window> = ask(&mut writer, &mut reader, "Windows")?;
        Some(Snapshot {
            outputs,
            focused: workspaces
                .iter()
                .find(|workspace| workspace.is_focused)
                .and_then(|workspace| Some((workspace.id, workspace.output.clone()?))),
            windows: windows
                .into_iter()
                .filter_map(|window| {
                    Some(PlacedWindow {
                        workspace_id: window.workspace_id?,
                        tile: window.layout.tile_size,
                        offset: window.layout.window_offset_in_tile,
                    })
                })
                .collect(),
        })
    }

    /// Send one request and parse the payload it answers with, under the
    /// `Ok` it succeeded with.
    fn ask<T: DeserializeOwned>(
        writer: &mut UnixStream,
        reader: &mut BufReader<UnixStream>,
        request: &str,
    ) -> Option<T> {
        writeln!(writer, "\"{request}\"").ok()?;
        writer.flush().ok()?;
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let reply: serde_json::Value = serde_json::from_str(&line).ok()?;
        serde_json::from_value(reply.get("Ok")?.get(request)?.clone()).ok()
    }
}

/// Where the character frames live: never in the repository.
fn art_dir() -> PathBuf {
    install::default_paths().target
}

#[derive(Default)]
struct Frames {
    idle: Option<Arc<Image>>,
    talk: Option<Arc<Image>>,
    blink: Option<Arc<Image>>,
    talk_blink: Option<Arc<Image>>,
    generation: u64,
}

impl Frames {
    fn load() -> Self {
        let dir = art_dir();
        let load = |name: &str| {
            std::fs::read(dir.join(format!("{name}.png")))
                .ok()
                .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
        };
        Self {
            idle: load("idle"),
            talk: load("talk"),
            blink: load("blink"),
            talk_blink: load("talk-blink"),
            generation: install::art_generation(),
        }
    }

    /// Reload the frames when Settings installed new art since the last load.
    fn refresh_if_needed(&mut self) {
        if self.generation != install::art_generation() {
            *self = Self::load();
        }
    }

    fn get(&self, frame: Frame) -> Option<&Arc<Image>> {
        match frame {
            Frame::Idle => self.idle.as_ref(),
            Frame::Talk => self.talk.as_ref(),
            Frame::Blink => self.blink.as_ref(),
            Frame::TalkBlink => self.talk_blink.as_ref(),
        }
    }
}

struct WaifuView {
    frames: Frames,
    blink: BlinkScheduler,
}

impl WaifuView {
    fn new() -> Self {
        Self {
            frames: Frames::load(),
            blink: BlinkScheduler::new(BLINK_PERIOD_MS, BLINK_DURATION_MS, BLINK_FIRST_MS),
        }
    }
}

impl Render for WaifuView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frames.refresh_if_needed();
        let state = cx.global::<Overlay>().state;
        let now_ms = (ui::live_clock() * 1_000.) as u64;
        let eyes_closed = self.blink.tick(now_ms);
        let mouth = if state == WaifuState::Speaking {
            let overlay = cx.global::<Overlay>();
            match (&overlay.envelope, overlay.speech_started_at) {
                (Some(envelope), Some(started)) => {
                    mouth_open_from_envelope(envelope, started.elapsed().as_millis() as u64)
                }
                _ => mouth_open(now_ms, DEFAULT_MOUTH_INTERVAL_MS),
            }
        } else {
            false
        };
        let frame = pick_frame(mouth, eyes_closed);
        // Listening breathes; speaking follows the envelope (or the mouth
        // ticker when T6 callers only publish a boolean); idle
        // only changes on a blink. One shared 30 fps clock draws them all.
        let phase = (now_ms as f32 / 900.) * std::f32::consts::TAU;
        let scale = if state == WaifuState::Listening {
            1. + 0.02 * phase.sin()
        } else {
            1.
        };
        let opacity = match state {
            WaifuState::Listening => 0.85 + 0.15 * ((phase.sin() + 1.) / 2.),
            WaifuState::Speaking => 0.96,
            WaifuState::Idle => 1.,
        };
        let art = match self.frames.get(frame) {
            Some(image) => img(image.clone())
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => {
                let color: Hsla = rgb(match state {
                    WaifuState::Idle => 0x6c71c4,
                    WaifuState::Listening => 0xb58900,
                    WaifuState::Speaking => 0x859900,
                })
                .into();
                div()
                    .size_full()
                    .rounded(px(18.))
                    .bg(color)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| ui::request_frame_in(FRAME_DELAY, window, cx),
                )
                .size_0()
                .absolute(),
            )
            .child(
                div()
                    .w(px(WIDTH * scale))
                    .h(px(HEIGHT * scale))
                    .opacity(opacity)
                    .child(art),
            )
    }
}

/// Personaje integrado dentro de la ventana principal de Nova (no como
/// overlay separado). Renderiza las mismas cuatro animaciones (idle,
/// talking, blink, talking+blink) con respiración y opacidad que reaccionan
/// al estado actual. Se lee el estado del global [`Overlay`] como hace
/// [`WaifuView`], pero se dibuja como un elemento GPUI cualquiera dentro de
/// la ventana principal, para cumplir S9 y S15: el personaje vive dentro de
/// la app, no fuera de ella.
pub struct CharacterView {
    frames: Frames,
    blink: BlinkScheduler,
}

impl CharacterView {
    pub fn new() -> Self {
        Self {
            frames: Frames::load(),
            blink: BlinkScheduler::new(BLINK_PERIOD_MS, BLINK_DURATION_MS, BLINK_FIRST_MS),
        }
    }
}

impl Render for CharacterView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // S19/T14: the studio's real Live2D canvas embedded in the window while
        // it answers; the 2D frames below stay as the fallback.
        if let Some(surface) = character_surface(cx) {
            return div()
                .size_full()
                .relative()
                .overflow_hidden()
                .rounded(px(18.))
                .child(surface)
                .into_any_element();
        }
        self.frames.refresh_if_needed();
        let Some(overlay) = cx.try_global::<Overlay>() else {
            // La ventana puede pintarse antes de que la app inicialice el
            // overlay (por ejemplo en tests del workspace): un marcador
            // neutro evita asumir que el global existe.
            let color: Hsla = rgb(0x6c71c4).into();
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(div().size_full().rounded(px(18.)).bg(color))
                .into_any_element();
        };
        let state = overlay.state;
        let now_ms = (ui::live_clock() * 1_000.) as u64;
        let eyes_closed = self.blink.tick(now_ms);
        let mouth = if state == WaifuState::Speaking {
            match (&overlay.envelope, overlay.speech_started_at) {
                (Some(envelope), Some(started)) => {
                    mouth_open_from_envelope(envelope, started.elapsed().as_millis() as u64)
                }
                _ => mouth_open(now_ms, DEFAULT_MOUTH_INTERVAL_MS),
            }
        } else {
            false
        };
        let frame = pick_frame(mouth, eyes_closed);
        let phase = (now_ms as f32 / 900.) * std::f32::consts::TAU;
        let scale = if state == WaifuState::Listening {
            1. + 0.02 * phase.sin()
        } else {
            1.
        };
        let opacity = match state {
            WaifuState::Listening => 0.85 + 0.15 * ((phase.sin() + 1.) / 2.),
            WaifuState::Speaking => 0.96,
            WaifuState::Idle => 1.,
        };
        let art = match self.frames.get(frame) {
            Some(image) => img(image.clone())
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => {
                let color: Hsla = rgb(match state {
                    WaifuState::Idle => 0x6c71c4,
                    WaifuState::Listening => 0xb58900,
                    WaifuState::Speaking => 0x859900,
                })
                .into();
                div()
                    .size_full()
                    .rounded(px(18.))
                    .bg(color)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| ui::request_frame_in(FRAME_DELAY, window, cx),
                )
                .size_0()
                .absolute(),
            )
            .child(
                div()
                    .w(px(WIDTH * scale))
                    .h(px(HEIGHT * scale))
                    .opacity(opacity)
                    .child(art),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Overlay, apply, ensure_global};
    use gentle_core::waifu::{SpeechEnvelope, WaifuEvent, WaifuState};
    use gpui_kit::TestAppContext;

    /// The envelope only animates a mouth that is already speaking: it can
    /// never move the waifu into `Speaking` by itself, and `Speaking(true)`
    /// discards a stale timeline before a fresh one arrives.
    #[gpui::test]
    fn an_envelope_cannot_enter_speaking_by_itself(cx: &mut TestAppContext) {
        cx.update(|cx| {
            ensure_global(cx);
            apply(WaifuEvent::Envelope(SpeechEnvelope::new(50, vec![1.0])), cx);
            assert_eq!(cx.global::<Overlay>().state, WaifuState::Idle);
            assert!(cx.global::<Overlay>().envelope.is_some());
            apply(WaifuEvent::Speaking(true), cx);
            assert_eq!(cx.global::<Overlay>().state, WaifuState::Speaking);
            assert!(cx.global::<Overlay>().envelope.is_none());
            apply(WaifuEvent::Speaking(false), cx);
            assert_eq!(cx.global::<Overlay>().state, WaifuState::Idle);
        });
    }
}
