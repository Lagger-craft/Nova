//! Pure waifu state, frame selection and animation timing (S3/T6).
//!
//! No GPUI, no files, no clock: the app supplies elapsed milliseconds and
//! gets back a frame name or an open/closed flag. The four PNG frames are the
//! cross product of eyes and mouth, so every animation reduces to two booleans.

/// What the character is doing, as published by voice and T7.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WaifuState {
    #[default]
    Idle,
    Listening,
    Speaking,
}

/// The events the app can feed into [`WaifuState`]. `Listening(false)` is the
/// end of a push-to-talk round; `Speaking` is T7's lip-sync API, optionally
/// followed by the amplitude timeline of the speech being played.
#[derive(Clone, Debug, PartialEq)]
pub enum WaifuEvent {
    Listening(bool),
    Speaking(bool),
    Envelope(SpeechEnvelope),
}

/// Kokoro's frame RMS timeline, replayed during playback so the mouth moves
/// with the speech instead of a fixed timer. Frames are in playback order.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechEnvelope {
    /// Duration of one frame, in milliseconds.
    pub frame_ms: u64,
    /// RMS amplitude of each frame.
    pub levels: Vec<f32>,
}

impl SpeechEnvelope {
    pub fn new(frame_ms: u64, levels: Vec<f32>) -> Self {
        Self { frame_ms, levels }
    }
}

/// RMS an amplitude frame must reach before the mouth opens.
pub const MOUTH_AMPLITUDE_THRESHOLD: f32 = 0.02;

/// The four frames shipped in `<data dir>/waifu/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Idle,
    Talk,
    Blink,
    TalkBlink,
}

impl Frame {
    /// File stem of this frame, without the `.png` extension.
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Talk => "talk",
            Self::Blink => "blink",
            Self::TalkBlink => "talk-blink",
        }
    }
}

/// Select the frame for a mouth and eyes state.
pub fn frame(mouth_open: bool, eyes_closed: bool) -> Frame {
    match (mouth_open, eyes_closed) {
        (false, false) => Frame::Idle,
        (true, false) => Frame::Talk,
        (false, true) => Frame::Blink,
        (true, true) => Frame::TalkBlink,
    }
}

/// The overlay's rect on screen: `(x, y, width, height)` in screen pixels,
/// given the primary physical output's `(x, y, width, height)` and the
/// overlay's own size. The anchor is the output's TOP-LEFT corner, fixed: the
/// overlay never follows the cursor (S5(b)/L6), so the output's own width and
/// height never move it.
pub fn overlay_bounds(primary: (i32, i32, i32, i32), overlay: (f32, f32)) -> (f32, f32, f32, f32) {
    let (x, y, _, _) = primary;
    (x as f32, y as f32, overlay.0, overlay.1)
}

/// Which of `displays` is the primary output a RandR probe found, given each
/// display's `(x, y, width, height)` in layout pixels in the platform's own
/// enumeration order (S7/T5: the layer surface must name its output).
///
/// Only the origin is compared: XWayland reports a rotated output's size the
/// way the layout shows it (`1080x1920`) while the same output's Wayland mode
/// reports the unrotated one (`1920x1080`), so the sizes disagree where the
/// origin is shared. `None` means no display sits on that origin, and the
/// caller lets the compositor choose the output instead.
pub fn primary_display_index(
    primary: (i32, i32, i32, i32),
    displays: &[(i32, i32, i32, i32)],
) -> Option<usize> {
    displays
        .iter()
        .position(|&(x, y, _, _)| (x, y) == (primary.0, primary.1))
}

/// A window as niri reports it, reduced to the parts placement needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedWindow {
    /// The workspace the window is on.
    pub workspace_id: u64,
    /// The window's tile, in the output's layout pixels.
    pub tile: (f64, f64),
    /// The window's offset inside that tile (its border), in layout pixels.
    pub offset: (f64, f64),
}

/// How far a fullscreen window's tile may be from its output's size, in
/// layout pixels: niri reports them as `f64` and rounding must not hide a
/// fullscreen window.
pub const FULLSCREEN_TOLERANCE: f64 = 1.;

/// Whether any window on `focused_workspace` is fullscreen on the output of
/// that size (S6).
///
/// Other workspaces' windows never count, even on the same output: the user
/// asked for the overlay to move while the workspace they are ON shows a
/// fullscreen window.
///
/// niri 26.04's IPC reports no fullscreen flag (its `Window` has ten fields:
/// `id`, `title`, `app_id`, `pid`, `workspace_id`, `is_focused`, `is_floating`,
/// `is_urgent`, `layout`, `focus_timestamp`), so the state is read from the
/// geometry a fullscreen window necessarily has: a tile exactly as large as
/// the output with no border offset. Gaps shrink every tiled window's tile, so
/// a normal column can never match.
pub fn has_fullscreen_window(
    windows: &[PlacedWindow],
    focused_workspace: u64,
    output: (f64, f64),
) -> bool {
    windows.iter().any(|window| {
        window.workspace_id == focused_workspace
            && (window.tile.0 - output.0).abs() <= FULLSCREEN_TOLERANCE
            && (window.tile.1 - output.1).abs() <= FULLSCREEN_TOLERANCE
            && window.offset.0.abs() <= FULLSCREEN_TOLERANCE
            && window.offset.1.abs() <= FULLSCREEN_TOLERANCE
    })
}

/// Consecutive polls that must agree before the overlay moves.
///
/// One poll is not enough: entering and leaving fullscreen both pass through
/// transient states (a game's splash, a maximize, a workspace switch), and the
/// overlay must not flap between outputs while they settle.
pub const PLACEMENT_DEBOUNCE_POLLS: u8 = 2;

/// One placement poll, in the terms the decision is made in: a fullscreen
/// window on the focused workspace, the dodge output's top-left corner, the
/// corner of the output the pointer is on, and the one the overlay sits on
/// now. Every corner is `(x, y)` in layout pixels; `None` is "unknown", which
/// never moves the overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlacementPoll {
    pub fullscreen: bool,
    pub dodge: Option<(i32, i32)>,
    pub pointer: Option<(i32, i32)>,
    pub current: Option<(i32, i32)>,
}

/// The overlay's normal → dodging → normal state (S6).
///
/// [`Self::poll`] answers with the output corner to move the overlay to, or
/// `None` to leave it where it is, so the same machine serves a session whose
/// outputs appear and disappear under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayPlacement {
    fullscreen_polls: u8,
    normal_polls: u8,
    dodging: bool,
}

impl OverlayPlacement {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the overlay is standing aside for a fullscreen window.
    pub fn is_dodging(&self) -> bool {
        self.dodging
    }

    /// Feed one poll, answering the output corner the overlay must move to
    /// (S6): the dodge output while the focused workspace shows a fullscreen
    /// window, the pointer's output once it stops, and nothing while a poll
    /// disagrees with the state the overlay is in.
    pub fn poll(&mut self, poll: PlacementPoll) -> Option<(i32, i32)> {
        if poll.fullscreen {
            self.normal_polls = 0;
            self.fullscreen_polls = self.fullscreen_polls.saturating_add(1);
            if self.fullscreen_polls < PLACEMENT_DEBOUNCE_POLLS || self.dodging {
                return None;
            }
            // No dodge output among the outputs: stay put, and stop counting,
            // so a second output appearing later starts its own two polls.
            let Some(target) = poll.dodge else {
                self.fullscreen_polls = 0;
                return None;
            };
            self.dodging = true;
            return (poll.current != Some(target)).then_some(target);
        }
        self.fullscreen_polls = 0;
        self.normal_polls = self.normal_polls.saturating_add(1);
        if self.normal_polls < PLACEMENT_DEBOUNCE_POLLS || !self.dodging {
            return None;
        }
        self.dodging = false;
        // The way back is the pointer's output; without one, the overlay
        // stays where it is rather than guessing.
        let target = poll.pointer?;
        (poll.current != Some(target)).then_some(target)
    }
}

/// Default time between mouth toggles while speaking.
pub const DEFAULT_MOUTH_INTERVAL_MS: u64 = 120;

/// Whether the mouth is open at `now_ms` in a toggle cycle starting at zero.
/// T6's fallback for callers that only publish `Speaking(bool)`.
pub fn mouth_open(now_ms: u64, interval_ms: u64) -> bool {
    (now_ms / interval_ms.max(1)).is_multiple_of(2)
}

/// Whether the mouth is open `elapsed_ms` into an envelope timeline.
/// Silence, an empty or zero-duration timeline and the end of speech all
/// close the mouth. The threshold is [`MOUTH_AMPLITUDE_THRESHOLD`].
pub fn mouth_open_from_envelope(envelope: &SpeechEnvelope, elapsed_ms: u64) -> bool {
    mouth_open_at(
        &envelope.levels,
        envelope.frame_ms,
        elapsed_ms,
        MOUTH_AMPLITUDE_THRESHOLD,
    )
}

/// The pure envelope → mouth decision: the frame covering `elapsed_ms` must
/// exceed `threshold`. A frame of `frame_ms == 0` and time past the timeline
/// are both treated as no speech.
pub fn mouth_open_at(levels: &[f32], frame_ms: u64, elapsed_ms: u64, threshold: f32) -> bool {
    if frame_ms == 0 {
        return false;
    }
    let frame = elapsed_ms / frame_ms;
    levels
        .get(usize::try_from(frame).unwrap_or(usize::MAX))
        .is_some_and(|level| *level >= threshold)
}

/// Whether the eyes are closed at `now_ms`, and when the next blink starts.
///
/// A blink begins at `next_at_ms` and ends just before
/// `next_at_ms + duration_ms`; the next one follows after `period_ms`. Long
/// gaps skip whole cycles instead of replaying missed blinks.
pub fn blink_closed(
    now_ms: u64,
    next_blink_at_ms: u64,
    duration_ms: u64,
    period_ms: u64,
) -> (bool, u64) {
    let period = period_ms.max(1);
    let mut next = next_blink_at_ms;
    // Skip cycles the clock slept through; don't replay every missed blink.
    while now_ms >= next.saturating_add(duration_ms).saturating_add(period) {
        next = next.saturating_add(period);
    }
    if now_ms >= next.saturating_add(duration_ms) {
        next = next.saturating_add(period);
    }
    // A tick landing exactly on the new cycle is the first frame of it.
    let closed = now_ms >= next && now_ms < next.saturating_add(duration_ms);
    (closed, next)
}

/// Stateful view of [`blink_closed`] for the app's animation clock.
#[derive(Clone, Copy, Debug)]
pub struct BlinkScheduler {
    period_ms: u64,
    duration_ms: u64,
    next_at_ms: u64,
}

impl BlinkScheduler {
    /// A scheduler whose first blink starts at `first_at_ms`.
    pub fn new(period_ms: u64, duration_ms: u64, first_at_ms: u64) -> Self {
        Self {
            period_ms,
            duration_ms,
            next_at_ms: first_at_ms,
        }
    }

    /// The start of the next (or current) blink, in milliseconds.
    pub fn next_at(&self) -> u64 {
        self.next_at_ms
    }

    /// Advance to `now_ms`, returning whether the eyes are closed this tick.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        let (closed, next) =
            blink_closed(now_ms, self.next_at_ms, self.duration_ms, self.period_ms);
        self.next_at_ms = next;
        closed
    }
}

impl WaifuState {
    /// Apply one event. Listening always wins (a new press interrupts
    /// anything); the end of a round and the end of speech settle to Idle.
    pub fn transition(self, event: WaifuEvent) -> Self {
        match event {
            WaifuEvent::Listening(true) => Self::Listening,
            WaifuEvent::Listening(false) => Self::Idle,
            WaifuEvent::Speaking(true) => Self::Speaking,
            WaifuEvent::Speaking(false) => {
                if self == Self::Speaking {
                    Self::Idle
                } else {
                    self
                }
            }
            // The timeline only changes how the mouth moves; the state is
            // still Speaking until `Speaking(false)` ends it.
            WaifuEvent::Envelope(_) => self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_frames_come_from_eyes_and_mouth() {
        assert_eq!(frame(false, false), Frame::Idle);
        assert_eq!(frame(true, false), Frame::Talk);
        assert_eq!(frame(false, true), Frame::Blink);
        assert_eq!(frame(true, true), Frame::TalkBlink);
        assert_eq!(Frame::Idle.name(), "idle");
        assert_eq!(Frame::Talk.name(), "talk");
        assert_eq!(Frame::Blink.name(), "blink");
        assert_eq!(Frame::TalkBlink.name(), "talk-blink");
    }

    #[test]
    fn blink_is_closed_from_its_start_until_its_duration_end() {
        let (closed, next) = blink_closed(499, 500, 120, 1_000);
        assert!(!closed);
        assert_eq!(next, 500);
        assert_eq!(blink_closed(500, 500, 120, 1_000), (true, 500));
        assert_eq!(blink_closed(619, 500, 120, 1_000), (true, 500));
        assert_eq!(blink_closed(620, 500, 120, 1_000), (false, 1_500));
        assert_eq!(blink_closed(1_499, 500, 120, 1_000), (false, 1_500));
        assert_eq!(blink_closed(1_500, 500, 120, 1_000), (true, 1_500));
    }

    #[test]
    fn scheduler_skips_missed_blinks_after_a_long_gap() {
        let mut blink = BlinkScheduler::new(1_000, 120, 500);
        assert_eq!(blink.next_at(), 500);
        assert!(!blink.tick(499));
        assert!(blink.tick(500));
        assert!(!blink.tick(620));
        assert!(!blink.tick(10_000));
        assert_eq!(blink.next_at(), 10_500);
        assert!(blink.tick(10_500));
    }

    #[test]
    fn mouth_alternates_at_the_configured_interval() {
        assert_eq!(DEFAULT_MOUTH_INTERVAL_MS, 120);
        for (now, open) in [
            (0, true),
            (119, true),
            (120, false),
            (239, false),
            (240, true),
            (360, false),
        ] {
            assert_eq!(
                mouth_open(now, DEFAULT_MOUTH_INTERVAL_MS),
                open,
                "at {now}ms"
            );
        }
        assert!(mouth_open(50, 100));
        assert!(!mouth_open(150, 100));
    }

    #[test]
    fn listening_round_goes_from_idle_back_to_idle() {
        let state = WaifuState::Idle.transition(WaifuEvent::Listening(true));
        assert_eq!(state, WaifuState::Listening);
        assert_eq!(
            state.transition(WaifuEvent::Listening(false)),
            WaifuState::Idle
        );
    }

    #[test]
    fn speaking_is_published_and_settles_to_idle() {
        let state = WaifuState::Listening.transition(WaifuEvent::Speaking(true));
        assert_eq!(state, WaifuState::Speaking);
        assert_eq!(
            state.transition(WaifuEvent::Speaking(false)),
            WaifuState::Idle
        );
        assert_eq!(
            WaifuState::Idle.transition(WaifuEvent::Speaking(false)),
            WaifuState::Idle
        );
    }

    #[test]
    fn a_new_press_interrupts_speaking_and_a_stray_stop_is_harmless() {
        assert_eq!(
            WaifuState::Speaking.transition(WaifuEvent::Listening(true)),
            WaifuState::Listening
        );
        assert_eq!(
            WaifuState::Speaking.transition(WaifuEvent::Listening(false)),
            WaifuState::Idle
        );
        assert_eq!(
            WaifuState::Idle.transition(WaifuEvent::Listening(false)),
            WaifuState::Idle
        );
    }

    #[test]
    fn envelope_mouth_follows_amplitude_and_closes_at_the_end() {
        let envelope = SpeechEnvelope::new(50, vec![0.0, 0.5, 0.01, 0.9]);
        for (elapsed_ms, open) in [
            (0, false),
            (49, false),
            (50, true),
            (99, true),
            (100, false),
            (150, true),
            (199, true),
            (200, false),
            (10_000, false),
        ] {
            assert_eq!(
                mouth_open_from_envelope(&envelope, elapsed_ms),
                open,
                "at {elapsed_ms}ms"
            );
        }
        assert!(!mouth_open_from_envelope(
            &SpeechEnvelope::new(0, vec![1.0]),
            0
        ));
        assert!(!mouth_open_from_envelope(
            &SpeechEnvelope::new(50, vec![]),
            0
        ));
    }

    #[test]
    fn envelope_threshold_is_configurable_and_silence_is_always_closed() {
        let levels = [0.0, 0.1, 0.9];
        assert!(!mouth_open_at(&levels, 40, 0, 0.02));
        assert!(mouth_open_at(&levels, 40, 40, 0.02));
        assert!(!mouth_open_at(&levels, 40, 40, 0.5));
        assert!(mouth_open_at(&levels, 40, 80, 0.5));
        assert!(!mouth_open_at(&levels, 40, 120, 0.02));
    }

    #[test]
    fn the_primary_output_is_the_display_at_its_origin() {
        let displays = [
            (0, 0, 1080, 1920),
            (1080, 370, 2560, 1080),
            (3640, 370, 1920, 1080),
        ];
        // The platform enumerates displays in its own (unordered) order, so
        // the primary is found by value, never by position.
        assert_eq!(
            primary_display_index((1080, 370, 2560, 1080), &displays),
            Some(1)
        );
        assert_eq!(
            primary_display_index((3640, 370, 1920, 1080), &displays),
            Some(2)
        );
        // A rotated output: RandR reports the rotated size, the Wayland mode
        // the unrotated one, so only the origin can match.
        assert_eq!(
            primary_display_index((0, 0, 1080, 1920), &displays),
            Some(0)
        );
        assert_eq!(
            primary_display_index((0, 0, 1920, 1080), &displays),
            Some(0)
        );
        // An origin no display sits on means the probe knows nothing usable;
        // the caller then lets the compositor choose the output.
        assert_eq!(
            primary_display_index((5000, 5000, 1920, 1080), &displays),
            None
        );
        assert_eq!(primary_display_index((0, 0, 1920, 1080), &[]), None);
    }

    #[test]
    fn overlay_sits_in_the_primary_outputs_top_left_corner() {
        let overlay = (260., 380.);
        // Primary starts 1920px in (a second output is to its left): the
        // overlay must land on the primary's own origin, neither on its right
        // edge nor at the virtual screen's origin.
        assert_eq!(
            overlay_bounds((1920, 0, 1920, 1080), overlay),
            (1920., 0., 260., 380.)
        );
        assert_eq!(
            overlay_bounds((0, 0, 2560, 1440), overlay),
            (0., 0., 260., 380.)
        );
        // An output stacked above the primary moves the overlay down with it,
        // never sideways onto the dead zone.
        assert_eq!(
            overlay_bounds((0, 200, 1920, 1080), overlay),
            (0., 200., 260., 380.)
        );
    }

    #[test]
    fn an_envelope_event_keeps_the_speaking_state() {
        let speaking = WaifuState::Idle.transition(WaifuEvent::Speaking(true));
        assert_eq!(
            speaking.transition(WaifuEvent::Envelope(SpeechEnvelope::new(
                50,
                vec![0.0, 1.0]
            ))),
            WaifuState::Speaking
        );
    }

    /// A window on `workspace` whose tile fills `output` and has no border
    /// offset, as niri reports a fullscreen one.
    fn fullscreen(workspace: u64, output: (f64, f64)) -> PlacedWindow {
        PlacedWindow {
            workspace_id: workspace,
            tile: output,
            offset: (0., 0.),
        }
    }

    /// A tiled column on `workspace`: the output's height less the gaps, with
    /// the usual border offset.
    fn tiled(workspace: u64, output: (f64, f64)) -> PlacedWindow {
        PlacedWindow {
            workspace_id: workspace,
            tile: (1268., output.1 - 48.),
            offset: (2., 2.),
        }
    }

    #[test]
    fn fullscreen_counts_only_on_the_focused_workspace() {
        const DP1: (f64, f64) = (2560., 1080.);
        const HDMI: (f64, f64) = (1080., 1920.);
        // The user's case: another workspace's fullscreen window (a film on
        // the second monitor) is not what they are looking at.
        let windows = [fullscreen(5, HDMI), tiled(1, DP1)];
        assert!(!has_fullscreen_window(&windows, 1, DP1));
        assert!(has_fullscreen_window(&windows, 5, HDMI));
        // Tiled windows never count, whatever workspace they are on.
        assert!(!has_fullscreen_window(&[tiled(1, DP1)], 1, DP1));
        // The same tiled geometry IS fullscreen when the output is that
        // small: the rule is geometry against the output, not a size.
        assert!(has_fullscreen_window(&[fullscreen(7, HDMI)], 7, HDMI));
        assert!(!has_fullscreen_window(&[], 1, DP1));
        // A floating window dragged to fill the output still has a border
        // offset of its own when it is not fullscreen.
        let bordered = PlacedWindow {
            workspace_id: 1,
            tile: DP1,
            offset: (2., 2.),
        };
        assert!(!has_fullscreen_window(&[bordered], 1, DP1));
    }

    #[test]
    fn the_first_fullscreen_poll_does_not_move_the_overlay() {
        let mut placement = OverlayPlacement::new();
        let poll = PlacementPoll {
            fullscreen: true,
            dodge: Some((0, 0)),
            pointer: Some((1080, 370)),
            current: Some((1080, 370)),
        };
        assert_eq!(placement.poll(poll), None);
        assert!(!placement.is_dodging());
        assert_eq!(placement.poll(poll), Some((0, 0)));
        assert!(placement.is_dodging());
        // Further fullscreen polls are no-ops while the overlay stands aside.
        assert_eq!(placement.poll(poll), None);
        assert_eq!(placement.poll(poll), None);
    }

    #[test]
    fn flapping_fullscreen_never_moves_the_overlay() {
        let mut placement = OverlayPlacement::new();
        let dodge = PlacementPoll {
            fullscreen: true,
            dodge: Some((0, 0)),
            pointer: Some((1080, 370)),
            current: Some((1080, 370)),
        };
        let normal = PlacementPoll {
            fullscreen: false,
            ..dodge
        };
        // A state that never holds for two polls in a row (a splash, a
        // toggled window) must leave the overlay alone in either direction.
        for poll in [dodge, normal, dodge, normal, dodge, normal] {
            assert_eq!(placement.poll(poll), None);
        }
        assert!(!placement.is_dodging());
    }

    #[test]
    fn no_dodge_output_keeps_the_overlay_where_it_is() {
        let mut placement = OverlayPlacement::new();
        let poll = PlacementPoll {
            fullscreen: true,
            dodge: None,
            pointer: Some((1080, 370)),
            current: Some((1080, 370)),
        };
        for _ in 0..5 {
            assert_eq!(placement.poll(poll), None);
        }
        // Not dodging, so the overlay is still on the ordinary path: it must
        // not "recover" to the pointer's output later either.
        assert!(!placement.is_dodging());
        assert_eq!(
            placement.poll(PlacementPoll {
                fullscreen: false,
                pointer: Some((0, 0)),
                current: Some((1080, 370)),
                ..poll
            }),
            None
        );
    }

    #[test]
    fn leaving_fullscreen_returns_to_the_pointers_output() {
        let mut placement = OverlayPlacement::new();
        let dodge = PlacementPoll {
            fullscreen: true,
            dodge: Some((0, 0)),
            pointer: Some((1080, 370)),
            current: Some((1080, 370)),
        };
        assert_eq!(placement.poll(dodge), None);
        assert_eq!(placement.poll(dodge), Some((0, 0)));
        // The user moved the pointer while the film played: the way back is
        // where the pointer is now, not where the overlay came from.
        let back = PlacementPoll {
            fullscreen: false,
            pointer: Some((3640, 370)),
            current: Some((0, 0)),
            ..dodge
        };
        assert_eq!(placement.poll(back), None, "one poll is not recovery");
        assert!(placement.is_dodging());
        assert_eq!(placement.poll(back), Some((3640, 370)));
        assert!(!placement.is_dodging());
        assert_eq!(placement.poll(back), None);
    }

    #[test]
    fn an_unknown_pointer_output_leaves_the_overlay_on_the_dodge_output() {
        let mut placement = OverlayPlacement::new();
        let dodge = PlacementPoll {
            fullscreen: true,
            dodge: Some((0, 0)),
            pointer: None,
            current: Some((1080, 370)),
        };
        assert_eq!(placement.poll(dodge), None);
        assert_eq!(placement.poll(dodge), Some((0, 0)));
        let back = PlacementPoll {
            fullscreen: false,
            current: Some((0, 0)),
            ..dodge
        };
        assert_eq!(placement.poll(back), None);
        // Nothing knows where the pointer is: the overlay stays, and a later
        // fullscreen window dodges afresh rather than being ignored.
        assert_eq!(placement.poll(back), None);
        assert!(!placement.is_dodging());
        let again = PlacementPoll {
            fullscreen: true,
            ..back
        };
        assert_eq!(placement.poll(again), None);
        // Two agreeing polls dodge afresh; the surface is already there, so
        // there is nothing to move.
        assert_eq!(placement.poll(again), None);
        assert!(placement.is_dodging());
    }

    #[test]
    fn a_dodge_to_where_the_overlay_already_is_moves_nothing() {
        let mut placement = OverlayPlacement::new();
        let poll = PlacementPoll {
            fullscreen: true,
            dodge: Some((0, 0)),
            pointer: Some((0, 0)),
            current: Some((0, 0)),
        };
        assert_eq!(placement.poll(poll), None);
        // It reaches the dodging state all the same, so leaving fullscreen
        // still takes it back to the pointer.
        assert_eq!(placement.poll(poll), None);
        assert!(placement.is_dodging());
        let back = PlacementPoll {
            fullscreen: false,
            pointer: Some((1080, 370)),
            current: Some((0, 0)),
            ..poll
        };
        assert_eq!(placement.poll(back), None);
        assert_eq!(placement.poll(back), Some((1080, 370)));
    }

    #[test]
    fn an_unknown_current_output_still_moves_once() {
        // Before the surface knows its output, the target is where it goes.
        // Later polls must not repeat the move for the same state.
        let mut placement = OverlayPlacement::new();
        let poll = PlacementPoll {
            fullscreen: true,
            dodge: Some((0, 0)),
            pointer: Some((1080, 370)),
            current: None,
        };
        assert_eq!(placement.poll(poll), None);
        assert_eq!(placement.poll(poll), Some((0, 0)));
        assert_eq!(placement.poll(poll), None);
    }
}
