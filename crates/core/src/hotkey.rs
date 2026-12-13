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

use std::time::Duration;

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

/// How long the X11 grab waits for the press that X puts behind an auto-repeat
/// release.
///
/// With detectable auto-repeat off — the X server and XWayland default — a
/// held key produces `KeyRelease`/`KeyPress` pairs, and the server queues both
/// halves in the same tick. XWayland does not repeat on its own: it hands the
/// compositor's `repeat_info` to the X server's repeat controls
/// (`repeat_interval = 1000 / rate`, `XkbSetRepeatKeys(… AutoRepeatModeOn)`), so
/// niri's default 25/s arrives as a 40 ms interval. This window has to outlast
/// any standard rate, with room for a client that reads the two halves apart:
/// 100 ms covers 10/s and faster.
pub const X11_REPEAT_WINDOW: Duration = Duration::from_millis(100);

/// One key event the X11 grab read, reduced to what its repeat filter needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11Key {
    Press { keycode: u32 },
    Release { keycode: u32 },
}

/// What one event of the X11 grab means for push-to-talk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11Decision {
    /// Not the grabbed key: nothing to report.
    Ignore,
    /// The press of one physical hold.
    Press,
    /// A physical release: the hold ended, so the round runs.
    Release,
    /// One half of X's auto-repeat pair: the key is still held, so neither
    /// half reaches the state machine.
    Repeat,
}

/// Classify one event of the X11 grab, where `peeked` is the first event the
/// connection had queued behind it (read within [`X11_REPEAT_WINDOW`]).
///
/// X reports auto-repeat as a `KeyRelease` on the grabbed keycode immediately
/// followed by a `KeyPress` on it, and that pair is the only sign a hold went on
/// repeating. The pair is matched on keycode and order alone, never on the
/// timestamp: which time each half carries is the server's business (both get
/// the repeat tick when it generates them together, but nothing in the protocol
/// promises that), and a hotkey that stops working when a server stamps them
/// differently would toggle the recording on every repeat. A press behind a
/// release that is something else is a press of its own, and so is the release
/// that precedes a physical re-press.
pub fn x11_decision(grabbed: u32, event: X11Key, peeked: Option<X11Key>) -> X11Decision {
    let keycode = match event {
        X11Key::Press { keycode } => {
            return if keycode == grabbed {
                X11Decision::Press
            } else {
                X11Decision::Ignore
            };
        }
        X11Key::Release { keycode } => keycode,
    };
    if keycode != grabbed {
        return X11Decision::Ignore;
    }
    match peeked {
        Some(X11Key::Press { keycode }) if keycode == grabbed => X11Decision::Repeat,
        _ => X11Decision::Release,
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

    /// The keycode the test layouts map to Z.
    const Z: u32 = 52;

    /// Replay one X11 connection's events the way the grab reads them: the
    /// event that follows a release is the one the peek finds, provided it
    /// arrived inside [`X11_REPEAT_WINDOW`]; anything a release does not consume
    /// is read on its own turn. Each entry is the gap since the previous event.
    fn x11_stream(grabbed: u32, events: &[(Duration, X11Key)]) -> Vec<HotkeyEvent> {
        let mut out = Vec::new();
        let mut index = 0;
        while index < events.len() {
            let (_, event) = events[index];
            index += 1;
            let peeked = match (event, events.get(index)) {
                (X11Key::Release { .. }, Some((gap, next))) if *gap <= X11_REPEAT_WINDOW => {
                    Some(*next)
                }
                _ => None,
            };
            match x11_decision(grabbed, event, peeked) {
                X11Decision::Press => out.push(HotkeyEvent::Pressed),
                X11Decision::Release => out.push(HotkeyEvent::Released),
                // The pair is dropped whole: the press the peek found was its
                // second half, so it is never read on its own.
                X11Decision::Repeat => index += 1,
                X11Decision::Ignore => {}
            }
        }
        out
    }

    /// A hold as X reports it with detectable auto-repeat off: one press, then
    /// a release/press pair every `period` until the key really comes up.
    fn x11_hold(repeats: usize, period: Duration) -> Vec<(Duration, X11Key)> {
        let mut events = vec![(Duration::ZERO, X11Key::Press { keycode: Z })];
        for _ in 0..repeats {
            events.push((period, X11Key::Release { keycode: Z }));
            events.push((Duration::ZERO, X11Key::Press { keycode: Z }));
        }
        events.push((period, X11Key::Release { keycode: Z }));
        events
    }

    /// S5(a): holding the hotkey must never toggle listening. Every repeat pair
    /// X queues between the press and the release leaves the machine alone, so
    /// the hold is exactly one round — with the recording that was held, not a
    /// millisecond of it.
    #[test]
    fn x11_auto_repeat_pairs_never_toggle_listening() {
        let events = x11_hold(10, Duration::from_millis(40));
        assert_eq!(
            x11_stream(Z, &events),
            vec![HotkeyEvent::Pressed, HotkeyEvent::Released],
            "{events:?}"
        );

        // And the machine agrees: a start and one stop, never a second start.
        let mut m = machine();
        let actions: Vec<_> = x11_stream(Z, &events)
            .into_iter()
            .map(|event| m.handle(event))
            .collect();
        assert_eq!(actions, vec![HotkeyAction::Start, HotkeyAction::Stop]);
    }

    /// The pair is dropped on keycode and order, not on a timestamp: a repeat
    /// chain whose halves are stamped differently is still one hold.
    #[test]
    fn x11_repeats_are_one_hold_whatever_the_timestamps() {
        // Shape A: the pair is queued together, as this XWayland delivers it.
        let queued_together = x11_hold(3, Duration::from_millis(40));
        // Shape B: the press reaches the client one repeat later, so only the
        // peek window can still pair it.
        let mut spread = vec![(Duration::ZERO, X11Key::Press { keycode: Z })];
        for _ in 0..3 {
            spread.push((Duration::from_millis(40), X11Key::Release { keycode: Z }));
            spread.push((Duration::from_millis(40), X11Key::Press { keycode: Z }));
        }
        spread.push((Duration::from_millis(40), X11Key::Release { keycode: Z }));

        for events in [queued_together, spread] {
            assert_eq!(
                x11_stream(Z, &events),
                vec![HotkeyEvent::Pressed, HotkeyEvent::Released],
                "{events:?}"
            );
        }
    }

    /// The release that ends a chain is not a repeat: it is the only event that
    /// stops the recording, and it stops it once.
    #[test]
    fn x11_the_release_that_ends_a_hold_stops_it_once() {
        let mut events = x11_hold(6, Duration::from_millis(40));
        // Drop the trailing release and put it back alone, long after the last
        // repeat press: nothing is queued behind it, so it is physical.
        events.pop();
        events.push((Duration::from_millis(300), X11Key::Release { keycode: Z }));

        let stream = x11_stream(Z, &events);
        assert_eq!(
            stream,
            vec![HotkeyEvent::Pressed, HotkeyEvent::Released],
            "{events:?}"
        );
        assert_eq!(
            stream
                .iter()
                .filter(|event| **event == HotkeyEvent::Released)
                .count(),
            1
        );
    }

    /// A quick double tap is two holds: once nothing follows the first release
    /// inside the window, the next press starts a second round.
    #[test]
    fn x11_a_quick_double_tap_is_two_rounds() {
        let events = [
            (Duration::ZERO, X11Key::Press { keycode: Z }),
            (Duration::from_millis(60), X11Key::Release { keycode: Z }),
            (Duration::from_millis(200), X11Key::Press { keycode: Z }),
            (Duration::from_millis(60), X11Key::Release { keycode: Z }),
        ];
        assert_eq!(
            x11_stream(Z, &events),
            vec![
                HotkeyEvent::Pressed,
                HotkeyEvent::Released,
                HotkeyEvent::Pressed,
                HotkeyEvent::Released,
            ]
        );
    }

    /// Only the grabbed key's own press completes a pair: a different key pressed
    /// behind the release leaves the release physical.
    #[test]
    fn x11_a_press_of_another_key_does_not_pair_a_release() {
        let events = [
            (Duration::ZERO, X11Key::Press { keycode: Z }),
            (Duration::from_millis(40), X11Key::Release { keycode: Z }),
            (Duration::ZERO, X11Key::Press { keycode: 38 }),
        ];
        assert_eq!(
            x11_stream(Z, &events),
            vec![HotkeyEvent::Pressed, HotkeyEvent::Released]
        );
        assert_eq!(
            x11_decision(
                Z,
                X11Key::Release { keycode: Z },
                Some(X11Key::Press { keycode: 38 })
            ),
            X11Decision::Release
        );
    }

    /// A lone release is the key coming up, and a press behind it from a key the
    /// grab does not own stays ignored.
    #[test]
    fn x11_events_of_other_keys_are_ignored() {
        assert_eq!(
            x11_decision(Z, X11Key::Press { keycode: Z }, None),
            X11Decision::Press
        );
        assert_eq!(
            x11_decision(Z, X11Key::Release { keycode: Z }, None),
            X11Decision::Release
        );
        assert_eq!(
            x11_decision(Z, X11Key::Release { keycode: 38 }, None),
            X11Decision::Ignore
        );
        assert_eq!(
            x11_decision(Z, X11Key::Press { keycode: 38 }, None),
            X11Decision::Ignore
        );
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
