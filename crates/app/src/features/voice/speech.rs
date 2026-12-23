//! Serialized, cancellable reply speech (S3/F-B).
//!
//! One worker thread owns playback; newer replies replace pending speech and
//! hard-stop the active utterance, and starting a recording cancels both the
//! active utterance and any pending one. No detached thread is spawned per
//! completed answer.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Condvar, Mutex, OnceLock};

use super::{elevenlabs, is_recording, kokoro, player, push_to_talk, tts, xtts};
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
    Xtts,
    ElevenLabs,
    Kokoro,
}

/// The providers to try for one reply, in order (S5): local XTTS (opt-in)
/// first, then ElevenLabs when enabled and configured, then Kokoro. An empty
/// plan is silence.
fn speech_plan(
    xtts_enabled: bool,
    elevenlabs_enabled: bool,
    elevenlabs_configured: bool,
    kokoro_enabled: bool,
) -> Vec<Provider> {
    let mut plan = Vec::new();
    if xtts_enabled {
        plan.push(Provider::Xtts);
    }
    if elevenlabs_enabled && elevenlabs_configured {
        plan.push(Provider::ElevenLabs);
    }
    if kokoro_enabled {
        plan.push(Provider::Kokoro);
    }
    plan
}

fn is_reference_audio(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".wav") || lower.ends_with(".mp3")
}

/// The `.wav`/`.mp3` files currently in `dir`, sorted alphabetically; a
/// missing or unreadable folder has none.
fn list_reference_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (entry.path().is_file() && is_reference_audio(&name)).then_some(name)
        })
        .collect();
    files.sort();
    files
}

/// Resolve one character clip inside `dir` from `files` (the names found
/// there): the configured `stem`'s `.wav`/`.mp3` when set, else the first
/// `.wav`/`.mp3` alphabetically. Anything else is `None` — a configured stem
/// never silently picks another character, and the result never leaves `dir`.
fn resolve_reference(dir: &Path, files: &[String], stem: Option<&str>) -> Option<PathBuf> {
    match stem.map(str::trim).filter(|stem| !stem.is_empty()) {
        Some(stem) => [format!("{stem}.wav"), format!("{stem}.mp3")]
            .into_iter()
            .find(|candidate| files.iter().any(|name| name == candidate))
            .map(|name| dir.join(name)),
        None => files
            .iter()
            .filter(|name| is_reference_audio(name))
            .min()
            .map(|name| dir.join(name)),
    }
}

/// Write synthesized samples as a WAV in a temp dir and play them through the
/// shared player with prompt cancellation — the path Kokoro and ElevenLabs
/// take for their own sample rates.
fn play_samples(
    samples: &[f32],
    sample_rate: u32,
    cancelled: &(impl Fn() -> bool + ?Sized),
) -> Result<(), gentle_core::voice::VoiceError> {
    if cancelled() {
        return Ok(());
    }
    let player = player::resolve_player()?;
    let temp = tempfile::Builder::new()
        .prefix("nova-xtts-")
        .tempdir()
        .map_err(|err| gentle_core::voice::VoiceError::audio_write_failed(&err.to_string()))?;
    let wav = temp.path().join("reply.wav");
    std::fs::write(
        &wav,
        gentle_core::voice::pcm_wav_bytes(samples, sample_rate)?,
    )
    .map_err(|err| gentle_core::voice::VoiceError::audio_write_failed(&err.to_string()))?;
    if cancelled() {
        return Ok(());
    }
    player::play_wav_cancellable(&wav, &player, cancelled)?;
    Ok(())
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
        tts::xtts_enabled(),
        tts::elevenlabs_enabled(),
        elevenlabs_config.is_some(),
        tts::kokoro_enabled(),
    );
    for provider in plan {
        if cancelled() {
            return;
        }
        match provider {
            Provider::Xtts => {
                let Some(dir) = crate::shared::data_dir::app().map(|dir| dir.join("voice-refs"))
                else {
                    eprintln!(
                        "nova: local XTTS skipped: no app data folder for voice-refs; trying the next voice"
                    );
                    continue;
                };
                let files = list_reference_files(&dir);
                let stem = tts::xtts_voice();
                let Some(reference) = resolve_reference(&dir, &files, stem.as_deref()) else {
                    let reason = if !dir.is_dir() {
                        format!("voice-refs folder {} does not exist", dir.display())
                    } else if files.is_empty() {
                        format!("no .wav or .mp3 reference clips in {}", dir.display())
                    } else {
                        format!(
                            "no reference clip matching voice {:?} in {}",
                            stem.as_deref().unwrap_or_default(),
                            dir.display()
                        )
                    };
                    eprintln!("nova: local XTTS skipped: {reason}; trying the next voice");
                    continue;
                };
                // Spawning can wait up to 90 s for the model load; cancellation
                // is honored before and after, not inside the health poll.
                if let Err(err) = xtts::spawn_server() {
                    if cancelled() {
                        return;
                    }
                    eprintln!("nova: local XTTS failed to start: {err}; trying the next voice");
                    continue;
                }
                if cancelled() {
                    return;
                }
                match xtts::synthesize_cancellable(
                    xtts::Params::from_env(),
                    text,
                    &reference,
                    xtts::DEFAULT_LANGUAGE,
                    cancelled,
                ) {
                    Ok(samples) => {
                        if cancelled() {
                            return;
                        }
                        open_mouth(
                            text,
                            kokoro::envelope_frame_ms(),
                            &samples,
                            xtts::SAMPLE_RATE,
                        );
                        if cancelled() {
                            return;
                        }
                        if let Err(err) = play_samples(&samples, xtts::SAMPLE_RATE, cancelled)
                            && !cancelled()
                        {
                            eprintln!("nova: speech failed: {err}");
                        }
                        return;
                    }
                    Err(err) => {
                        if cancelled() {
                            return;
                        }
                        eprintln!("nova: local XTTS failed: {err}; trying the next voice");
                    }
                }
            }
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

    use super::{Sequencer, resolve_reference, speech_plan};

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
    fn speech_plan_orders_local_then_elevenlabs_then_kokoro_and_skips_disabled() {
        use super::Provider::{ElevenLabs, Kokoro, Xtts};
        // (xtts, elevenlabs, elevenlabs_configured, kokoro) -> plan
        let cases = [
            ((true, true, true, true), vec![Xtts, ElevenLabs, Kokoro]),
            ((true, true, false, true), vec![Xtts, Kokoro]),
            ((true, true, true, false), vec![Xtts, ElevenLabs]),
            ((true, true, false, false), vec![Xtts]),
            ((true, false, true, true), vec![Xtts, Kokoro]),
            ((true, false, false, true), vec![Xtts, Kokoro]),
            ((true, false, true, false), vec![Xtts]),
            ((true, false, false, false), vec![Xtts]),
            ((false, true, true, true), vec![ElevenLabs, Kokoro]),
            ((false, true, false, true), vec![Kokoro]),
            ((false, true, true, false), vec![ElevenLabs]),
            ((false, true, false, false), vec![]),
            ((false, false, true, true), vec![Kokoro]),
            ((false, false, false, true), vec![Kokoro]),
            ((false, false, true, false), vec![]),
            ((false, false, false, false), vec![]),
        ];
        for ((xtts, elevenlabs, configured, kokoro), expected) in cases {
            assert_eq!(
                speech_plan(xtts, elevenlabs, configured, kokoro),
                expected,
                "xtts={xtts} elevenlabs={elevenlabs} configured={configured} kokoro={kokoro}"
            );
        }
    }

    #[test]
    fn reference_clip_resolution_uses_the_stem_or_the_first_audio_file() {
        let dir = std::path::Path::new("/data/voice-refs");
        let files: Vec<String> = ["zero.mp3", "rem.wav", "notes.txt", "beta.mp3", "alpha.wav"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            resolve_reference(dir, &files, None),
            Some(dir.join("alpha.wav")),
            "no stem picks the first .wav/.mp3 alphabetically"
        );
        let reversed: Vec<String> = files.iter().rev().cloned().collect();
        assert_eq!(
            resolve_reference(dir, &reversed, None),
            Some(dir.join("alpha.wav")),
            "listing order does not change the choice"
        );
        assert_eq!(
            resolve_reference(dir, &files, Some("rem")),
            Some(dir.join("rem.wav"))
        );
        assert_eq!(
            resolve_reference(dir, &files, Some("zero")),
            Some(dir.join("zero.mp3"))
        );
        assert_eq!(
            resolve_reference(dir, &files, Some("missing")),
            None,
            "a configured stem must not silently pick another character"
        );
        assert_eq!(resolve_reference(dir, &files, Some("../rem")), None);
        let resolved = resolve_reference(dir, &files, Some("rem"));
        assert_eq!(
            resolved.as_deref().and_then(std::path::Path::parent),
            Some(dir),
            "the resolved clip stays inside voice-refs"
        );
        assert_eq!(resolve_reference(dir, &[], None), None);
        assert_eq!(
            resolve_reference(dir, &["notes.txt".to_owned()], None),
            None
        );
    }
}
