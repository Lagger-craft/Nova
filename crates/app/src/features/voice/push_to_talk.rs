//! SUPER+Z push-to-talk wiring (T5/S4) and T7's voice round loop: the global
//! hotkey owns the recorder; one background thread per completed press runs
//! transcribe → LLM → TTS, so neither the hotkey nor the GPUI thread blocks.
//!
//! The same machine also takes `nova --talk`: a compositor bind (`Mod+Z {
//! spawn "nova-desktop" "--talk"; }`) calls the app once per key press, so
//! the recording becomes a toggle there — no release ever arrives. Both
//! sources feed one queue and one thread owns the machine and the recorder,
//! so they serialize: whichever asks first owns the recording, the other
//! stops it, and a mid-round request is dropped exactly like a second press.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use gentle_core::hotkey::{HotkeyAction, HotkeyEvent, PushToTalk};
use gentle_core::voice::{VoiceError, config_from_env};
use gpui_kit::App;

use super::{elevenlabs, kokoro, stt, turn};
use crate::features::waifu;

/// The transcript of the last completed round, for T7 to consume.
static LAST_TRANSCRIPT: Mutex<Option<String>> = Mutex::new(None);

/// One round at a time: a second SUPER+Z while the LLM or TTS is running
/// must not start a parallel request.
static ROUND_BUSY: AtomicBool = AtomicBool::new(false);

/// The catalog keys of the round's notices (`crates/core/locales/*.json`):
/// the window resolves them in the interface language, so a round that ends
/// early says why in the language the user reads.
const RECORDING_FAILED: &str = "voice.notice.recording_failed";
const TRANSCRIPTION_FAILED: &str = "voice.notice.transcription_failed";
const NO_SPEECH: &str = "voice.notice.no_speech";
const LLM_FAILED: &str = "voice.notice.llm_failed";

/// What one round produced: the turn the window injects into the
/// conversation, or the notice it shows. Every way a round can end early
/// publishes a notice, so a press never disappears without a trace.
#[derive(Debug, PartialEq)]
pub enum VoiceOutcome {
    Turn {
        user: String,
        reply: String,
    },
    /// `key` names the text in the locale catalog; `detail` is the raw
    /// diagnostic appended to it, empty when the text stands alone.
    Notice {
        key: &'static str,
        detail: String,
    },
}

type TurnChannel = (
    async_channel::Sender<VoiceOutcome>,
    Mutex<Option<async_channel::Receiver<VoiceOutcome>>>,
);
static TURNS: OnceLock<TurnChannel> = OnceLock::new();

/// A round's history request, answered by the window with the active
/// session's JSONL text. The reply is a std mpsc channel so the round
/// thread can wait for it with a deadline.
type HistoryReply = std::sync::mpsc::Sender<String>;
type HistoryChannel = (
    async_channel::Sender<HistoryReply>,
    Mutex<Option<async_channel::Receiver<HistoryReply>>>,
);
static HISTORY: OnceLock<HistoryChannel> = OnceLock::new();

/// How long a round waits for the window's answer before it talks to the
/// model without history: a closed or busy window must not stall the voice.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(2);

fn history() -> &'static HistoryChannel {
    HISTORY.get_or_init(|| {
        let (tx, rx) = async_channel::unbounded();
        (tx, Mutex::new(Some(rx)))
    })
}

fn turns() -> &'static TurnChannel {
    TURNS.get_or_init(|| {
        let (tx, rx) = async_channel::unbounded();
        (tx, Mutex::new(Some(rx)))
    })
}

/// The GPUI side takes the receiving end once, at startup.
pub fn subscribe_turns() -> Option<async_channel::Receiver<VoiceOutcome>> {
    turns().1.lock().ok()?.take()
}

fn publish(outcome: VoiceOutcome) {
    let _ = turns().0.try_send(outcome);
}

/// The GPUI side takes the receiving end once, at startup.
pub fn subscribe_history() -> Option<async_channel::Receiver<HistoryReply>> {
    history().1.lock().ok()?.take()
}

/// The active session's history, asked of the window right before the
/// model is called: the first press and every later session switch see the
/// conversation as it is at that moment. A window that cannot answer
/// leaves the round without history instead of blocking it.
fn history_text() -> String {
    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
    if history().0.try_send(reply_tx).is_err() {
        return String::new();
    }
    reply_rx.recv_timeout(HISTORY_TIMEOUT).unwrap_or_default()
}

fn claim_round(slot: &AtomicBool) -> bool {
    slot.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

fn release_round(slot: &AtomicBool) {
    slot.store(false, Ordering::Release);
}

fn round_busy() -> bool {
    ROUND_BUSY.load(Ordering::Acquire)
}

/// Held from the moment a press is accepted until its round thread exits.
struct RoundGuard;

impl RoundGuard {
    fn claim() -> Option<Self> {
        claim_round(&ROUND_BUSY).then_some(Self)
    }
}

impl Drop for RoundGuard {
    fn drop(&mut self) {
        release_round(&ROUND_BUSY);
    }
}

/// The transcript the hotkey last produced, if any. Taking it clears it, so
/// a later round never replays an older one.
pub fn last_transcript() -> Option<String> {
    LAST_TRANSCRIPT.lock().ok().and_then(|slot| slot.clone())
}

/// Names the toggle-started recording whose cap timer is armed. A timer only
/// fires while its own recording is the one running, so the stale timer of a
/// toggle that already stopped can't cut a later recording short.
static TOGGLE_CAP: AtomicU64 = AtomicU64::new(0);

/// Everything both trigger sources share: the machine, the recorder it owns,
/// and the recording cap the toggle path has to time itself.
struct Voice {
    machine: PushToTalk,
    recorder: Option<stt::Recorder>,
    cap: Duration,
    events: async_channel::Sender<HotkeyEvent>,
}

/// Register SUPER+Z and take `nova --talk` toggles. Voice off
/// (`NOVA_VOICE=0`) or an invalid voice configuration means no grab and no
/// toggle at all.
pub fn init(cx: &mut App) {
    waifu::ensure_bridge(cx);
    let config = match config_from_env() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("nova: voice configuration invalid ({err}); SUPER+Z stays off");
            return;
        }
    };
    if !config.enabled {
        return;
    }
    let cap = Duration::from_secs_f32(config.max_seconds.max(1.0));
    // One queue, two sources: the hold path's listener thread and the toggles
    // the instance socket forwards from `nova --talk`. The thread below owns
    // the machine and the recorder, so the two never race for them.
    let (events, inbox) = async_channel::unbounded::<HotkeyEvent>();
    crate::platform::hotkey::listen(cap, {
        let events = events.clone();
        move |event| {
            let _ = events.send_blocking(event);
        }
    });
    if let Some(toggles) = crate::platform::instance::subscribe_talk() {
        let events = events.clone();
        let spawned = std::thread::Builder::new()
            .name("nova-voice-toggle".into())
            .spawn(move || {
                while toggles.recv_blocking().is_ok() {
                    if events.send_blocking(HotkeyEvent::Toggled).is_err() {
                        return;
                    }
                }
            });
        if let Err(err) = spawned {
            eprintln!("nova: could not start the talk toggle thread: {err}");
        }
    }
    let mut voice = Voice {
        machine: PushToTalk::new(),
        recorder: None,
        cap,
        events,
    };
    let spawned = std::thread::Builder::new()
        .name("nova-voice".into())
        .spawn(move || {
            while let Ok(event) = inbox.recv_blocking() {
                voice.dispatch(event);
            }
        });
    if let Err(err) = spawned {
        eprintln!("nova: could not start the voice trigger thread: {err}");
    }
}

impl Voice {
    /// One event from either source. A press, a release, a cap timeout and a
    /// toggle all pass through here, one at a time.
    fn dispatch(&mut self, event: HotkeyEvent) {
        // Stay in Stopping until the whole round is over; events arriving
        // during it are ignored rather than starting a second recorder.
        if !round_busy() {
            self.machine.finished();
        }
        match self.machine.handle(event) {
            HotkeyAction::Start => {
                waifu::set_listening(true);
                match stt::start_recording(&wav_path(), None) {
                    Ok(started) => {
                        self.recorder = Some(started);
                        // A toggle holds no key for the platform layer to
                        // time, so its cap comes from here (S1).
                        if event == HotkeyEvent::Toggled {
                            arm_cap(self.cap, self.events.clone());
                        }
                    }
                    Err(err) => {
                        eprintln!("nova: could not start recording: {err}");
                        // S3: nothing is recording, so the machine returns to
                        // idle and a later press can start again.
                        self.machine.start_failed();
                        waifu::set_listening(false);
                    }
                }
            }
            HotkeyAction::Stop => {
                // A failed start leaves nothing to stop and no round to run.
                if let Some(started) = self.recorder.take() {
                    finish(started);
                }
                // Its cap timer, if any, is now stale.
                disarm_cap();
                waifu::set_listening(false);
            }
            HotkeyAction::Ignore => {}
        }
    }
}

/// The recording cap of a toggle-started recording (S1). The platform layer
/// times a held key only, and a toggle has none, so the cap for the `--talk`
/// path is armed here; it stops the recording and runs its round exactly like
/// a release does.
fn arm_cap(cap: Duration, events: async_channel::Sender<HotkeyEvent>) {
    let generation = TOGGLE_CAP.fetch_add(1, Ordering::AcqRel) + 1;
    let spawned = std::thread::Builder::new()
        .name("nova-voice-cap".into())
        .spawn(move || {
            std::thread::sleep(cap);
            // Only the recording this timer was armed for: a stop bumped the
            // generation, and so did a later toggle's own timer.
            if TOGGLE_CAP.load(Ordering::Acquire) == generation {
                let _ = events.send_blocking(HotkeyEvent::Timeout);
            }
        });
    if let Err(err) = spawned {
        eprintln!("nova: could not start the recording cap thread: {err}");
    }
}

fn disarm_cap() {
    TOGGLE_CAP.fetch_add(1, Ordering::AcqRel);
}

/// Hand the recording to a dedicated round thread. The guard is dropped
/// there, whether the round succeeds or fails.
fn finish(recorder: stt::Recorder) {
    let Some(guard) = RoundGuard::claim() else {
        eprintln!("nova: a voice round is still running; dropping this press");
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("nova-voice-round".into())
        .spawn(move || {
            let _guard = guard;
            run_round(recorder);
        });
    if let Err(err) = spawned {
        eprintln!("nova: could not start the voice round thread: {err}");
    }
}

/// Stop and transcribe off the hotkey thread, then take the LLM turn and
/// speak the reply. Every way the round ends early publishes the notice the
/// window shows (and keeps the diagnostic on the console): the waifu still
/// returns to idle and the guard still opens for the next press.
fn run_round(recorder: stt::Recorder) {
    let wav = match stage(recorder.stop(), RECORDING_FAILED) {
        Ok(wav) => wav,
        Err(notice) => return publish_failure(notice),
    };
    let text = match stage(stt::transcribe(&wav), TRANSCRIPTION_FAILED) {
        Ok(text) => text,
        Err(notice) => return publish_failure(notice),
    };
    let prompt = match prompt(text) {
        Ok(prompt) => prompt,
        Err(notice) => return publish_failure(notice),
    };
    if let Ok(mut slot) = LAST_TRANSCRIPT.lock() {
        *slot = Some(prompt.clone());
    }
    eprintln!("nova: {prompt}");

    let config_path = gentle_core::llm::default_config_path();
    let reply = turn::round(&history_text(), &prompt, &config_path).map_err(|err| err.to_string());
    match outcome(prompt, reply) {
        VoiceOutcome::Turn { user, reply } => {
            eprintln!("nova: {reply}");
            publish(VoiceOutcome::Turn {
                user,
                reply: reply.clone(),
            });
            speak_reply(&reply);
        }
        notice => publish_failure(notice),
    }
}

/// A failed stage becomes the notice the window shows — never silence.
/// `key` names the text in the locale catalog; the error is its detail.
fn stage<T>(result: Result<T, VoiceError>, key: &'static str) -> Result<T, VoiceOutcome> {
    result.map_err(|err| VoiceOutcome::Notice {
        key,
        detail: err.to_string(),
    })
}

/// What a finished transcription gives the model: its words, or the notice
/// for a recording that has none. Silence and voxtype's no-speech verdict
/// both land here, so a press that captured nothing still says so.
fn prompt(text: String) -> Result<String, VoiceOutcome> {
    if text.trim().is_empty() {
        Err(VoiceOutcome::Notice {
            key: NO_SPEECH,
            detail: String::new(),
        })
    } else {
        Ok(text)
    }
}

/// The round's result: the turn to inject, or the notice for a reply the
/// model did not produce.
fn outcome(user: String, reply: Result<String, String>) -> VoiceOutcome {
    match reply {
        Ok(reply) => VoiceOutcome::Turn { user, reply },
        Err(detail) => VoiceOutcome::Notice {
            key: LLM_FAILED,
            detail,
        },
    }
}

/// Publish a notice the window shows and keep its diagnostic on the
/// console: a round that ends early still has to tell the user why.
fn publish_failure(notice: VoiceOutcome) {
    if let VoiceOutcome::Notice { key, detail } = &notice {
        if detail.is_empty() {
            eprintln!("nova: voice round notice {key}");
        } else {
            eprintln!("nova: voice round notice {key}: {detail}");
        }
    }
    publish(notice);
}

/// Speak the reply: ElevenLabs when a key is configured, Kokoro otherwise.
/// Both of them publish the amplitude envelope of the samples they are about
/// to play, so the mouth follows whichever voice spoke. A failing ElevenLabs
/// call says why on the console and falls back to Kokoro instead of going
/// silent. Without a key nothing changes: Kokoro speaks, exactly as today.
fn speak_reply(reply: &str) {
    if let Some(config) = elevenlabs::config_from_env() {
        match elevenlabs::synthesize(&config, reply) {
            Ok(samples) => {
                // The mouth opens with the audio, not through the fetch.
                open_mouth(elevenlabs::envelope_frame_ms(), &samples);
                if let Err(err) = elevenlabs::play(&samples) {
                    eprintln!("nova: speech failed: {err}");
                }
                waifu::set_speaking(false);
                return;
            }
            Err(failure) => {
                eprintln!("{}", remote_failure(&failure));
            }
        }
    }
    let tts = kokoro::KokoroTTS::new();
    let played = tts.speak_with(reply, |samples| {
        // Synthesis just finished: open the mouth together with the audio
        // instead of flapping it through the whole synthesis delay.
        open_mouth(kokoro::envelope_frame_ms(), samples);
    });
    if let Err(err) = played {
        eprintln!("nova: speech failed: {err}");
    }
    waifu::set_speaking(false);
}

/// Speaking plus its real amplitude timeline: the same frame/hop window for
/// both voices, measured at each one's sample rate.
fn open_mouth(frame_ms: u64, samples: &[f32]) {
    waifu::set_speaking(true);
    waifu::set_speech_envelope(frame_ms, kokoro::frame_levels(samples));
}

/// The console line a failed remote call prints before Kokoro speaks the same
/// reply: the reason is the classifier's own words (status and fixed phrases,
/// never the server's body), and it says which voice takes over.
fn remote_failure(failure: &gentle_core::voice::elevenlabs::SpeechFailure) -> String {
    format!("nova: elevenlabs speech failed ({failure}); using kokoro")
}

/// The round's WAV: one stable path in the runtime dir, so each round
/// replaces the previous file instead of piling up.
fn wav_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("nova-push-to-talk.wav")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    #[test]
    fn only_one_round_can_be_claimed_at_a_time() {
        let busy = AtomicBool::new(false);
        assert!(claim_round(&busy));
        assert!(!claim_round(&busy));
        release_round(&busy);
        assert!(claim_round(&busy));
        release_round(&busy);
    }

    #[test]
    fn a_failed_stage_is_a_notice_with_its_catalog_key() {
        let failed = stage::<PathBuf>(Err(VoiceError::new("pw-record died")), RECORDING_FAILED);
        assert_eq!(
            failed.unwrap_err(),
            VoiceOutcome::Notice {
                key: "voice.notice.recording_failed",
                detail: "pw-record died".to_owned(),
            }
        );
        let failed = stage::<String>(
            Err(VoiceError::new("voxtype exited 1")),
            TRANSCRIPTION_FAILED,
        );
        assert_eq!(
            failed.unwrap_err(),
            VoiceOutcome::Notice {
                key: "voice.notice.transcription_failed",
                detail: "voxtype exited 1".to_owned(),
            }
        );
        assert_eq!(
            stage(Ok("wav".to_owned()), RECORDING_FAILED).unwrap(),
            "wav"
        );
    }

    #[test]
    fn a_recording_without_speech_is_a_notice_not_silence() {
        // `stt::transcribe` already turns voxtype's no-speech notice into "",
        // so this layer only has to treat a blank transcript as silence.
        for silent in ["", "   \n"] {
            assert_eq!(
                prompt(silent.to_owned()).unwrap_err(),
                VoiceOutcome::Notice {
                    key: "voice.notice.no_speech",
                    detail: String::new(),
                },
                "for {silent:?}"
            );
        }
        assert_eq!(prompt("hola".to_owned()).unwrap(), "hola");
    }

    #[test]
    fn a_good_round_is_the_turn_and_a_failed_reply_is_a_notice() {
        assert_eq!(
            outcome("pregunta".to_owned(), Ok("respuesta".to_owned())),
            VoiceOutcome::Turn {
                user: "pregunta".to_owned(),
                reply: "respuesta".to_owned(),
            }
        );
        assert_eq!(
            outcome("pregunta".to_owned(), Err("connection refused".to_owned())),
            VoiceOutcome::Notice {
                key: "voice.notice.llm_failed",
                detail: "connection refused".to_owned(),
            }
        );
    }

    #[test]
    fn a_failed_remote_call_is_reported_before_kokoro_takes_over() {
        let line = remote_failure(&gentle_core::voice::elevenlabs::SpeechFailure::new(
            Some(401),
            "HTTP 401 (unauthorized — ELEVENLABS_API_KEY must have the Text to Speech permission)",
        ));
        assert_eq!(
            line,
            "nova: elevenlabs speech failed (HTTP 401 (unauthorized — ELEVENLABS_API_KEY must have the Text to Speech permission)); using kokoro"
        );
        assert!(
            line.contains("using kokoro"),
            "the reply is never left silent: {line}"
        );
    }

    #[test]
    fn round_guard_releases_the_busy_slot_when_dropped() {
        let guard = RoundGuard::claim().expect("first claim");
        assert!(round_busy());
        assert!(RoundGuard::claim().is_none());
        drop(guard);
        assert!(!round_busy());
        drop(RoundGuard::claim().expect("claim after drop"));
    }

    /// The round asks the window for history when it is about to call the
    /// model — never from a source installed after an earlier turn — and a
    /// window that cannot answer costs the round its history, not its run.
    #[test]
    fn history_is_asked_for_at_round_time() {
        let requests = subscribe_history().expect("the history channel");
        let answering = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok(reply) = requests.recv_blocking() else {
                    break;
                };
                let _ = reply.send("sesión previa".to_owned());
            }
            requests
        });
        assert_eq!(history_text(), "sesión previa");
        assert_eq!(history_text(), "sesión previa", "every round asks again");
        drop(answering.join().expect("the answering thread"));
        assert_eq!(
            history_text(),
            "",
            "no window means no history, never a wait"
        );
    }
}
