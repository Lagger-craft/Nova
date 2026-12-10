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
/// end of a push-to-talk round; `Speaking` is T7's lip-sync API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaifuEvent {
    Listening(bool),
    Speaking(bool),
}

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

/// Default time between mouth toggles while speaking.
pub const DEFAULT_MOUTH_INTERVAL_MS: u64 = 120;

/// Whether the mouth is open at `now_ms` in a toggle cycle starting at zero.
pub fn mouth_open(now_ms: u64, interval_ms: u64) -> bool {
    (now_ms / interval_ms.max(1)).is_multiple_of(2)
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
}
