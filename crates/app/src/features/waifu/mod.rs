//! The waifu overlay (S3/T6): one small, frameless, click-through surface
//! showing the four idle/talk/blink frames from `<data dir>/waifu/`.
//!
//! On a Wayland compositor it is a wlr-layer-shell surface on the `overlay`
//! layer (S7/T5), which the compositor draws on every workspace of its output,
//! so the companion stays on the desktop instead of in one workspace. Every
//! other session gets the floating, click-through toplevel it had before.
//!
//! Animation and state transitions come from `gentle_core::waifu`; this
//! module only owns the surface, the images and the bridge from the hotkey
//! thread into GPUI. T7 can publish speech through [`set_speaking`].

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gentle_core::display_server::DisplayServer;
use gentle_core::waifu::{
    BlinkScheduler, DEFAULT_MOUTH_INTERVAL_MS, Frame, SpeechEnvelope, WaifuEvent, WaifuState,
    frame as pick_frame, mouth_open, mouth_open_from_envelope, overlay_bounds,
    primary_display_index,
};
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::*;

use crate::shared::ui;

const WIDTH: f32 = 260.;
/// 260 × 1364/934 ≈ 380, the art's portrait ratio.
const HEIGHT: f32 = 380.;
/// The layer-shell namespace, so niri layer-rules can target this surface
/// without touching any other (S7/T4).
const LAYER_NAMESPACE: &str = "nova-waifu";
const BLINK_PERIOD_MS: u64 = 4_200;
const BLINK_FIRST_MS: u64 = 3_000;
const BLINK_DURATION_MS: u64 = 120;
const FRAME_DELAY: Duration = Duration::from_millis(33);

/// Events from any thread are queued here and applied on the GPUI thread.
static EVENTS: OnceLock<async_channel::Sender<WaifuEvent>> = OnceLock::new();
static WINDOW: OnceLock<AnyWindowHandle> = OnceLock::new();

struct Overlay {
    state: WaifuState,
    view: Option<WeakEntity<WaifuView>>,
    /// The amplitude timeline of the speech currently playing, when T7 has
    /// one. `None` keeps T6's timer-driven mouth for plain `set_speaking`.
    envelope: Option<SpeechEnvelope>,
    speech_started_at: Option<Instant>,
}

impl Global for Overlay {}

/// Create the global once, before any event can arrive.
fn ensure_global(cx: &mut App) {
    if cx.try_global::<Overlay>().is_none() {
        cx.set_global(Overlay {
            state: WaifuState::Idle,
            view: None,
            envelope: None,
            speech_started_at: None,
        });
    }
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
    WINDOW.get().is_some_and(|overlay| overlay == window)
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

/// Open the one overlay surface. Starting without art is fine: every frame
/// falls back to a plain coloured shape.
pub fn init(cx: &mut App) {
    ensure_bridge(cx);
    let (handle, view) = match open_layer_surface(cx) {
        Some(opened) => opened,
        None => open_floating_window(cx),
    };
    // An empty input region makes every click pass through to the surface
    // below; the overlay never takes focus from the conversation. A layer
    // surface keeps receiving frames with an empty region, so this is the
    // click-through half on both paths.
    let _ = handle.update(cx, |_, window, _| window.set_input_region(Some(&[])));
    cx.global_mut::<Overlay>().view = Some(view.downgrade());
    let _ = WINDOW.set(handle);
}

/// The desktop-level overlay (S7): a wlr-layer-shell surface on the `overlay`
/// layer, anchored to the top-left corner of the primary output, which the
/// compositor draws on every workspace of that output — so the companion
/// follows the user across workspace switches by construction instead of
/// living in one workspace like a toplevel.
///
/// `None` when this session cannot have one: the window is not a Wayland
/// client (the app's default X11/XWayland mode, macOS, Windows) or the
/// compositor lacks wlr-layer-shell. The caller then keeps the floating
/// companion window, so voice never depends on the protocol.
fn open_layer_surface(cx: &mut App) -> Option<(AnyWindowHandle, Entity<WaifuView>)> {
    // The surface only exists where the window itself is a Wayland client.
    // Nova runs GPUI on XWayland by default so the in-app browser can embed,
    // and there `WindowKind::LayerShell` silently becomes a plain X11 window
    // (verified live: the surface showed up in `niri msg windows` instead of
    // `niri msg layers`), so the server is checked before trying, not after.
    let server = window_display_server();
    if server != Some(DisplayServer::Wayland) {
        let reason = match server {
            Some(DisplayServer::X11) => {
                "X11: set GENTLE_SHELL_GPUI_WAYLAND=1 for the desktop overlay"
            }
            _ => "no display server",
        };
        eprintln!(
            "nova: waifu layer-shell unavailable ({reason}); using the floating companion window"
        );
        return None;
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
        display_id: primary_display_id(cx),
        focus: false,
        show: true,
        app_id: Some("dev.nova.app.waifu".into()),
        ..Default::default()
    };
    match gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| WaifuView::new())) {
        Ok(opened) => Some(opened),
        Err(err) => {
            // Loud on purpose: this session lost a desktop-level overlay, not
            // just some window. Nothing is retried; the fallback below keeps
            // the companion visible and voice working.
            eprintln!(
                "nova: waifu layer-shell unavailable ({err}); using the floating companion window"
            );
            None
        }
    }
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
/// `platform::display` (Linux; nowhere else).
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
/// for that output (`WindowOptions::display_id`).
fn primary_display_id(cx: &App) -> Option<DisplayId> {
    #[cfg(target_os = "linux")]
    {
        // Reuse the T3 probe: it is the only source of "which output is the
        // primary one" this session offers (GPUI reports no primary display
        // on Wayland). Its rect then names the GPUI display by origin.
        let primary = primary_output_rect()?;
        let displays = cx.displays();
        let rects: Vec<(i32, i32, i32, i32)> = displays
            .iter()
            .map(|display| {
                let bounds = display.bounds();
                (
                    f32::from(bounds.origin.x).round() as i32,
                    f32::from(bounds.origin.y).round() as i32,
                    f32::from(bounds.size.width).round() as i32,
                    f32::from(bounds.size.height).round() as i32,
                )
            })
            .collect();
        let index = primary_display_index(primary, &rects)?;
        Some(displays[index].id())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        None
    }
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

/// Where NekoPix's four PNGs live: never in the repository.
fn art_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".local/share"));
    base.join("nova").join("waifu")
}

#[derive(Default)]
struct Frames {
    idle: Option<Arc<Image>>,
    talk: Option<Arc<Image>>,
    blink: Option<Arc<Image>>,
    talk_blink: Option<Arc<Image>>,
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
