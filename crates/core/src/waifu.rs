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
}
