//! Push-to-talk state machine behind Nova's global hotkey (T5/S4): SUPER+Z
//! drives exactly one recording per press, with no second recording while
//! one is still active.
//!
//! Two sources drive it: the hold path (GlobalShortcuts portal or X11 grab,
//! press and release) and the `--talk` toggle a compositor bind calls once
//! per key press. Both land in the same machine, so its rules — one
//! recording at a time, nothing while a round finishes — settle them.
//!
//! Pure logic. The platform layer feeds [`HotkeyEvent`]s and applies the
//! returned [`HotkeyAction`] to the recorder.

/// What the input source observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// The hotkey went down. Auto-repeat is filtered by the platform layer,
    /// so this arrives once per physical press.
    Pressed,
    /// The hotkey went up.
    Released,
    /// The recording cap elapsed while the key was still held, or (for the
    /// `--talk` toggle) while the recording the toggle started was running.
    Timeout,
    /// One `nova --talk` call: a compositor bind, so no release ever arrives.
    /// A toggle starts a recording from idle and stops a running one.
    Toggled,
}

/// What the controller must do about an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    /// Start a recording (only from idle).
    Start,
    /// Stop the active recording and finish the round (WAV + transcription).
    Stop,
    /// Nothing to do: a repeat press, a stray release, or any event while a
    /// round is already finishing.
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Recording,
    Stopping,
}

/// The push-to-talk lifecycle: idle → recording → stopping → idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushToTalk {
    state: State,
}

impl PushToTalk {
    pub const fn new() -> Self {
        Self { state: State::Idle }
    }

    /// Whether a recording is currently active.
    pub const fn is_recording(&self) -> bool {
        matches!(self.state, State::Recording)
    }

    /// The stop finished (the WAV is finalized and the round is over):
    /// return to idle so the next press can start again.
    pub const fn finished(&mut self) {
        if matches!(self.state, State::Stopping) {
            self.state = State::Idle;
        }
    }

    /// The recorder never started (a missing microphone, a device error):
    /// the event left nothing recording, so return to idle and let a later
    /// press try again. A round already finishing stays busy.
    pub const fn start_failed(&mut self) {
        if matches!(self.state, State::Recording) {
            self.state = State::Idle;
        }
    }

    /// Advance the lifecycle with one event and return what the controller
    /// must do about it.
    pub fn handle(&mut self, event: HotkeyEvent) -> HotkeyAction {
        match (self.state, event) {
            // A held key and a `--talk` toggle both start the recording from
            // idle, so the two sources share every rule below.
            (State::Idle, HotkeyEvent::Pressed | HotkeyEvent::Toggled) => {
                self.state = State::Recording;
                HotkeyAction::Start
            }
            (
                State::Recording,
                HotkeyEvent::Released | HotkeyEvent::Timeout | HotkeyEvent::Toggled,
            ) => {
                self.state = State::Stopping;
                HotkeyAction::Stop
            }
            // A repeat press, a stray release, or any event while the round
            // is finishing: never a second recorder.
            _ => HotkeyAction::Ignore,
        }
    }
}

impl Default for PushToTalk {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> PushToTalk {
        PushToTalk::new()
    }

    #[test]
    fn first_press_starts_a_recording() {
        let mut m = machine();
        assert_eq!(m.handle(HotkeyEvent::Pressed), HotkeyAction::Start);
        assert!(m.is_recording());
    }

    #[test]
    fn one_trigger_per_press_ignores_repeats() {
        let mut m = machine();
        assert_eq!(m.handle(HotkeyEvent::Pressed), HotkeyAction::Start);
        // Auto-repeat or a second physical press while still held.
        assert_eq!(m.handle(HotkeyEvent::Pressed), HotkeyAction::Ignore);
        assert_eq!(m.handle(HotkeyEvent::Pressed), HotkeyAction::Ignore);
        assert!(m.is_recording());
    }

    #[test]
    fn release_stops_the_recording() {
        let mut m = machine();
        m.handle(HotkeyEvent::Pressed);
        assert_eq!(m.handle(HotkeyEvent::Released), HotkeyAction::Stop);
        assert!(!m.is_recording());
    }

    #[test]
    fn timeout_stops_a_recording_held_past_the_cap() {
        let mut m = machine();
        m.handle(HotkeyEvent::Pressed);
        assert_eq!(m.handle(HotkeyEvent::Timeout), HotkeyAction::Stop);
        assert!(!m.is_recording());
        // The key is still held: its later release must not stop twice.
        assert_eq!(m.handle(HotkeyEvent::Released), HotkeyAction::Ignore);
    }

    #[test]
    fn stray_release_is_ignored() {
        let mut m = machine();
        assert_eq!(m.handle(HotkeyEvent::Released), HotkeyAction::Ignore);
        assert_eq!(m.handle(HotkeyEvent::Timeout), HotkeyAction::Ignore);
        assert!(!m.is_recording());
    }

    #[test]
    fn no_second_recording_while_a_round_finishes() {
        let mut m = machine();
        m.handle(HotkeyEvent::Pressed);
        m.handle(HotkeyEvent::Released); // → stopping
        // The user taps the hotkey again while transcription runs.
        assert_eq!(m.handle(HotkeyEvent::Pressed), HotkeyAction::Ignore);
        assert_eq!(m.handle(HotkeyEvent::Released), HotkeyAction::Ignore);
        assert_eq!(m.handle(HotkeyEvent::Timeout), HotkeyAction::Ignore);
        m.finished();
        assert_eq!(m.handle(HotkeyEvent::Pressed), HotkeyAction::Start);
    }

    /// The `--talk` toggle (niri's `Mod+Z` bind) is one press per call, so it
    /// needs no release: the first call starts, the second stops and runs
    /// the round.
    #[test]
    fn a_toggle_starts_a_recording_and_the_next_toggle_stops_it() {
        let mut m = machine();
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Start);
        assert!(m.is_recording());
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Stop);
        assert!(!m.is_recording());
    }

    /// A toggle that arrives while a round is mid-flight is dropped, exactly
    /// like today's second press.
    #[test]
    fn a_toggle_during_a_round_is_dropped() {
        let mut m = machine();
        m.handle(HotkeyEvent::Toggled);
        m.handle(HotkeyEvent::Toggled); // → stopping, the round runs
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Ignore);
        m.finished();
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Start);
    }

    /// S1: the recording cap still stops a toggle-started recording, and that
    /// stop runs the round the way a release does.
    #[test]
    fn the_recording_cap_stops_a_toggle_recording_and_runs_its_round() {
        let mut m = machine();
        m.handle(HotkeyEvent::Toggled);
        assert_eq!(m.handle(HotkeyEvent::Timeout), HotkeyAction::Stop);
        assert!(!m.is_recording());
        assert_eq!(
            m.handle(HotkeyEvent::Toggled),
            HotkeyAction::Ignore,
            "mid-round"
        );
        m.finished();
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Start);
    }

    /// S3: a start that failed (no microphone) leaves nothing recording, so
    /// the machine goes back to idle and a later press can start again.
    #[test]
    fn a_failed_start_returns_to_idle_and_the_next_toggle_tries_again() {
        let mut m = machine();
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Start);
        m.start_failed();
        assert!(!m.is_recording());
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Start);
    }

    /// S3 never cuts a round short: only a recording that failed to start
    /// returns to idle.
    #[test]
    fn a_failed_start_does_not_open_the_round_early() {
        let mut m = machine();
        m.handle(HotkeyEvent::Pressed);
        m.handle(HotkeyEvent::Released); // → stopping
        m.start_failed();
        assert_eq!(
            m.handle(HotkeyEvent::Toggled),
            HotkeyAction::Ignore,
            "still finishing the round"
        );
        m.finished();
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Start);
    }

    /// Coexistence: a held key (portal or X11 grab) and the toggle drive the
    /// same machine. Whichever asks first owns the recording; the other stops
    /// it instead of starting a second one.
    #[test]
    fn a_toggle_stops_a_recording_the_held_key_started() {
        let mut m = machine();
        assert_eq!(m.handle(HotkeyEvent::Pressed), HotkeyAction::Start);
        assert_eq!(m.handle(HotkeyEvent::Toggled), HotkeyAction::Stop);
        // The key is still held: its release must not stop twice.
        assert_eq!(m.handle(HotkeyEvent::Released), HotkeyAction::Ignore);
    }

    #[test]
    fn finished_only_leaves_the_stopping_state() {
        let mut m = machine();
        m.finished(); // idle: no-op
        m.handle(HotkeyEvent::Pressed);
        m.finished(); // recording: no-op, the round is not over yet
        assert!(m.is_recording());
        m.handle(HotkeyEvent::Released);
        m.finished();
        assert!(!m.is_recording());
        assert_eq!(m.handle(HotkeyEvent::Pressed), HotkeyAction::Start);
    }
}
