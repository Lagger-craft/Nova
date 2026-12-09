//! Push-to-talk state machine behind Nova's global hotkey (T5/S4): SUPER+Z
//! drives exactly one recording per press, with no second recording while
//! one is still active.
//!
//! Pure logic. The platform layer (GlobalShortcuts portal, X11 grab, or the
//! recording timeout) feeds [`HotkeyEvent`]s and applies the returned
//! [`HotkeyAction`] to the recorder.

/// What the input source observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// The hotkey went down. Auto-repeat is filtered by the platform layer,
    /// so this arrives once per physical press.
    Pressed,
    /// The hotkey went up.
    Released,
    /// The recording cap elapsed while the key was still held.
    Timeout,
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

    /// Advance the lifecycle with one event and return what the controller
    /// must do about it.
    pub fn handle(&mut self, event: HotkeyEvent) -> HotkeyAction {
        match (self.state, event) {
            (State::Idle, HotkeyEvent::Pressed) => {
                self.state = State::Recording;
                HotkeyAction::Start
            }
            (State::Recording, HotkeyEvent::Released | HotkeyEvent::Timeout) => {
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
