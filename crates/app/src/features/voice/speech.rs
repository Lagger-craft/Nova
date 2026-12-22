//! Serialized, cancellable reply speech (S3/F-B).
//!
//! One worker thread owns playback; newer replies replace pending speech and
//! hard-stop the active utterance, and starting a recording cancels both the
//! active utterance and any pending one. No detached thread is spawned per
//! completed answer.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Condvar, Mutex, OnceLock};

use super::{elevenlabs, is_recording, kokoro, player, push_to_talk, tts};
use crate::features::{setup::live2d, waifu};

struct Job {
    generation: u64,
    text: String,
    done: Option<Sender<()>>,
}

#[derive(Default)]
struct Pending {
    job: Option<Job>,
}

/// One latest-wins speech queue. `submit` bumps the epoch (cancelling the
/// active utterance) and replaces any pending one; `cancel` bumps the epoch
/// and drops pending speech, releasing its waiter.
pub(super) struct Sequencer {
    epoch: AtomicU64,
    pending: Mutex<Pending>,
    wake: Condvar,
}

impl Sequencer {
    const fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            pending: Mutex::new(Pending { job: None }),
            wake: Condvar::new(),
        }
    }

    fn submit(&self, text: &str, done: Option<Sender<()>>) -> u64 {
        let generation = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let previous = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            pending.job.replace(Job {
                generation,
                text: text.to_owned(),
                done,
            })
        };
        if let Some(previous) = previous
            && let Some(done) = previous.done
        {
            let _ = done.send(());
        }
        self.wake.notify_all();
        generation
    }

    fn cancel(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        let previous = self
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .job
            .take();
        if let Some(previous) = previous
            && let Some(done) = previous.done
        {
            let _ = done.send(());
        }
    }

    fn is_current(&self, generation: u64) -> bool {
        self.epoch.load(Ordering::Acquire) == generation
    }

    fn take_pending(&self) -> Option<Job> {
        self.pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .job
            .take()
    }

    fn next_job(&self) -> Job {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        loop {
            if let Some(job) = pending.job.take() {
                return job;
            }
            pending = self
                .wake
                .wait(pending)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }
}

static SEQUENCER: OnceLock<Sequencer> = OnceLock::new();
static WORKER: OnceLock<()> = OnceLock::new();

fn sequencer() -> &'static Sequencer {
    SEQUENCER.get_or_init(Sequencer::new)
}

fn ensure_worker() {
    WORKER.get_or_init(|| {
        let spawned = std::thread::Builder::new()
            .name("nova-voice-speech".into())
            .spawn(speech_loop);
        if let Err(err) = spawned {
            eprintln!("nova: could not start speech thread: {err}");
            sequencer().cancel();
        }
    });
}

fn speech_loop() {
    let seq = sequencer();
    loop {
        let job = seq.next_job();
        let generation = job.generation;
        let cancelled = || !seq.is_current(generation) || is_recording();
        if !cancelled() {
            speak_now(&job.text, &cancelled);
        }
        waifu::set_speaking(false);
        if let Some(done) = job.done {
            let _ = done.send(());
        }
    }
}

/// Speak `reply`, waiting until it finishes or is cancelled. Used by the
/// parallel-assistant round, preserving its synchronous behavior.
pub(super) fn speak_blocking(reply: &str) {
    if is_recording() {
        return;
    }
    let (done, finished) = mpsc::channel();
    enqueue(reply, Some(done));
    let _ = finished.recv();
}

/// Queue `reply` for speech without waiting. A newer reply replaces this one
/// (and cancels an active one); at most one utterance is ever spoken.
pub(super) fn speak_async(reply: &str) {
    if is_recording() {
        return;
    }
    enqueue(reply, None);
}

fn enqueue(reply: &str, done: Option<Sender<()>>) {
    if is_recording() {
        if let Some(done) = done {
            let _ = done.send(());
        }
        return;
    }
    ensure_worker();
    // Hard-stop the active utterance before making the new one visible, so
    // the worker cannot start the new playback only to be killed by it.
    player::stop_playback();
    sequencer().submit(reply, done);
    if is_recording() {
        // A recording started while this reply was being enqueued: cancel it
        // too, so it can never start after the recording ends.
        sequencer().cancel();
        player::stop_playback();
    }
}

/// Starting a recording immediately cancels active speech and pending
/// synthesis; the epoch bump makes every in-flight stage stop before playing.
pub(super) fn cancel_for_recording() {
    sequencer().cancel();
    player::stop_playback();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Provider {
    ElevenLabs,
    Kokoro,
}

/// The providers to try for one reply, in order. ElevenLabs comes first only
/// when enabled and configured; Kokoro when enabled; an empty plan is silence.
fn speech_plan(
    elevenlabs_enabled: bool,
    elevenlabs_configured: bool,
    kokoro_enabled: bool,
) -> Vec<Provider> {
    let mut plan = Vec::new();
    if elevenlabs_enabled && elevenlabs_configured {
        plan.push(Provider::ElevenLabs);
    }
    if kokoro_enabled {
        plan.push(Provider::Kokoro);
    }
    plan
}

fn speak_now(text: &str, cancelled: &(impl Fn() -> bool + ?Sized)) {
    if cancelled() {
        return;
    }
    // The file resolver already applies environment-over-file precedence per
    // field; gating it behind `config_from_env()` would drop the file's
    // voice/model whenever the env key alone is set. Resolved once so the
    // plan and the ElevenLabs arm act on the same decision.
    let elevenlabs_config = gentle_core::voice::elevenlabs::config_from_config_file();
    let plan = speech_plan(
        tts::elevenlabs_enabled(),
        elevenlabs_config.is_some(),
        tts::kokoro_enabled(),
    );
    for provider in plan {
        if cancelled() {
            return;
        }
        match provider {
            Provider::ElevenLabs => {
                // The plan offers ElevenLabs only when a key resolved.
                let Some(config) = elevenlabs_config.as_ref() else {
                    continue;
                };
                match elevenlabs::synthesize_cancellable(config, text, cancelled) {
                    Ok(samples) => {
                        if cancelled() {
                            return;
                        }
                        // The mouth opens with the audio, not through the fetch.
                        open_mouth(
                            text,
                            elevenlabs::envelope_frame_ms(),
                            &samples,
                            gentle_core::voice::elevenlabs::SAMPLE_RATE,
                        );
                        if cancelled() {
                            return;
                        }
                        if let Err(err) = elevenlabs::play_cancellable(&samples, cancelled)
                            && !cancelled()
                        {
                            eprintln!("nova: speech failed: {err}");
                        }
                        return;
                    }
                    Err(failure) => {
                        if cancelled() {
                            return;
                        }
                        eprintln!("{}", push_to_talk::remote_failure(&failure));
                    }
                }
            }
            Provider::Kokoro => {
                let tts = kokoro::KokoroTTS::new();
                let played = tts.speak_with_cancel(text, cancelled, |samples| {
                    // Synthesis just finished: open the mouth together with the audio.
                    open_mouth(
                        text,
                        kokoro::envelope_frame_ms(),
                        samples,
                        gentle_core::voice::SAMPLE_RATE,
                    );
                });
                if let Err(err) = played
                    && !cancelled()
                {
                    eprintln!("nova: speech failed: {err}");
                }
                return;
            }
        }
    }
}

/// Speaking plus its real amplitude timeline: the same frame/hop window for
/// both voices, measured at each one's sample rate. Also asks the Live2D
/// avatar to move its mouth for the same text and duration (never blocking).
fn open_mouth(text: &str, frame_ms: u64, samples: &[f32], sample_rate: u32) {
    waifu::set_speaking(true);
    waifu::set_speech_envelope(frame_ms, kokoro::frame_levels(samples));
    let duration_sec = gentle_core::live2d::speech_duration_sec(samples.len(), sample_rate);
    live2d::mirror_perform(text, duration_sec);
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::{Provider, Sequencer, speech_plan};

    #[test]
    fn newer_utterance_supersedes_pending_and_cancels_the_active_one() {
        let seq = Sequencer::new();
        let (done1, waiter1) = mpsc::channel();
        let first_generation = seq.submit("primera", Some(done1));
        assert!(seq.is_current(first_generation));
        let first = seq.take_pending().expect("the first utterance is active");
        assert_eq!(first.text, "primera");

        let (done2, waiter2) = mpsc::channel();
        let second_generation = seq.submit("segunda", Some(done2));
        assert!(
            !seq.is_current(first_generation),
            "older speech is cancelled"
        );
        assert!(seq.is_current(second_generation));
        assert!(waiter1.try_recv().is_err(), "the active job ends itself");

        let (done3, waiter3) = mpsc::channel();
        let third_generation = seq.submit("tercera", Some(done3));
        assert!(
            waiter2.try_recv().is_ok(),
            "a superseded pending waiter is released"
        );
        assert!(seq.is_current(third_generation));
        let latest = seq.take_pending().expect("latest pending utterance");
        assert_eq!(latest.text, "tercera");
        assert!(waiter3.try_recv().is_err(), "latest stays pending");
    }

    #[test]
    fn cancelling_drops_pending_speech_and_releases_its_waiter() {
        let seq = Sequencer::new();
        let (done, waiter) = mpsc::channel();
        let generation = seq.submit("cuarta", Some(done));
        assert!(seq.is_current(generation));
        seq.cancel();
        assert!(!seq.is_current(generation));
        assert!(waiter.try_recv().is_ok(), "pending waiter is released");
        assert!(seq.take_pending().is_none());
    }

    #[test]
    fn speech_plan_orders_enabled_providers_and_skips_disabled_ones() {
        assert_eq!(
            speech_plan(true, true, true),
            vec![Provider::ElevenLabs, Provider::Kokoro]
        );
        assert_eq!(speech_plan(false, true, true), vec![Provider::Kokoro]);
        assert_eq!(speech_plan(true, true, false), vec![Provider::ElevenLabs]);
        assert_eq!(speech_plan(true, false, true), vec![Provider::Kokoro]);
        assert_eq!(speech_plan(false, false, true), vec![Provider::Kokoro]);
        assert!(speech_plan(true, false, false).is_empty());
        assert!(speech_plan(false, true, false).is_empty());
        assert!(speech_plan(false, false, false).is_empty());
    }
}
