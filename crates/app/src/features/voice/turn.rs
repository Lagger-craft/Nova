//! Streaming LLM transport for T7: send a core `Request` with ureq and feed
//! the response bytes into the incremental SSE parser in `gentle_core::llm`.
//! [`round`] adds the shared, compacted session history, the configured
//! system prompt with the current date, time and the music taste note, and the
//! tools the model may call (`get_weather`, `web_search`, `play_music`,
//! `play_playlist`, `music_stop`, `music_next`, `music_volume`,
//! `music_feedback`, `open_app`, `open_url`); their effects happen here, in a
//! bounded loop, and the pure parsing and the texts live in
//! `gentle_core::assistant`.

use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gentle_core::assistant::{self, duckduckgo, launcher, music, music_history, open_meteo};
use gentle_core::llm::{
    ApiStyle, Config, LlmError, Message, ProviderConfig, Request, SseParser, StreamEvent, ToolCall,
    build_request,
};
use gentle_core::music as stream_music;
use serde_json::Value;

const ERROR_SNIPPET_CHARS: usize = 512;
/// Cap for reading a non-2xx diagnostic body: a proxy error page can be a
/// huge HTML document, and the snippet is all we keep.
const ERROR_BODY_BYTES: u64 = 4 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const READ_CHUNK: usize = 8 * 1024;
/// One assistant tool call waits this long for its HTTP answer (a weather
/// round makes two calls: the geocoding hop and the forecast).
const TOOL_TIMEOUT: Duration = Duration::from_secs(assistant::TOOL_TIMEOUT_SECS);
const TOOL_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Cap for a tool's body: a search page is ~25 KB, an error page can be huge.
const TOOL_BODY_BYTES: u64 = 512 * 1024;
/// DuckDuckGo answers a client identified as a script with its captcha wall,
/// so the app presents itself as the desktop client it is.
const TOOL_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) Nova/1.0";
/// One music tool call's whole budget: the player is driven over its socket
/// and the voice round never waits longer than this for it.
const MUSIC_TIMEOUT: Duration = Duration::from_millis(music::TIMEOUT_MS);
/// How often a play call looks again for the title of what it started: mpv
/// names a search's track a second or two after the spawn.
const MUSIC_POLL: Duration = Duration::from_millis(100);
/// Cap for one gentle-stream fallback request: enough for `ctl start` to
/// attach or start the background player without stalling the voice round.
const GENTLE_TIMEOUT: Duration = Duration::from_secs(8);
/// The file the assistant's music history lives in, inside the app data dir
/// (`<data dir>/nova/`, next to `login-path.json`).
const MUSIC_HISTORY_FILE: &str = "assistant-music-history.jsonl";

/// Why one LLM turn did not produce a complete reply.
#[derive(Debug)]
pub enum TurnError {
    /// The request/response could not be exchanged with the provider.
    Transport(String),
    /// A non-2xx response, with a short body excerpt for diagnostics.
    Http { status: u16, snippet: String },
    /// The SSE stream ended without a `Finish` event, or was malformed.
    Stream(String),
    /// The config file is missing, unreadable, invalid, or lacks a key.
    Config(LlmError),
}

impl fmt::Display for TurnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(message) => f.write_str(message),
            Self::Http { status, snippet } => write!(f, "HTTP {status}: {snippet}"),
            Self::Stream(message) => f.write_str(message),
            Self::Config(error) => write!(f, "LLM configuration: {error}"),
        }
    }
}

impl std::error::Error for TurnError {}

/// One agent per turn: verify TLS like the rest of the app, but do not treat
/// non-2xx as a ureq error so its body can be included in the diagnostic.
fn agent() -> ureq::Agent {
    crate::shared::http::config()
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        // An inactivity timeout, not a global one: an LLM may stream for a
        // long time as long as it keeps sending bytes.
        .timeout_per_read(Some(READ_TIMEOUT))
        .build()
        .into()
}

fn collect(events: Vec<StreamEvent>, reply: &mut Reply, finished: &mut bool) {
    for event in events {
        match event {
            StreamEvent::TextDelta(text) => reply.text.push_str(&text),
            StreamEvent::Finish { .. } => *finished = true,
            StreamEvent::ToolCall {
                id,
                name,
                arguments,
            } => reply.tool_calls.push(ToolCall {
                id,
                name,
                arguments,
            }),
            StreamEvent::Reasoning(_) => {}
        }
    }
}

/// Text a Pi message carries: a plain string or its `text` content blocks.
/// Tool calls, tool results and other blocks add nothing to this loop (T7
/// runs without tools).
fn message_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| {
                (block["type"].as_str() == Some("text"))
                    .then(|| block["text"].as_str())
                    .flatten()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The session's shared context, via the same compaction rules Pi uses
/// (`gentle_core::sessions::branch::messages`). The config's system prompt
/// is always first in the request; history is only appended to it.
pub fn context_messages(session_text: &str) -> Vec<Message> {
    let Some(entries) = gentle_core::sessions::branch::messages(session_text) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| match entry["role"].as_str()? {
            "user" => Some(Message::User(message_text(&entry["content"]))),
            "assistant" => Some(Message::Assistant {
                text: message_text(&entry["content"]),
                tool_calls: Vec::new(),
            }),
            // The newest compaction stands for everything it summarized.
            "compactionSummary" => entry["summary"]
                .as_str()
                .map(|s| Message::User(s.to_owned())),
            _ => None,
        })
        .filter(|message| match message {
            Message::User(text) => !text.is_empty(),
            Message::Assistant { text, .. } => !text.is_empty(),
            Message::ToolResult { .. } => false,
        })
        .collect()
}

/// One streamed model answer: the text it produced and the tools it asked
/// for, normalized across both dialects by [`SseParser`].
#[derive(Debug, Default, PartialEq)]
pub struct Reply {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
}

/// One complete voice round: load the config, build a request from the shared
/// context plus the latest transcript, and answer it, running the tools the
/// model asks for.
/// The caller supplies `session_text` (the active session file) so the loop
/// sees the same compacted history as the window.
pub fn round(
    session_text: &str,
    transcript: &str,
    config_path: &Path,
) -> Result<String, TurnError> {
    let history = music_history_path();
    let tools = AssistantTools::from_env();
    round_with(
        session_text,
        transcript,
        config_path,
        history.as_deref(),
        &|name, arguments| tools.run(name, arguments),
    )
}

/// [`round`] with the tool executor injected, so the loop that drives tool
/// calls is testable without a network or a live model.
/// A configured `fallback_provider` distinct from the default gets exactly
/// one retry when the default attempt fails; its error is the one surfaced
/// when both attempts fail.
pub fn round_with<F>(
    session_text: &str,
    transcript: &str,
    config_path: &Path,
    history_path: Option<&Path>,
    execute: &F,
) -> Result<String, TurnError>
where
    F: Fn(&str, &Value) -> String,
{
    let config = Config::load(config_path).map_err(TurnError::Config)?;
    let mut messages = context_messages(session_text);
    messages.push(Message::User(transcript.to_owned()));
    let taste = history_path
        .map(|path| music_history::taste_note(&music_history::load(path)))
        .filter(|note| !note.is_empty());
    // The clock block plus the machine block: every round also carries the
    // real platform and host, so answers stay on this computer.
    let note = format!(
        "{}\n\n{}",
        clock_note_now(),
        assistant::machine_note(
            &crate::features::setup::platform_label(),
            &crate::features::setup::hostname_label(),
        )
    );
    let system =
        assistant::system_prompt_with_clock(config.system_prompt(), &note, taste.as_deref());
    let fallback = config
        .fallback_provider
        .as_deref()
        .filter(|name| *name != config.default_provider);
    match run_provider(&config, None, messages.clone(), &system, execute) {
        Ok(reply) => Ok(reply),
        Err(error) => match fallback {
            Some(name) => run_provider(&config, Some(name), messages, &system, execute),
            None => Err(error),
        },
    }
}

/// One attempt against the named provider (the default when `name` is
/// `None`), with its own credentials, model and wire dialect.
fn run_provider<F>(
    config: &Config,
    name: Option<&str>,
    messages: Vec<Message>,
    system: &str,
    execute: &F,
) -> Result<String, TurnError>
where
    F: Fn(&str, &Value) -> String,
{
    let provider = config.provider(name).map_err(TurnError::Config)?;
    let key = config.resolve_key(provider).map_err(TurnError::Config)?;
    talk(
        provider,
        key.as_deref(),
        messages,
        &provider.default_model,
        system,
        execute,
    )
}

/// The clock block every round carries: the instant plus the local offset the
/// app already probes (and caches) for its usage charts.
fn clock_note_now() -> String {
    assistant::clock_note(unix_now(), crate::features::usage::local_offset_secs())
}

/// Current Unix seconds, the convention the clock note and the music history
/// entries share.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// Send the conversation, run what the model asks for, and repeat: one model
/// call per iteration, the tools withheld on the last one so the round always
/// ends in a reply.
fn talk<F>(
    provider: &ProviderConfig,
    key: Option<&str>,
    mut messages: Vec<Message>,
    model: &str,
    system: &str,
    execute: &F,
) -> Result<String, TurnError>
where
    F: Fn(&str, &Value) -> String,
{
    let specs = assistant::tool_specs();
    let mut reply = String::new();
    for iteration in 0..assistant::MAX_TOOL_ITERATIONS {
        // The last call withholds the tools, so a model that only ever asks
        // for one still has to answer with words.
        let offered = iteration + 1 < assistant::MAX_TOOL_ITERATIONS;
        let request = build_request(
            provider,
            key,
            &messages,
            model,
            Some(system),
            offered.then_some(specs.as_slice()),
            Some(gentle_core::llm::process_session_id()),
        );
        let answer = stream_reply(&request, provider.api_style)?;
        reply = answer.text;
        if !offered || answer.tool_calls.is_empty() {
            break;
        }
        messages.push(Message::Assistant {
            text: reply.clone(),
            tool_calls: answer.tool_calls.clone(),
        });
        for call in &answer.tool_calls {
            let content = execute(&call.name, &call.arguments);
            eprintln!(
                "nova: tool {} -> {}",
                call.name,
                content.lines().next().unwrap_or_default()
            );
            messages.push(Message::ToolResult {
                tool_call_id: call.id.clone(),
                content,
            });
        }
    }
    Ok(reply)
}

/// Perform one streaming request and collect the assistant's text reply.
///
/// Text comes only from `SseParser::ingest`; `SseParser::end` is never used to
/// invent a finish, so a connection that closes mid-answer is an error.
pub fn stream_text(request: &Request, style: ApiStyle) -> Result<String, TurnError> {
    stream_reply(request, style).map(|reply| reply.text)
}

/// As [`stream_text`], keeping the tool calls the model asked for too.
pub fn stream_reply(request: &Request, style: ApiStyle) -> Result<Reply, TurnError> {
    let agent = agent();
    let mut call = match request.method {
        "POST" => agent.post(&request.url),
        method => {
            return Err(TurnError::Transport(format!(
                "unsupported LLM request method: {method}"
            )));
        }
    };
    for (name, value) in &request.headers {
        call = call.header(name, value);
    }
    let mut response = call
        .send(request.body.to_string())
        .map_err(|error| TurnError::Transport(format!("LLM request failed: {error}")))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        // Read bounded bytes and decode lossily: a diagnostic body must
        // never be erased (non-UTF-8) nor buffer an entire error page.
        let mut raw = Vec::new();
        let _ = response
            .body_mut()
            .as_reader()
            .take(ERROR_BODY_BYTES)
            .read_to_end(&mut raw);
        let mut snippet = String::from_utf8_lossy(&raw).into_owned();
        if snippet.chars().count() > ERROR_SNIPPET_CHARS {
            snippet = snippet.chars().take(ERROR_SNIPPET_CHARS).collect();
        }
        return Err(TurnError::Http { status, snippet });
    }

    let mut parser = SseParser::new(style);
    let mut reply = Reply::default();
    let mut finished = false;
    let mut reader = response.body_mut().as_reader();
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK];
    while !finished {
        let read = reader
            .read(&mut chunk)
            .map_err(|error| TurnError::Transport(format!("LLM stream read failed: {error}")))?;
        if read == 0 {
            break;
        }
        pending.extend_from_slice(&chunk[..read]);
        // A UTF-8 character can straddle two reads; only hand the parser
        // complete characters, keeping the remainder for the next read.
        loop {
            match std::str::from_utf8(&pending) {
                Ok(text) => {
                    let events = parser
                        .ingest(text)
                        .map_err(|error| TurnError::Stream(error.to_string()))?;
                    collect(events, &mut reply, &mut finished);
                    pending.clear();
                    break;
                }
                Err(error) if error.valid_up_to() > 0 => {
                    let valid = error.valid_up_to();
                    let text =
                        std::str::from_utf8(&pending[..valid]).expect("validated UTF-8 prefix");
                    let events = parser
                        .ingest(text)
                        .map_err(|error| TurnError::Stream(error.to_string()))?;
                    collect(events, &mut reply, &mut finished);
                    pending.drain(..valid);
                    if finished {
                        break;
                    }
                }
                // An incomplete tail waits for the next read; an invalid
                // sequence would sit at the front forever and grow the
                // buffer, so the stream fails fast instead.
                Err(error) if error.error_len().is_some() => {
                    return Err(TurnError::Stream(
                        "invalid UTF-8 byte sequence in LLM stream".into(),
                    ));
                }
                Err(_) => break,
            }
        }
    }
    if !finished {
        return Err(TurnError::Stream(
            "LLM stream ended before a finish event".into(),
        ));
    }
    Ok(reply)
}

/// Why a music call could not talk to the player.
#[derive(Debug)]
enum ExchangeError {
    /// Nothing of ours is listening: no player, or it already exited.
    Dead(String),
    /// The player accepted the connection but said nothing in time.
    Timeout,
}

/// What the player answered to one request.
#[derive(Debug)]
enum Answer {
    /// Accepted, with mpv's `data` when the command answers with one.
    Done(Option<Value>),
    /// Refused, in mpv's own words (`property not found`, …).
    Failed(String),
}

/// The two effects a music tool needs, injected so the dispatch is testable
/// without a player: start one detached instance, and one request/reply on
/// its socket.
type Spawn = Rc<dyn Fn(&Path, &Path, &str) -> std::io::Result<()>>;
type Exchange = Rc<dyn Fn(&Path, u64, &str, Duration) -> Result<Answer, ExchangeError>>;

struct Player {
    spawn: Spawn,
    exchange: Exchange,
}

/// gentle-stream background music: the resolved binary and the injected
/// effect that runs one `ctl ... --json` request.
type GentleRun = Rc<dyn Fn(&Path, &[String]) -> Result<String, String>>;

struct Gentle {
    program: PathBuf,
    run: GentleRun,
}

/// What one play attempt produced: the sentence for the model and whether
/// music is actually playing.
struct PlayOutcome {
    reply: String,
    played: bool,
}

impl PlayOutcome {
    fn played(reply: String) -> Self {
        Self {
            reply,
            played: true,
        }
    }

    fn failed(reply: String) -> Self {
        Self {
            reply,
            played: false,
        }
    }
}

/// Every audio file under `dir`, sorted by name (and path for a tie) so a
/// query's pick is stable across runs: the folder itself and its subfolders,
/// never a hidden one (Syncthing's `.stfolder`, thumbnails). A folder that
/// cannot be read is an empty scan: the tool falls back to the online search.
fn scan_local(dir: &Path) -> Vec<music::LocalTrack> {
    let mut tracks = Vec::new();
    collect_local(dir, &mut tracks);
    tracks.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.path.cmp(&right.path))
    });
    tracks
}

/// One directory level of [`scan_local`]: the audio files it holds, plus
/// every non-hidden subfolder below it. Symlinked directories are not
/// followed (`file_type` does not resolve them), so a loop cannot spin here.
fn collect_local(dir: &Path, tracks: &mut Vec<music::LocalTrack>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_local(&entry.path(), tracks);
        } else if music::is_audio_file(&name) {
            tracks.push(music::LocalTrack {
                path: entry.path(),
                name,
            });
        }
    }
}

/// The seed for a pick over the whole folder: the clock, injected so the
/// rule in `core` stays testable without any randomness of its own.
fn pick_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or_default()
}

/// The music tools' state: the socket of the one shared player, the configured
/// playlist, the programs they need and the persistent history file.
struct Music {
    socket: PathBuf,
    playlist: Option<String>,
    /// The folder `play_music` reads first; `None` (the test fixtures) means
    /// no local search at all.
    local_dir: Option<PathBuf>,
    player: Option<PathBuf>,
    downloader: Option<PathBuf>,
    gentle: Option<Gentle>,
    io: Player,
    history: Option<PathBuf>,
}

/// One music tool call's clock: the whole call, not each request, so a dead
/// player cannot make the round wait twice.
struct Deadline(Instant);

impl Deadline {
    fn new() -> Self {
        Self(Instant::now() + MUSIC_TIMEOUT)
    }

    fn remaining(&self) -> Option<Duration> {
        let left = self.0.saturating_duration_since(Instant::now());
        (left > Duration::ZERO).then_some(left)
    }
}

impl Music {
    fn from_env() -> Self {
        Self {
            socket: music::socket_path(&runtime_dir()),
            playlist: music::playlist_from_env(),
            local_dir: Some(music::local_dir()),
            player: player_binary(),
            downloader: downloader_binary(),
            gentle: gentle_stream_binary().map(|program| Gentle {
                program,
                run: Rc::new(run_gentle_ctl),
            }),
            io: Player {
                spawn: Rc::new(spawn_detached),
                exchange: Rc::new(exchange),
            },
            history: music_history_path(),
        }
    }

    /// Append one outcome to the history file. A write that fails is logged on
    /// stderr and never turns a music tool's answer into an error.
    fn record(&self, source: &str, title: Option<&str>, outcome: music_history::Outcome) {
        let Some(path) = self.history.as_deref() else {
            return;
        };
        let entry = music_history::MusicEntry {
            timestamp: unix_now(),
            source: source.to_owned(),
            title: title.unwrap_or_default().to_owned(),
            outcome,
            feedback: None,
        };
        if let Err(error) = music_history::append(path, &entry) {
            eprintln!(
                "nova: no pude guardar el historial de música en {}: {error}",
                path.display()
            );
        }
    }

    fn play_search(&self, arguments: &Value, launcher: &Launcher) -> String {
        let Some(query) = assistant::search_query(arguments) else {
            return music::missing_query();
        };
        // The local folder first: a track it names plays from disk and needs
        // no downloader at all. mpv missing skips both local and yt-dlp and
        // continues with the fallbacks below.
        if self.player.is_some() {
            if let Some(track) = self.local_track(&query) {
                let media = track.path.display().to_string();
                let outcome = self.play(&media, &format!("«{}»", track.name), &query);
                if outcome.played {
                    return outcome.reply;
                }
            }
            if self.downloader.is_some() {
                let outcome =
                    self.play(&music::search_media(&query), &format!("«{query}»"), &query);
                if outcome.played {
                    return outcome.reply;
                }
            }
        }
        // Mechanical fallbacks: YouTube search in the browser first, then
        // gentle-stream background music, and only then the emergency.
        let browser = launcher.can_open_pages();
        match music::next_fallback(browser, self.gentle.is_some()) {
            music::FallbackStep::Browser => {
                let url = music::youtube_search_url(&query);
                match launcher.open_page(&url) {
                    Ok(()) => {
                        self.record(&query, None, music_history::Outcome::Played);
                        music::browser_fallback(&query)
                    }
                    Err(_) if self.gentle.is_some() => self.gentle_fallback(&query),
                    Err(_) => {
                        self.record(&query, None, music_history::Outcome::Failed);
                        music::emergency()
                    }
                }
            }
            music::FallbackStep::GentleStream => self.gentle_fallback(&query),
            music::FallbackStep::Emergency => {
                self.record(&query, None, music_history::Outcome::Failed);
                music::emergency()
            }
        }
    }

    /// gentle-stream background music as the last fallback, or the emergency
    /// text when the player cannot start. Exactly one history outcome is
    /// recorded here: Played on success, Failed only for the final emergency.
    fn gentle_fallback(&self, query: &str) -> String {
        match self.start_gentle() {
            Ok(state) => {
                let title = Some(state.name.trim()).filter(|name| !name.is_empty());
                self.record(query, title, music_history::Outcome::Played);
                music::gentle_stream_fallback(title)
            }
            Err(_) => {
                self.record(query, None, music_history::Outcome::Failed);
                music::emergency()
            }
        }
    }

    /// `gentle-stream ctl start --json`, parsed with the shared machine
    /// envelope in `gentle_core::music`.
    fn start_gentle(&self) -> Result<stream_music::MusicState, String> {
        let Some(gentle) = self.gentle.as_ref() else {
            return Err("gentle-stream no está instalado".into());
        };
        let args = stream_music::ctl_args("start", None);
        let stdout = (gentle.run)(&gentle.program, &args)?;
        match stream_music::parse_ctl(&stdout) {
            Ok(Some(state)) => Ok(state),
            Ok(None) | Err(stream_music::CtlError::NothingPlaying) => {
                Err("gentle-stream no quedó sonando".into())
            }
            Err(error) => Err(format!("gentle-stream falló: {error:?}")),
        }
    }

    /// The local track this query plays, when the configured folder has one:
    /// every word of the query in a file's name, or — for a query that names
    /// no track at all ("mi música") — a pick over the folder. `None` keeps
    /// the online search: a missing or empty folder changes nothing.
    fn local_track(&self, query: &str) -> Option<music::LocalTrack> {
        let folder = self.local_dir.as_deref()?;
        let tracks = scan_local(folder);
        match music::local_lookup(query, &tracks, pick_seed()) {
            music::LocalLookup::Match(index) => tracks.into_iter().nth(index),
            music::LocalLookup::NoMatch => None,
        }
    }

    fn play_playlist(&self) -> String {
        if self.player.is_none() {
            if let Some(url) = self.playlist.as_deref() {
                self.record(url, None, music_history::Outcome::Failed);
            }
            return music::player_missing();
        }
        let Some(url) = self.playlist.as_deref() else {
            return music::playlist_not_configured();
        };
        let media = music::playlist_media(url);
        let outcome = self.play(&media, "tu playlist", &media);
        if !outcome.played {
            self.record(&media, None, music_history::Outcome::Failed);
        }
        outcome.reply
    }

    /// The one shared player: replace what it plays when it answers, start one
    /// when nothing is listening on the socket. Success is recorded here; a
    /// failed attempt records nothing so the search chain can try the next
    /// alternative and record only the final outcome. A failed append never
    /// fails the tool call.
    fn play(&self, media: &str, source: &str, history_source: &str) -> PlayOutcome {
        let deadline = Deadline::new();
        let current = match self.ask(&deadline, 1, &music::path_request(1)) {
            Ok(Answer::Done(data)) => Some(music::data_text(data.as_ref())),
            // It answered with something else: still our live instance.
            Ok(Answer::Failed(_)) => Some(None),
            Err(ExchangeError::Dead(_)) => None,
            // A player that hangs is not a player to start beside itself.
            Err(ExchangeError::Timeout) => return PlayOutcome::failed(music::timeout()),
        };
        let Some(current) = current else {
            return self.start(media, source, history_source, &deadline);
        };
        // What is already playing is what was asked for: leave it alone.
        if current.as_deref() == Some(media) {
            let title = music::resolved_title(self.title(&deadline, 2));
            return PlayOutcome::played(music::already_playing(title.as_deref()));
        }
        let before = self.title(&deadline, 2);
        let request = music::loadfile_request(3, media, music::LoadMode::Replace);
        match self.ask(&deadline, 3, &request) {
            Ok(Answer::Done(_)) => {
                let (answer, title) = self.started(before.as_deref(), source, &deadline, 4);
                self.record(
                    history_source,
                    title.as_deref(),
                    music_history::Outcome::Replaced,
                );
                PlayOutcome::played(answer)
            }
            Ok(Answer::Failed(detail)) => PlayOutcome::failed(music::failed(&detail)),
            Err(ExchangeError::Timeout) => PlayOutcome::failed(music::timeout()),
            // It died between the two requests: start a fresh instance.
            Err(ExchangeError::Dead(_)) => self.start(media, source, history_source, &deadline),
        }
    }

    /// Start the one detached instance on `media`.
    fn start(
        &self,
        media: &str,
        source: &str,
        history_source: &str,
        deadline: &Deadline,
    ) -> PlayOutcome {
        let Some(player) = self.player.as_deref() else {
            return PlayOutcome::failed(music::player_missing());
        };
        if let Err(error) = (self.io.spawn)(player, &self.socket, media) {
            return PlayOutcome::failed(music::spawn_failed(&error.to_string()));
        }
        let (answer, title) = self.started(None, source, deadline, 1);
        self.record(
            history_source,
            title.as_deref(),
            music_history::Outcome::Played,
        );
        PlayOutcome::played(answer)
    }

    /// What the model reads after a play, plus the title it resolved (when mpv
    /// confirmed one). A search names its track a second or two after the
    /// spawn, so this looks again until the call's budget runs out; the text
    /// is the honest sentence that the player was told what to play when no
    /// title arrived.
    fn started(
        &self,
        previous: Option<&str>,
        source: &str,
        deadline: &Deadline,
        request_id: u64,
    ) -> (String, Option<String>) {
        loop {
            let request = music::title_request(request_id);
            match self.ask(deadline, request_id, &request) {
                Ok(Answer::Done(data)) => {
                    // A title that has not changed yet is the track being
                    // replaced, not what started; the search string and the
                    // URL are not titles at all.
                    let title = music::resolved_title(music::data_text(data.as_ref()))
                        .filter(|title| previous != Some(title.as_str()));
                    if let Some(title) = title {
                        return (music::started(&title), Some(title));
                    }
                }
                Ok(Answer::Failed(_)) | Err(ExchangeError::Timeout) => {
                    return (music::started_unconfirmed(source), None);
                }
                // A fresh instance binds its socket a moment after the spawn.
                Err(ExchangeError::Dead(_)) => {}
            }
            let Some(left) = deadline.remaining() else {
                return (music::started_unconfirmed(source), None);
            };
            std::thread::sleep(left.min(MUSIC_POLL));
        }
    }

    /// The title of what is playing, when the player names one in time.
    fn title(&self, deadline: &Deadline, request_id: u64) -> Option<String> {
        let request = music::title_request(request_id);
        match self.ask(deadline, request_id, &request) {
            Ok(Answer::Done(data)) => music::data_text(data.as_ref()),
            _ => None,
        }
    }

    fn stop(&self) -> String {
        let deadline = Deadline::new();
        // The title first: `stop` takes the track away, and with it the name.
        let title = match self.ask(&deadline, 1, &music::title_request(1)) {
            Ok(Answer::Done(data)) => music::resolved_title(music::data_text(data.as_ref())),
            Ok(Answer::Failed(_)) => None,
            Err(ExchangeError::Dead(_)) => return music::nothing_playing(),
            Err(ExchangeError::Timeout) => {
                self.record("", None, music_history::Outcome::Failed);
                return music::timeout();
            }
        };
        match self.ask(&deadline, 2, &music::stop_request(2)) {
            // Started with `--idle=no`, the player exits on `stop`: nothing of
            // ours is left running, and no pid has to be signalled.
            Ok(Answer::Done(_)) => {
                self.record("", title.as_deref(), music_history::Outcome::Stopped);
                music::stopped(title.as_deref())
            }
            Ok(Answer::Failed(detail)) => {
                self.record("", title.as_deref(), music_history::Outcome::Failed);
                music::failed(&detail)
            }
            Err(ExchangeError::Timeout) => {
                self.record("", title.as_deref(), music_history::Outcome::Failed);
                music::timeout()
            }
            Err(ExchangeError::Dead(_)) => music::nothing_playing(),
        }
    }

    /// The volume of this one player — never the system's. A bare "sube" or
    /// "baja" reads the current percent first, and every answer carries the
    /// number that really ended up set. Nothing is playing: an honest
    /// sentence, and no player started just to change a volume.
    fn volume(&self, arguments: &Value) -> String {
        let deadline = Deadline::new();
        match music::volume_call(arguments) {
            music::VolumeCall::Unknown => music::volume_unknown_action(),
            music::VolumeCall::MissingLevel => music::volume_missing_level(),
            music::VolumeCall::Run(music::VolumeAction::Status) => self.volume_status(&deadline),
            music::VolumeCall::Run(music::VolumeAction::Up) => {
                self.step_volume(&deadline, music::VOLUME_STEP)
            }
            music::VolumeCall::Run(music::VolumeAction::Down) => {
                self.step_volume(&deadline, -music::VOLUME_STEP)
            }
            music::VolumeCall::Run(music::VolumeAction::Set(level)) => {
                self.set_volume(&deadline, level)
            }
            music::VolumeCall::Run(music::VolumeAction::Mute) => self.set_mute(&deadline, true),
            music::VolumeCall::Run(music::VolumeAction::Unmute) => self.set_mute(&deadline, false),
        }
    }

    /// `status`: the real volume, whether it is silenced, and the title when
    /// the player names one worth speaking.
    fn volume_status(&self, deadline: &Deadline) -> String {
        let percent = match self.current_volume(deadline) {
            Ok(percent) => percent,
            Err(text) => return text,
        };
        // Both properties are cheap reads on the same live socket; a mute
        // state it cannot read is reported as not silenced rather than as an
        // error, since the volume it did read is the answer.
        let muted = match self.ask(deadline, 2, &music::mute_state_request(2)) {
            Ok(Answer::Done(data)) => music::data_muted(data.as_ref()),
            _ => None,
        };
        let title = music::resolved_title(self.title(deadline, 3));
        music::volume_status(percent, muted.unwrap_or(false), title.as_deref())
    }

    /// `set`: one request, with the percent clamped the same way the builder
    /// clamps it, so the sentence names what the player really got.
    fn set_volume(&self, deadline: &Deadline, percent: f64) -> String {
        let percent = music::clamp_volume(percent);
        let request = music::volume_request(1, percent);
        match self.ask(deadline, 1, &request) {
            Ok(Answer::Done(_)) => music::volume_set(percent),
            Ok(Answer::Failed(detail)) => music::failed(&detail),
            Err(ExchangeError::Timeout) => music::timeout(),
            Err(ExchangeError::Dead(_)) => music::nothing_playing(),
        }
    }

    /// `up`/`down`: read the current percent, step it, set the result. A bare
    /// "sube" has no number to work with, so the read is the whole point.
    fn step_volume(&self, deadline: &Deadline, delta: f64) -> String {
        let percent = match self.current_volume(deadline) {
            Ok(percent) => percent,
            Err(text) => return text,
        };
        let target = music::stepped_volume(percent, delta);
        let request = music::volume_request(2, target);
        match self.ask(deadline, 2, &request) {
            Ok(Answer::Done(_)) => music::volume_set(target),
            Ok(Answer::Failed(detail)) => music::failed(&detail),
            Err(ExchangeError::Timeout) => music::timeout(),
            Err(ExchangeError::Dead(_)) => music::nothing_playing(),
        }
    }

    /// `mute`/`unmute`: the player's own `mute` property, which leaves every
    /// other program's audio alone.
    fn set_mute(&self, deadline: &Deadline, muted: bool) -> String {
        let request = music::mute_request(1, muted);
        match self.ask(deadline, 1, &request) {
            Ok(Answer::Done(_)) => {
                if muted {
                    music::muted()
                } else {
                    music::unmuted()
                }
            }
            Ok(Answer::Failed(detail)) => music::failed(&detail),
            Err(ExchangeError::Timeout) => music::timeout(),
            Err(ExchangeError::Dead(_)) => music::nothing_playing(),
        }
    }

    /// The percent the live player is at, or the sentence that says why there
    /// is none to read.
    fn current_volume(&self, deadline: &Deadline) -> Result<f64, String> {
        let request = music::get_volume_request(1);
        match self.ask(deadline, 1, &request) {
            Ok(Answer::Done(data)) => {
                music::data_volume(data.as_ref()).ok_or_else(music::volume_unreadable)
            }
            Ok(Answer::Failed(detail)) => Err(music::failed(&detail)),
            Err(ExchangeError::Timeout) => Err(music::timeout()),
            Err(ExchangeError::Dead(_)) => Err(music::nothing_playing()),
        }
    }

    fn next(&self) -> String {
        let deadline = Deadline::new();
        let before = match self.ask(&deadline, 1, &music::title_request(1)) {
            Ok(Answer::Done(data)) => music::data_text(data.as_ref()),
            Ok(Answer::Failed(_)) => None,
            Err(ExchangeError::Dead(_)) => return music::nothing_playing(),
            Err(ExchangeError::Timeout) => {
                self.record("", None, music_history::Outcome::Failed);
                return music::timeout();
            }
        };
        match self.ask(&deadline, 2, &music::next_request(2)) {
            Ok(Answer::Done(_)) => {
                let after = music::resolved_title(self.title(&deadline, 3))
                    .filter(|title| before.as_deref() != Some(title.as_str()));
                self.record("", after.as_deref(), music_history::Outcome::Advanced);
                music::advanced(after.as_deref())
            }
            // mpv refuses `playlist-next` when the queue has one entry, and
            // keeps playing what it had.
            Ok(Answer::Failed(_)) => music::no_next(),
            Err(ExchangeError::Timeout) => {
                self.record("", None, music_history::Outcome::Failed);
                music::timeout()
            }
            Err(ExchangeError::Dead(_)) => music::nothing_playing(),
        }
    }

    /// `music_feedback`: attach liked/disliked to the track the user meant —
    /// the one matching `title`, else the last played entry (`Played` or
    /// `Replaced`, the same predicate `music_history::record_feedback` uses) —
    /// without touching the player. Nothing played yet is its own honest
    /// sentence.
    fn feedback(&self, arguments: &Value) -> String {
        let music::FeedbackCall::Run { feedback, title } = music::feedback_call(arguments) else {
            return music::feedback_unknown();
        };
        let Some(path) = self.history.as_deref() else {
            return music::nothing_to_rate();
        };
        let entries = music_history::load(path);
        let target = title
            .as_deref()
            .and_then(|wanted| {
                entries
                    .iter()
                    .rev()
                    .find(|entry| played_equivalent(entry) && entry.title.trim() == wanted)
            })
            .or_else(|| entries.iter().rev().find(|entry| played_equivalent(entry)));
        let Some(target) = target else {
            return music::nothing_to_rate();
        };
        let recorded_title = {
            let title = target.title.trim();
            (!title.is_empty()).then(|| title.to_owned())
        };
        if let Err(error) = music_history::record_feedback(path, title.as_deref(), feedback) {
            eprintln!("nova: no pude guardar la valoración de música: {error}");
            return music::feedback_save_failed(&error.to_string());
        }
        music::feedback_recorded(feedback, recorded_title.as_deref())
    }

    /// One request and its reply, inside the call's remaining budget.
    fn ask(
        &self,
        deadline: &Deadline,
        request_id: u64,
        request: &str,
    ) -> Result<Answer, ExchangeError> {
        let budget = deadline.remaining().ok_or(ExchangeError::Timeout)?;
        (self.io.exchange)(&self.socket, request_id, request, budget)
    }
}

/// The persistent music history file: `<data dir>/nova/assistant-music-history.jsonl`,
/// the same app folder `login-path.json` lives in. Missing directories are
/// created on the first append.
fn music_history_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join(MUSIC_HISTORY_FILE))
}

/// Whether a history entry counts as a track that played: `Played` or
/// `Replaced`, mirroring `music_history::record_feedback` and `taste_note`.
fn played_equivalent(entry: &music_history::MusicEntry) -> bool {
    matches!(
        entry.outcome,
        music_history::Outcome::Played | music_history::Outcome::Replaced
    )
}

/// The session's runtime directory: `$XDG_RUNTIME_DIR`, where the socket of
/// the shared player lives, or the temporary directory when it is not set.
fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// [`music::PLAYER_PROGRAM`] when it is installed: no player, no music tools.
#[cfg(unix)]
fn player_binary() -> Option<PathBuf> {
    music::player_available(pi_rpc::find_program)
        .then(|| pi_rpc::find_program(music::PLAYER_PROGRAM))
        .flatten()
}

/// Unix sockets are how the player is controlled, so the music tools are off
/// everywhere else even when an `mpv` happens to be installed.
#[cfg(not(unix))]
fn player_binary() -> Option<PathBuf> {
    None
}

/// [`music::DOWNLOADER_PROGRAM`], what mpv resolves a search with.
#[cfg(unix)]
fn downloader_binary() -> Option<PathBuf> {
    music::downloader_available(pi_rpc::find_program)
        .then(|| pi_rpc::find_program(music::DOWNLOADER_PROGRAM))
        .flatten()
}

#[cfg(not(unix))]
fn downloader_binary() -> Option<PathBuf> {
    None
}

/// `gentle-stream` when it is installed: the app's own toolchain copy, the
/// one on the PATH, or Gentle Shell's bundled install.
#[cfg(unix)]
fn gentle_stream_binary() -> Option<PathBuf> {
    let app = crate::shared::data_dir::app()
        .map(|dir| {
            dir.join("toolchain")
                .join("music")
                .join("bin")
                .join(stream_music::PROGRAM)
        })
        .filter(|path| path.is_file());
    app.or_else(|| pi_rpc::find_program(stream_music::PROGRAM))
        .or_else(|| {
            dirs::home_dir()
                .map(|home| {
                    home.join(".gentle-shell")
                        .join("music")
                        .join("bin")
                        .join(stream_music::PROGRAM)
                })
                .filter(|path| path.is_file())
        })
}

#[cfg(not(unix))]
fn gentle_stream_binary() -> Option<PathBuf> {
    None
}

/// One `gentle-stream` ctl process, bounded by [`GENTLE_TIMEOUT`]. The
/// process's stdout is returned whole so `parse_ctl` can interpret its
/// envelope; stderr is only the error detail when there is no envelope.
fn run_gentle_ctl(program: &Path, args: &[String]) -> Result<String, String> {
    use std::process::Stdio;

    let mut child = pi_rpc::command(program)
        .args(args)
        .env("PATH", pi_rpc::child_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("gentle-stream no arrancó: {error}"))?;
    let stdout = child.stdout.take().map(drain_pipe);
    let stderr = child.stderr.take().map(drain_pipe);
    let deadline = Instant::now() + GENTLE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("gentle-stream no respondió a tiempo".into());
            }
            Err(error) => return Err(format!("gentle-stream falló: {error}")),
        }
    };
    let stdout = stdout.and_then(|pipe| pipe.join().ok()).unwrap_or_default();
    let stderr = stderr.and_then(|pipe| pipe.join().ok()).unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    if !stdout.trim().is_empty() {
        return Ok(stdout);
    }
    let detail = String::from_utf8_lossy(&stderr)
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .map(str::to_owned);
    Err(detail.unwrap_or_else(|| {
        if status.success() {
            "gentle-stream no respondió".into()
        } else {
            "gentle-stream falló".into()
        }
    }))
}

/// Read one child pipe to the end on its own thread so neither pipe fills
/// while the other waits.
fn drain_pipe(mut pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    })
}

/// Start one detached player on `media`: its own process group, no terminal
/// and no output, so music keeps playing while the app lives and leaves
/// nothing to read when it does not.
#[cfg(unix)]
fn spawn_detached(player: &Path, socket: &Path, media: &str) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt as _;
    use std::process::Stdio;

    let mut command = pi_rpc::command(player);
    command
        .args(music::player_argv(socket, media, music::volume_from_env()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Signalling the app's group must not take the music with it.
        .process_group(0);
    command.spawn().map(drop)
}

#[cfg(not(unix))]
fn spawn_detached(_player: &Path, _socket: &Path, _media: &str) -> std::io::Result<()> {
    Err(std::io::Error::other(
        "mpv is controlled over a Unix socket, which this system does not have",
    ))
}

/// One request/reply on the player's socket. mpv streams events on the same
/// socket, so lines that are not this request's reply are read past, never
/// mistaken for one.
#[cfg(unix)]
fn exchange(
    socket: &Path,
    request_id: u64,
    request: &str,
    budget: Duration,
) -> Result<Answer, ExchangeError> {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::net::UnixStream;

    let mut stream =
        UnixStream::connect(socket).map_err(|error| ExchangeError::Dead(error.to_string()))?;
    stream.set_write_timeout(Some(budget)).ok();
    stream
        .write_all(request.as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .map_err(|error| ExchangeError::Dead(error.to_string()))?;

    let deadline = Instant::now() + budget;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ExchangeError::Timeout);
        }
        reader.get_ref().set_read_timeout(Some(left)).ok();
        line.clear();
        match reader.read_line(&mut line) {
            // A closed socket is a player that exited, not a slow one.
            Ok(0) => return Err(ExchangeError::Dead("mpv closed the socket".into())),
            Ok(_) => {}
            Err(error) => {
                return Err(match error.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                        ExchangeError::Timeout
                    }
                    _ => ExchangeError::Dead(error.to_string()),
                });
            }
        }
        match music::parse_reply(&line, request_id) {
            music::IpcReply::Ignored => continue,
            music::IpcReply::Ok(data) => return Ok(Answer::Done(data)),
            music::IpcReply::Failed(detail) => return Ok(Answer::Failed(detail)),
        }
    }
}

#[cfg(not(unix))]
fn exchange(
    _socket: &Path,
    _request_id: u64,
    _request: &str,
    _budget: Duration,
) -> Result<Answer, ExchangeError> {
    Err(ExchangeError::Dead(
        "mpv is controlled over a Unix socket, which this system does not have".into(),
    ))
}

/// The two effects the launcher tools need, injected so the dispatch is
/// testable without a real desktop or browser: start one program with its
/// argv, and the application directories scanned for `.desktop` files.
type Launch = Rc<dyn Fn(&Path, &[String]) -> std::io::Result<()>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Linux,
    MacOs,
    Other,
}

fn current_platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(unix) {
        Platform::Linux
    } else {
        Platform::Other
    }
}

struct Launcher {
    platform: Platform,
    dirs: Vec<PathBuf>,
    launch: Launch,
}

impl Launcher {
    fn from_env() -> Self {
        Self {
            platform: current_platform(),
            dirs: application_dirs(),
            launch: Rc::new(spawn_detached_launch),
        }
    }

    fn open_app(&self, arguments: &Value) -> String {
        if self.platform == Platform::Other {
            return launcher::unsupported_platform();
        }
        let Some(query) = launcher::app_query(arguments) else {
            return launcher::missing_app();
        };
        if self.platform == Platform::MacOs {
            // macOS has no XDG desktop files: `open -a` resolves the name in
            // the system's application folders itself.
            return self.launch_with(
                Path::new("open"),
                &["-a".to_owned(), query.clone()],
                &launcher::app_opened(&query),
            );
        }
        let apps = scan_apps(&self.dirs);
        let candidates: Vec<launcher::AppCandidate<'_>> = apps
            .iter()
            .map(|app| (app.desktop_id.as_str(), app.display_name.as_str()))
            .collect();
        match launcher::match_app(&candidates, &query) {
            launcher::AppMatch::None => launcher::app_not_found(&query),
            launcher::AppMatch::Ambiguous(matches) => {
                let names: Vec<&str> = matches.iter().map(|(_, name)| *name).collect();
                launcher::app_ambiguous(&query, &names)
            }
            launcher::AppMatch::Found((desktop_id, name)) => {
                let Some(app) = apps
                    .iter()
                    .find(|app| app.desktop_id.as_str() == desktop_id)
                else {
                    return launcher::app_not_found(&query);
                };
                self.launch_with(
                    Path::new("gio"),
                    &["launch".to_owned(), app.path.to_string_lossy().into_owned()],
                    &launcher::app_opened(name),
                )
            }
        }
    }

    fn open_url(&self, arguments: &Value) -> String {
        if self.platform == Platform::Other {
            return launcher::unsupported_platform();
        }
        let Some(url) = launcher::url_argument(arguments) else {
            return launcher::missing_url();
        };
        if !launcher::allowed_url(&url) {
            return launcher::url_rejected();
        }
        match self.open_page(&url) {
            Ok(()) => launcher::url_opened(&url),
            Err(error) => error,
        }
    }

    /// Whether this platform has a browser-opening path at all. The music
    /// fallback chain uses it to decide between the browser, gentle-stream
    /// and the emergency text.
    fn can_open_pages(&self) -> bool {
        self.platform != Platform::Other
    }

    /// Open one already-validated http(s) URL with the desktop launcher. The
    /// same `allowed_url` gate `open_url` uses applies here, so the music
    /// fallback can never hand the browser a non-web scheme.
    fn open_page(&self, url: &str) -> Result<(), String> {
        if self.platform == Platform::Other {
            return Err(launcher::unsupported_platform());
        }
        if !launcher::allowed_url(url) {
            return Err(launcher::url_rejected());
        }
        // The system's default browser without a GPUI context: the app's own
        // `platform::browsers::open` needs a catalogued browser located on
        // disk and `cx.open_url` needs the window, so the desktop launcher
        // does it: `xdg-open` honors the default browser on Linux and `open`
        // does on macOS. The URL is one argv element; no shell reads it.
        let program = match self.platform {
            Platform::Linux => Path::new("xdg-open"),
            Platform::MacOs => Path::new("open"),
            Platform::Other => return Err(launcher::unsupported_platform()),
        };
        (self.launch)(program, std::slice::from_ref(&url.to_owned()))
            .map_err(|error| launcher::spawn_failed(&error.to_string()))
    }

    fn launch_with(&self, program: &Path, args: &[String], success: &str) -> String {
        match (self.launch)(program, args) {
            Ok(()) => success.to_owned(),
            Err(error) => launcher::spawn_failed(&error.to_string()),
        }
    }
}

/// The standard places desktop entries install, most preferred first: the
/// user's own apps before the system ones, then Flatpak's.
fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".local/share")));
    if let Some(data_home) = data_home {
        dirs.push(data_home.join("applications"));
    }
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
    }
    dirs
}

/// One desktop application found on disk.
struct DesktopApp {
    desktop_id: String,
    display_name: String,
    path: PathBuf,
}

/// Read every top-level `*.desktop` entry in `dirs`, in directory order. A
/// desktop id seen in a more preferred directory masks the same id later
/// (including a Hidden one); unreadable files and no-display entries are
/// skipped, and nested directories are never scanned.
fn scan_apps(dirs: &[PathBuf]) -> Vec<DesktopApp> {
    let mut apps: Vec<DesktopApp> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
                continue;
            }
            let Some(desktop_id) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_owned)
            else {
                continue;
            };
            if seen.contains(&desktop_id) {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Some(entry) = launcher::desktop_entry(&content) else {
                continue;
            };
            seen.push(desktop_id.clone());
            if !entry.displays() {
                continue;
            }
            apps.push(DesktopApp {
                desktop_id,
                display_name: entry.name,
                path,
            });
        }
    }
    apps
}

/// Start one detached launcher program with its argv: no terminal, no
/// output, never a shell. The child is reaped on a thread whenever it exits,
/// so a long-lived browser does not linger as a zombie.
fn spawn_detached_launch(program: &Path, args: &[String]) -> std::io::Result<()> {
    use std::process::Stdio;

    let mut child = pi_rpc::command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The tools a voice round can run, with the state they need between calls:
/// the configured city and the place it geocoded to, kept for the whole turn,
/// the one shared music player, and the desktop launcher.
struct AssistantTools {
    city: Option<String>,
    /// The geocoded place, once the city resolved: one geocoding call per
    /// round instead of one per question.
    place: Mutex<Option<open_meteo::Place>>,
    music: Music,
    launcher: Launcher,
}

impl AssistantTools {
    fn from_env() -> Self {
        Self::with_city(assistant::weather_city_from_env())
    }

    fn with_city(city: Option<String>) -> Self {
        Self {
            city,
            place: Mutex::new(None),
            music: Music::from_env(),
            launcher: Launcher::from_env(),
        }
    }

    /// What the model reads back for one tool call. Every failure becomes a
    /// sentence it can answer with, never an error that ends the round.
    fn run(&self, name: &str, arguments: &Value) -> String {
        match name {
            assistant::TOOL_GET_WEATHER => self.weather(),
            assistant::TOOL_WEB_SEARCH => self.search(arguments),
            music::TOOL_PLAY_MUSIC => self.music.play_search(arguments, &self.launcher),
            music::TOOL_PLAY_PLAYLIST => self.music.play_playlist(),
            music::TOOL_MUSIC_STOP => self.music.stop(),
            music::TOOL_MUSIC_NEXT => self.music.next(),
            music::TOOL_MUSIC_VOLUME => self.music.volume(arguments),
            music::TOOL_MUSIC_FEEDBACK => self.music.feedback(arguments),
            launcher::TOOL_OPEN_APP => self.launcher.open_app(arguments),
            launcher::TOOL_OPEN_URL => self.launcher.open_url(arguments),
            other => assistant::unknown_tool(other),
        }
    }

    fn weather(&self) -> String {
        let place = match self.place() {
            Ok(place) => place,
            Err(text) => return text,
        };
        match fetch_text(
            &tool_agent(),
            &open_meteo::forecast_url(place.latitude, place.longitude),
        ) {
            Ok(body) => open_meteo::render_forecast(&body, &place.label())
                .unwrap_or_else(|_| open_meteo::malformed()),
            Err(FetchError::Status(status)) => open_meteo::http_failed(status),
            Err(FetchError::Transport(detail)) => open_meteo::unreachable(&detail),
        }
    }

    fn search(&self, arguments: &Value) -> String {
        let Some(query) = assistant::search_query(arguments) else {
            return duckduckgo::missing_query();
        };
        match fetch_text(&tool_agent(), &duckduckgo::search_url(&query)) {
            Ok(page) if duckduckgo::is_blocked(&page) => duckduckgo::blocked(),
            Ok(page) => {
                let hits = duckduckgo::parse_results(&page);
                if hits.is_empty() {
                    duckduckgo::no_results(&query)
                } else {
                    duckduckgo::render_results(&query, &hits)
                }
            }
            Err(FetchError::Status(status)) => duckduckgo::http_failed(status),
            Err(FetchError::Transport(detail)) => duckduckgo::unreachable(&detail),
        }
    }

    /// The configured city as coordinates, geocoded once and then reused.
    fn place(&self) -> Result<open_meteo::Place, String> {
        let Some(city) = self.city.as_deref() else {
            return Err(open_meteo::not_configured());
        };
        let mut cached = self
            .place
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(place) = cached.as_ref() {
            return Ok(place.clone());
        }
        let place = match fetch_text(&tool_agent(), &open_meteo::geocoding_url(city)) {
            Ok(body) => match open_meteo::parse_geocoding(&body) {
                Ok(place) => place,
                Err(open_meteo::MeteoError::NotFound) => {
                    return Err(open_meteo::city_not_found(city));
                }
                Err(open_meteo::MeteoError::Malformed) => return Err(open_meteo::malformed()),
            },
            Err(FetchError::Status(status)) => return Err(open_meteo::http_failed(status)),
            Err(FetchError::Transport(detail)) => return Err(open_meteo::unreachable(&detail)),
        };
        *cached = Some(place.clone());
        Ok(place)
    }
}

/// The client the tools use: the app's own TLS setup, one bounded call.
fn tool_agent() -> ureq::Agent {
    crate::shared::http::config()
        .http_status_as_error(false)
        .timeout_connect(Some(TOOL_CONNECT_TIMEOUT))
        .timeout_global(Some(TOOL_TIMEOUT))
        .user_agent(TOOL_USER_AGENT)
        .build()
        .into()
}

/// Why a tool's call produced no body.
enum FetchError {
    Status(u16),
    Transport(String),
}

fn fetch_text(agent: &ureq::Agent, url: &str) -> Result<String, FetchError> {
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| FetchError::Transport(error.to_string()))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(FetchError::Status(status));
    }
    let mut body = String::new();
    response
        .body_mut()
        .as_reader()
        .take(TOOL_BODY_BYTES)
        .read_to_string(&mut body)
        .map_err(|error| FetchError::Transport(error.to_string()))?;
    Ok(body)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::rc::Rc;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use gentle_core::llm::{Message, ProviderConfig, build_request};

    use super::*;

    fn provider(style: ApiStyle) -> ProviderConfig {
        ProviderConfig {
            base_url: "http://127.0.0.1:1/v1".into(),
            api_style: style,
            api_key_env: String::new(),
            api_key: None,
            default_model: "test-model".into(),
            headers: Default::default(),
        }
    }

    fn request(style: ApiStyle, url: String) -> Request {
        let key = if style == ApiStyle::Anthropic {
            Some("sk-ant")
        } else {
            Some("sk-test")
        };
        let mut request = build_request(
            &provider(style),
            key,
            &[Message::User("hola".into())],
            "test-model",
            None,
            None,
            None,
        );
        request.url = url;
        request
    }

    /// One canned HTTP/1.1 response with a known body length.
    fn response(status: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    /// A listener on a free local port, and the URL a round posts to.
    fn listener() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/v1/llm", listener.local_addr().unwrap());
        (listener, url)
    }

    fn accept_one(listener: &TcpListener) -> std::net::TcpStream {
        let deadline = Instant::now() + Duration::from_secs(10);
        let (stream, _) = loop {
            match listener.accept() {
                Ok(pair) => break pair,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("no client connected: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        stream
    }

    /// One whole HTTP request (head plus its declared body) as text.
    fn read_request(stream: &mut std::net::TcpStream) -> String {
        let mut sent = Vec::new();
        let mut byte = [0_u8; 1];
        while !sent.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).unwrap() == 0 {
                break;
            }
            sent.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&sent).into_owned();
        let header_end = sent.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let content_length: usize = head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| value.trim().parse().unwrap())
            .unwrap_or(0);
        let mut chunk = [0_u8; 4096];
        while sent.len() < header_end + content_length {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            sent.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8(sent).unwrap()
    }

    /// Serve one request, returning the URL and the bytes the client sent.
    fn serve(answer: Vec<u8>) -> (String, JoinHandle<Vec<u8>>) {
        let (listener, url) = listener();
        let server = std::thread::spawn(move || {
            let mut stream = accept_one(&listener);
            let sent = read_request(&mut stream);
            stream.write_all(&answer).unwrap();
            sent.into_bytes()
        });
        (url, server)
    }

    /// Serve one request per answer, in order, returning every request's text.
    fn serve_many(answers: Vec<Vec<u8>>) -> (String, JoinHandle<Vec<String>>) {
        let (listener, url) = listener();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for answer in answers {
                let mut stream = accept_one(&listener);
                requests.push(read_request(&mut stream));
                stream.write_all(&answer).unwrap();
            }
            requests
        });
        (url, server)
    }

    /// One server-sent event carrying `value`.
    fn sse(value: serde_json::Value) -> String {
        format!("data: {value}\n\n")
    }

    /// A streamed answer with only text.
    fn text_answer(text: &str) -> Vec<u8> {
        let body = format!(
            "{}{}{}",
            sse(serde_json::json!({"choices": [{"delta": {"content": text}}]})),
            sse(serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
            "data: [DONE]\n\n",
        );
        response("200 OK", &body)
    }

    /// A streamed answer that asks for one tool call, with some text first.
    fn tool_answer(call_id: &str, name: &str, arguments: &str, text: &str) -> Vec<u8> {
        let body = format!(
            "{}{}{}{}",
            sse(serde_json::json!({"choices": [{"delta": {"content": text}}]})),
            sse(serde_json::json!({
                "choices": [{"delta": {"tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "function": {"name": name, "arguments": arguments},
                }]}}]
            })),
            sse(serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
            "data: [DONE]\n\n",
        );
        response("200 OK", &body)
    }

    /// The JSON body one served request carried.
    fn body_of(request: &str) -> Value {
        let body = request.split_once("\r\n\r\n").unwrap().1;
        serde_json::from_str(body).unwrap()
    }

    fn run(style: ApiStyle, answer: Vec<u8>) -> (Result<String, TurnError>, String) {
        let (url, server) = serve(answer);
        let result = stream_text(&request(style, url), style);
        let sent = String::from_utf8(server.join().unwrap()).unwrap();
        (result, sent)
    }

    #[test]
    fn gzip_encoded_response_is_decoded_before_parsing() {
        let plain = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hola gzip\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(plain.as_bytes()).unwrap();
        let gzipped = encoder.finish().unwrap();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            gzipped.len()
        );
        let mut answer = head.into_bytes();
        answer.extend_from_slice(&gzipped);
        let (reply, _) = run(ApiStyle::Chat, answer);
        assert_eq!(reply.unwrap(), "Hola gzip!");
    }

    #[test]
    fn single_oversized_read_is_not_mistaken_for_invalid_utf8() {
        // On localhost a whole SSE event larger than MAX_PENDING can arrive
        // in one read; the stream must accept it as valid UTF-8.
        let long = "A".repeat(6000);
        let body = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{long}\"}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"!\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut answer = head.into_bytes();
        answer.extend_from_slice(body.as_bytes());
        let (reply, _) = run(ApiStyle::Chat, answer);
        assert_eq!(reply.unwrap(), format!("{long}!"));
    }

    #[test]
    fn non_utf8_error_body_survives_lossily() {
        let head = "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\nContent-Length: 8\r\nConnection: close\r\n\r\n"
            .as_bytes()
            .to_vec();
        let mut answer = head;
        answer.extend_from_slice(&[0xff, 0xfe, b' ', b'e', b'r', b'r', b'o', b'r']);
        let (reply, _) = run(ApiStyle::Chat, answer);
        match reply {
            Err(TurnError::Http { status, snippet }) => {
                assert_eq!(status, 500);
                assert!(snippet.contains("error"), "{snippet}");
            }
            other => panic!("expected HTTP 500 with a snippet, got {other:?}"),
        }
    }

    #[test]
    fn invalid_utf8_mid_stream_fails_fast() {
        let mut body = b"data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n".to_vec();
        // An invalid sequence that never completes: the stream must fail
        // instead of buffering these bytes forever.
        body.extend_from_slice(&[0xff, 0xfe, 0xfd]);
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut answer = head.into_bytes();
        answer.extend_from_slice(&body);
        let (reply, _) = run(ApiStyle::Chat, answer);
        match reply {
            Err(TurnError::Stream(message)) => {
                assert!(message.contains("invalid UTF-8"), "{message}");
            }
            other => panic!("expected a stream error, got {other:?}"),
        }
    }

    #[test]
    fn chat_stream_assembles_the_full_reply() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            "event: message\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (reply, sent) = run(ApiStyle::Chat, response("200 OK", body));
        assert_eq!(reply.unwrap(), "Hello!");
        assert!(sent.starts_with("POST /v1/llm HTTP/1.1"), "{sent}");
        assert!(
            sent.to_ascii_lowercase()
                .contains("authorization: bearer sk-test"),
            "{sent}"
        );
        assert!(sent.contains("\"stream\":true"), "{sent}");
    }

    #[test]
    fn anthropic_stream_assembles_the_full_reply() {
        let body = concat!(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hola\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" Nova\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let (reply, sent) = run(ApiStyle::Anthropic, response("200 OK", body));
        assert_eq!(reply.unwrap(), "Hola Nova");
        assert!(sent.contains("/v1/llm"), "{sent}");
        assert!(
            sent.to_ascii_lowercase().contains("x-api-key: sk-ant"),
            "{sent}"
        );
        assert!(
            sent.to_ascii_lowercase()
                .contains("anthropic-version: 2023-06-01"),
            "{sent}"
        );
    }

    #[test]
    fn http_errors_include_status_and_body_snippet() {
        for (status, code, detail) in [
            ("401 Unauthorized", "401", "invalid api key"),
            ("500 Internal Server Error", "500", "provider overloaded"),
        ] {
            let answer = response(status, detail);
            let (reply, _) = run(ApiStyle::Chat, answer);
            let error = reply.unwrap_err();
            let message = error.to_string();
            assert!(matches!(error, TurnError::Http { .. }), "{message}");
            assert!(
                message.contains(code) && message.contains(detail),
                "{message}"
            );
        }
    }

    #[test]
    fn a_stream_without_a_finish_event_is_truncated() {
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
        let (reply, _) = run(ApiStyle::Chat, response("200 OK", body));
        let error = reply.unwrap_err();
        let message = error.to_string();
        assert!(matches!(error, TurnError::Stream(_)), "{message}");
        assert!(message.contains("finish"), "{message}");
    }

    fn session(entries: &[serde_json::Value]) -> String {
        let mut text = r#"{"type":"session","version":3,"id":"s1"}
"#
        .to_string();
        for entry in entries {
            text.push_str(&entry.to_string());
            text.push('\n');
        }
        text
    }

    fn entry(id: &str, parent: Option<&str>, message: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "type": "message", "id": id, "parentId": parent,
            "message": message,
        })
    }

    fn config_at(dir: &std::path::Path, base_url: &str) -> std::path::PathBuf {
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            format!(
                "default_provider = \"local\"\nsystem_prompt = \"SYS\"\n\n[providers.local]\nbase_url = \"{base_url}\"\napi_style = \"chat\"\napi_key_env = \"\"\ndefault_model = \"test-model\"\n"
            ),
        )
        .unwrap();
        path
    }

    fn config_with_fallback(
        dir: &std::path::Path,
        primary_url: &str,
        fallback_url: &str,
        fallback_provider: Option<&str>,
    ) -> std::path::PathBuf {
        let fallback = fallback_provider
            .map(|name| format!("fallback_provider = \"{name}\"\n"))
            .unwrap_or_default();
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            format!(
                "default_provider = \"local\"\n{fallback}system_prompt = \"SYS\"\n\n[providers.local]\nbase_url = \"{primary_url}\"\napi_style = \"chat\"\napi_key_env = \"\"\ndefault_model = \"primary-model\"\n\n[providers.backup]\nbase_url = \"{fallback_url}\"\napi_style = \"anthropic\"\napi_key_env = \"\"\ndefault_model = \"backup-model\"\n\n[providers.backup.headers]\n\"X-Backup\" = \"yes\"\n"
            ),
        )
        .unwrap();
        path
    }

    fn anthropic_text_answer(text: &str) -> Vec<u8> {
        let body = format!(
            "{}{}{}",
            sse(serde_json::json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": text},
            })),
            sse(serde_json::json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
            })),
            sse(serde_json::json!({"type": "message_stop"})),
        );
        response("200 OK", &body)
    }

    /// Serve one answer per connection for `observe`, counting connections so
    /// a test can prove no retry happened after the first response.
    fn serve_over_and_count(
        answer: Vec<u8>,
        observe: Duration,
    ) -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        JoinHandle<Vec<String>>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (listener, url) = listener();
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let deadline = Instant::now() + observe;
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        stream
                            .set_write_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        requests.push(read_request(&mut stream));
                        stream.write_all(&answer).unwrap();
                        seen.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("accept failed: {error}"),
                }
            }
            requests
        });
        (url, count, server)
    }

    #[test]
    fn context_messages_map_compacted_session_history_and_drop_tool_noise() {
        use gentle_core::llm::Message;

        let history = session(&[
            entry(
                "a",
                None,
                serde_json::json!({"role": "user", "content": [{"type": "text", "text": "older"}]}),
            ),
            entry(
                "b",
                Some("a"),
                serde_json::json!({"role": "assistant", "content": [{"type": "text", "text": "answer"}]}),
            ),
            entry(
                "c",
                Some("b"),
                serde_json::json!({"role": "assistant", "content": [
                    {"type": "text", "text": "with tool"},
                    {"type": "toolCall", "name": "read"}
                ]}),
            ),
            entry(
                "d",
                Some("c"),
                serde_json::json!({"role": "toolResult", "content": [{"type": "text", "text": "noise"}]}),
            ),
            serde_json::json!({"type": "compaction", "id": "e", "parentId": "d",
                "summary": "earlier work", "firstKeptEntryId": "b"}),
            entry(
                "f",
                Some("e"),
                serde_json::json!({"role": "user", "content": "kept"}),
            ),
        ]);
        assert_eq!(
            context_messages(&history),
            vec![
                Message::User("earlier work".into()),
                Message::Assistant {
                    text: "answer".into(),
                    tool_calls: Vec::new(),
                },
                Message::Assistant {
                    text: "with tool".into(),
                    tool_calls: Vec::new(),
                },
                Message::User("kept".into()),
            ]
        );
        assert!(context_messages("not a session").is_empty());
    }

    #[test]
    fn round_carries_the_clock_and_the_tools_with_the_system_prompt_first() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Reply\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (url, server) = serve(response("200 OK", body));
        let dir = tempfile::tempdir().unwrap();
        let path = config_at(dir.path(), &url);
        let history = session(&[entry(
            "a",
            None,
            serde_json::json!({"role": "user", "content": "before"}),
        )]);

        let reply = round(&history, "now", &path).unwrap();
        assert_eq!(reply, "Reply!");
        let sent = String::from_utf8(server.join().unwrap()).unwrap();
        assert!(
            sent.starts_with("POST /v1/llm/chat/completions HTTP/1.1"),
            "{sent}"
        );
        let sent_body = sent.split_once("\r\n\r\n").unwrap().1;
        let json: serde_json::Value = serde_json::from_str(sent_body).unwrap();
        assert_eq!(json["system"], serde_json::Value::Null);
        // The round offers its tools and states the date and time, so the
        // model can answer about the clock without asking for anything.
        let tools = json["tools"].as_array().unwrap();
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "get_weather",
                "web_search",
                "play_music",
                "play_playlist",
                "music_stop",
                "music_next",
                "music_volume",
                "music_feedback",
                "open_app",
                "open_url",
            ]
        );
        let messages = json["messages"].as_array().unwrap();
        let roles: Vec<_> = messages
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["system", "user", "user"]);
        let system = messages[0]["content"].as_str().unwrap();
        assert!(system.starts_with("SYS\n\n"), "{system}");
        assert!(
            system.contains("Fecha y hora local del sistema: ") && system.contains("(UTC"),
            "{system}"
        );
        assert_eq!(messages[1]["content"], "before");
        assert_eq!(messages[2]["content"], "now");
        assert_eq!(json["model"], "test-model");
    }

    #[test]
    fn a_failed_round_retries_once_on_the_fallback_provider() {
        for (label, primary_failure) in [
            (
                "http 429",
                response(
                    "429 Too Many Requests",
                    "{\"error\":{\"type\":\"FreeUsageLimitError\",\"message\":\"quota exhausted\"}}",
                ),
            ),
            (
                "truncated stream",
                response(
                    "200 OK",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                ),
            ),
        ] {
            let (primary_url, primary_server) = serve(primary_failure);
            let (fallback_url, fallback_server) =
                serve(anthropic_text_answer("Respuesta de respaldo"));
            let dir = tempfile::tempdir().unwrap();
            let path =
                config_with_fallback(dir.path(), &primary_url, &fallback_url, Some("backup"));

            let reply = round_with("", "hola", &path, None, &|_: &str, _: &Value| {
                panic!("no tool call expected")
            })
            .unwrap_or_else(|error| panic!("{label}: expected fallback reply, got {error}"));
            assert_eq!(reply, "Respuesta de respaldo", "{label}");

            let primary = String::from_utf8(primary_server.join().unwrap()).unwrap();
            assert!(
                primary.starts_with("POST /v1/llm/chat/completions HTTP/1.1"),
                "{label}: {primary}"
            );
            assert_eq!(body_of(&primary)["model"], "primary-model", "{label}");

            let fallback = String::from_utf8(fallback_server.join().unwrap()).unwrap();
            assert!(
                fallback.starts_with("POST /v1/llm/messages HTTP/1.1"),
                "{label}: {fallback}"
            );
            assert!(
                fallback.to_ascii_lowercase().contains("x-backup: yes"),
                "{label}: {fallback}"
            );
            assert_eq!(body_of(&fallback)["model"], "backup-model", "{label}");
        }
    }

    #[test]
    fn when_both_providers_fail_the_fallback_error_is_surfaced() {
        let (primary_url, primary_server) = serve(response(
            "429 Too Many Requests",
            "{\"error\":{\"type\":\"FreeUsageLimitError\",\"message\":\"primary quota\"}}",
        ));
        let (fallback_url, fallback_server) = serve(response(
            "503 Service Unavailable",
            "fallback provider overloaded",
        ));
        let dir = tempfile::tempdir().unwrap();
        let path = config_with_fallback(dir.path(), &primary_url, &fallback_url, Some("backup"));

        let error = round_with("", "hola", &path, None, &|_: &str, _: &Value| {
            panic!("no tool call expected")
        })
        .unwrap_err();
        match &error {
            TurnError::Http { status, snippet } => {
                assert_eq!(*status, 503, "{error}");
                assert!(snippet.contains("fallback provider overloaded"), "{error}");
            }
            other => panic!("expected the fallback HTTP error, got {other:?}"),
        }
        primary_server.join().unwrap();
        let fallback = String::from_utf8(fallback_server.join().unwrap()).unwrap();
        assert!(
            fallback.starts_with("POST /v1/llm/messages HTTP/1.1"),
            "{fallback}"
        );
    }

    #[test]
    fn without_a_distinct_fallback_provider_a_primary_failure_makes_exactly_one_attempt() {
        for fallback_provider in [None, Some("local")] {
            let (url, count, server) = serve_over_and_count(
                response("429 Too Many Requests", "primary quota"),
                Duration::from_millis(500),
            );
            let dir = tempfile::tempdir().unwrap();
            let path = config_with_fallback(dir.path(), &url, &url, fallback_provider);

            let error = round_with("", "hola", &path, None, &|_: &str, _: &Value| {
                panic!("no tool call expected")
            })
            .unwrap_err();
            assert!(
                matches!(error, TurnError::Http { status: 429, .. }),
                "{fallback_provider:?}: {error:?}"
            );
            let requests = server.join().unwrap();
            assert_eq!(requests.len(), 1, "{fallback_provider:?}: {requests:?}");
            assert_eq!(
                count.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "{fallback_provider:?}: exactly one primary attempt"
            );
        }
    }

    #[test]
    fn a_tool_call_is_executed_and_its_result_goes_back_to_the_model() {
        let (url, server) = serve_many(vec![
            tool_answer(
                "call_1",
                "web_search",
                "{\"query\":\"clima en Santiago\"}",
                "Busco.",
            ),
            text_answer("En Santiago hay 18 grados."),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let path = config_at(dir.path(), &url);
        let seen = std::cell::RefCell::new(Vec::new());

        let reply = round_with(
            "",
            "¿qué clima hace?",
            &path,
            None,
            &|name: &str, arguments: &Value| {
                seen.borrow_mut().push((name.to_owned(), arguments.clone()));
                "Resultados de DuckDuckGo para «clima en Santiago»: 1. Meteored".to_owned()
            },
        )
        .unwrap();

        assert_eq!(reply, "En Santiago hay 18 grados.");
        assert_eq!(
            seen.into_inner(),
            vec![(
                "web_search".to_owned(),
                serde_json::json!({ "query": "clima en Santiago" })
            )]
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        // The first call offers the tools; the second carries the round trip.
        let first = body_of(&requests[0]);
        assert_eq!(first["tools"][1]["function"]["name"], "web_search");
        let second = body_of(&requests[1]);
        let messages = second["messages"].as_array().unwrap();
        let asked = messages
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap();
        assert_eq!(asked["tool_calls"][0]["id"], "call_1");
        assert_eq!(asked["tool_calls"][0]["function"]["name"], "web_search");
        let result = messages.last().unwrap();
        assert_eq!(result["role"], "tool");
        assert_eq!(result["tool_call_id"], "call_1");
        assert!(
            result["content"].as_str().unwrap().contains("Meteored"),
            "{result}"
        );
    }

    #[test]
    fn the_tool_loop_withholds_the_tools_on_its_last_call() {
        let answers: Vec<Vec<u8>> = (0..assistant::MAX_TOOL_ITERATIONS)
            .map(|index| tool_answer(&format!("call_{index}"), "get_weather", "{}", "Consulto."))
            .collect();
        let (url, server) = serve_many(answers);
        let dir = tempfile::tempdir().unwrap();
        let path = config_at(dir.path(), &url);
        let calls = std::cell::Cell::new(0);

        let reply = round_with("", "¿va a llover?", &path, None, &|_: &str, _: &Value| {
            calls.set(calls.get() + 1);
            "Clima: no pude conectarme con Open-Meteo (timed out).".to_owned()
        })
        .unwrap();

        // Even a model that only ever asks for tools leaves a reply behind.
        assert_eq!(reply, "Consulto.");
        assert_eq!(calls.get(), assistant::MAX_TOOL_ITERATIONS - 1);
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), assistant::MAX_TOOL_ITERATIONS);
        for (index, request) in requests.iter().enumerate() {
            let body = body_of(request);
            let offered = body.get("tools").is_some();
            assert_eq!(
                offered,
                index + 1 < assistant::MAX_TOOL_ITERATIONS,
                "request {index}: {body}"
            );
        }
        // Every tool result the model read was the executor's own sentence,
        // so a failed HTTP call still reaches it as words it can answer with.
        let last = body_of(&requests[assistant::MAX_TOOL_ITERATIONS - 1]);
        let results: Vec<&Value> = last["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .collect();
        assert_eq!(results.len(), assistant::MAX_TOOL_ITERATIONS - 1);
        assert!(
            results[0]["content"]
                .as_str()
                .unwrap()
                .contains("Open-Meteo"),
            "{results:?}"
        );
    }

    #[test]
    fn the_weather_tool_without_a_city_says_so_without_a_request() {
        let tools = AssistantTools::with_city(None);
        assert_eq!(
            tools.run(assistant::TOOL_GET_WEATHER, &serde_json::json!({})),
            open_meteo::not_configured()
        );
    }

    #[test]
    fn a_search_without_a_query_and_an_unknown_tool_answer_in_words() {
        let tools = AssistantTools::with_city(None);
        assert_eq!(
            tools.run(assistant::TOOL_WEB_SEARCH, &serde_json::json!({})),
            duckduckgo::missing_query()
        );
        assert_eq!(
            tools.run("current_time", &serde_json::json!({})),
            assistant::unknown_tool("current_time")
        );
    }

    // ---- music (S3/T4): the dispatch, with the player injected -----------

    /// The title mpv really reported for `ytdl://ytsearch1:lofi hip hop`.
    const TITLE: &str = "lofi hip hop radio 📚 beats to relax/study to 2026-12-13 20:06";
    const SOCKET: &str = "/run/user/1000/nova-mpv.sock";

    /// What a fake player was asked, in order.
    type Log = Rc<RefCell<Vec<String>>>;

    /// A player that answers from a script and records what it was asked:
    /// every request line, and every media it was spawned on.
    fn music_with(
        playlist: Option<&str>,
        player: bool,
        downloader: bool,
        answers: Vec<Result<Answer, ExchangeError>>,
    ) -> (Music, Log, Log) {
        let queue = Rc::new(RefCell::new(VecDeque::from(answers)));
        let requests = Rc::new(RefCell::new(Vec::new()));
        let spawns = Rc::new(RefCell::new(Vec::new()));
        let seen = requests.clone();
        let started = spawns.clone();
        let exchange = Rc::new(
            move |_socket: &Path, _id: u64, request: &str, _budget: Duration| {
                seen.borrow_mut().push(request.to_owned());
                queue
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or(Err(ExchangeError::Timeout))
            },
        );
        let spawn = Rc::new(move |_player: &Path, _socket: &Path, media: &str| {
            started.borrow_mut().push(media.to_owned());
            Ok(())
        });
        let music = Music {
            socket: PathBuf::from(SOCKET),
            playlist: playlist.map(str::to_owned),
            local_dir: None,
            player: player.then(|| PathBuf::from("/usr/bin/mpv")),
            downloader: downloader.then(|| PathBuf::from("/home/quien/.local/bin/yt-dlp")),
            gentle: None,
            io: Player { spawn, exchange },
            history: None,
        };
        (music, requests, spawns)
    }

    /// The `command` array of every request line a fake player received.
    fn commands(requests: &Log) -> Vec<Vec<String>> {
        requests
            .borrow()
            .iter()
            .map(|line| {
                assert_eq!(line.lines().count(), 1, "one line per request: {line}");
                let json: Value = serde_json::from_str(line).unwrap();
                json["command"]
                    .as_array()
                    .unwrap()
                    .iter()
                    // A volume is a JSON number, not a string like the rest.
                    .map(|part| match part {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect()
            })
            .collect()
    }

    fn no_launcher() -> Launcher {
        Launcher {
            platform: Platform::Linux,
            dirs: Vec::new(),
            launch: Rc::new(|_: &Path, _: &[String]| panic!("unexpected launch")),
        }
    }

    fn tools_with(music: Music) -> AssistantTools {
        AssistantTools {
            city: None,
            place: Mutex::new(None),
            music,
            launcher: no_launcher(),
        }
    }

    /// What a fake launcher was asked, in order.
    type LaunchLog = Rc<RefCell<Vec<(PathBuf, Vec<String>)>>>;

    /// A launcher over `dirs` whose spawns are recorded instead of run.
    fn launcher_with(
        platform: Platform,
        dirs: Vec<PathBuf>,
        failure: Option<&'static str>,
    ) -> (Launcher, LaunchLog) {
        let log: LaunchLog = Rc::new(RefCell::new(Vec::new()));
        let seen = log.clone();
        let launch: Launch = Rc::new(move |program: &Path, args: &[String]| {
            seen.borrow_mut()
                .push((program.to_path_buf(), args.to_vec()));
            match failure {
                Some(detail) => Err(std::io::Error::other(detail)),
                None => Ok(()),
            }
        });
        (
            Launcher {
                platform,
                dirs,
                launch,
            },
            log,
        )
    }

    fn tools_with_launcher(launcher: Launcher) -> AssistantTools {
        let (music, _, _) = music_with(None, false, false, Vec::new());
        tools_with_music_and_launcher(music, launcher)
    }

    fn tools_with_music_and_launcher(music: Music, launcher: Launcher) -> AssistantTools {
        AssistantTools {
            city: None,
            place: Mutex::new(None),
            music,
            launcher,
        }
    }

    type GentleLog = Rc<RefCell<Vec<(PathBuf, Vec<String>)>>>;

    /// A fake gentle-stream player: records every ctl call and answers the
    /// scripted stdout or error.
    fn gentle_with(reply: Result<&'static str, &'static str>, log: GentleLog) -> Gentle {
        let reply = reply.map(str::to_owned).map_err(str::to_owned);
        Gentle {
            program: PathBuf::from("/usr/bin/gentle-stream"),
            run: Rc::new(move |program: &Path, args: &[String]| {
                log.borrow_mut()
                    .push((program.to_path_buf(), args.to_vec()));
                reply.clone()
            }),
        }
    }

    fn write_desktop(dir: &Path, id: &str, content: &str) {
        std::fs::write(dir.join(format!("{id}.desktop")), content).unwrap();
    }

    #[test]
    fn play_music_searches_on_a_fresh_detached_player() {
        let (music, requests, spawns) = music_with(
            None,
            true,
            true,
            vec![
                Err(ExchangeError::Dead("no such file".into())),
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
            ],
        );
        let answer = tools_with(music).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "  lofi hip hop " }),
        );

        // One detached instance on the search URL, one argv element.
        assert_eq!(*spawns.borrow(), vec!["ytdl://ytsearch1:lofi hip hop"]);
        // Nothing of ours was playing, so the title it reports is the answer.
        assert_eq!(answer, music::started(TITLE));
        assert_eq!(
            commands(&requests),
            vec![
                vec!["get_property".to_owned(), "path".to_owned()],
                vec!["get_property".to_owned(), "media-title".to_owned()],
            ]
        );
    }

    #[test]
    fn play_music_replaces_what_the_shared_player_had() {
        let (music, requests, spawns) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(
                    "https://www.youtube.com/watch?v=rFZHOHl-L8A"
                )))),
                Ok(Answer::Done(Some(serde_json::json!("una cosa")))),
                Ok(Answer::Done(None)),
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
            ],
        );
        let answer = tools_with(music).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );

        assert!(spawns.borrow().is_empty(), "the live instance is reused");
        assert_eq!(answer, music::started(TITLE));
        let commands = commands(&requests);
        assert_eq!(
            commands[2],
            vec![
                "loadfile".to_owned(),
                "ytdl://ytsearch1:lofi hip hop".to_owned(),
                "replace".to_owned(),
            ]
        );
    }

    #[test]
    fn the_same_media_is_not_restarted() {
        // The player resolved the configured URL to itself: already playing.
        let (music, requests, spawns) = music_with(
            Some("https://radio.test/live"),
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(
                    "https://radio.test/live"
                )))),
                Ok(Answer::Done(Some(serde_json::json!("Radio Nova")))),
            ],
        );
        let answer = tools_with(music).run(music::TOOL_PLAY_PLAYLIST, &serde_json::json!({}));

        assert_eq!(answer, music::already_playing(Some("Radio Nova")));
        assert!(spawns.borrow().is_empty());
        assert!(
            !commands(&requests)
                .iter()
                .any(|command| command[0] == "loadfile"),
            "{requests:?}"
        );
    }

    #[test]
    fn play_playlist_without_the_variable_says_so_and_does_nothing() {
        let (music, requests, spawns) = music_with(None, true, true, Vec::new());
        let answer = tools_with(music).run(music::TOOL_PLAY_PLAYLIST, &serde_json::json!({}));

        assert_eq!(answer, music::playlist_not_configured());
        assert!(spawns.borrow().is_empty());
        assert!(requests.borrow().is_empty());
    }

    #[test]
    fn play_playlist_loads_the_configured_url() {
        let (music, requests, spawns) = music_with(
            Some("  https://www.youtube.com/playlist?list=PL123  "),
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(
                    "https://www.youtube.com/watch?v=otra"
                )))),
                Ok(Answer::Done(Some(serde_json::json!("otra cosa")))),
                Ok(Answer::Done(None)),
                Ok(Answer::Done(Some(serde_json::json!("Lista de casa")))),
            ],
        );
        let answer = tools_with(music).run(music::TOOL_PLAY_PLAYLIST, &serde_json::json!({}));

        assert_eq!(answer, music::started("Lista de casa"));
        assert!(spawns.borrow().is_empty());
        assert_eq!(
            commands(&requests)[2],
            vec![
                "loadfile".to_owned(),
                "https://www.youtube.com/playlist?list=PL123".to_owned(),
                "replace".to_owned(),
            ]
        );
    }

    #[test]
    fn music_stop_stops_what_is_playing_and_says_what_it_was() {
        let (music, requests, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
                Ok(Answer::Done(None)),
            ],
        );
        let answer = tools_with(music).run(music::TOOL_MUSIC_STOP, &serde_json::json!({}));

        assert_eq!(answer, music::stopped(Some(TITLE)));
        assert_eq!(
            commands(&requests),
            vec![
                vec!["get_property".to_owned(), "media-title".to_owned()],
                vec!["stop".to_owned()],
            ]
        );
    }

    #[test]
    fn music_stop_with_nothing_playing_says_so() {
        let (music, _, spawns) = music_with(
            None,
            true,
            true,
            vec![Err(ExchangeError::Dead("refused".into()))],
        );
        let answer = tools_with(music).run(music::TOOL_MUSIC_STOP, &serde_json::json!({}));

        assert_eq!(answer, music::nothing_playing());
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn music_next_advances_and_reports_the_new_title() {
        let (music, requests, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!("Uno")))),
                Ok(Answer::Done(None)),
                Ok(Answer::Done(Some(serde_json::json!("Dos")))),
            ],
        );
        let answer = tools_with(music).run(music::TOOL_MUSIC_NEXT, &serde_json::json!({}));

        assert_eq!(answer, music::advanced(Some("Dos")));
        assert_eq!(commands(&requests)[1], vec!["playlist-next".to_owned()]);
    }

    #[test]
    fn music_next_with_one_entry_says_there_is_no_next() {
        // mpv's own answer to `playlist-next` with a single entry.
        let (music, _, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!("Uno")))),
                Ok(Answer::Failed("error running command".to_owned())),
            ],
        );
        let answer = tools_with(music).run(music::TOOL_MUSIC_NEXT, &serde_json::json!({}));

        assert_eq!(answer, music::no_next());
    }

    #[test]
    fn a_missing_player_or_downloader_falls_back_without_a_spawn() {
        let (music, requests, spawns) = music_with(None, false, false, Vec::new());
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        let tools = tools_with_music_and_launcher(music, launcher);
        assert_eq!(
            tools.run(
                music::TOOL_PLAY_MUSIC,
                &serde_json::json!({ "query": "lofi" })
            ),
            music::browser_fallback("lofi")
        );
        assert_eq!(launches.borrow().len(), 1);
        assert_eq!(
            tools.run(music::TOOL_PLAY_PLAYLIST, &serde_json::json!({})),
            music::player_missing()
        );
        assert!(spawns.borrow().is_empty());
        assert!(requests.borrow().is_empty());

        // A player without the downloader can still play a configured URL,
        // while a search falls back to the browser without spawning mpv.
        let (music, requests, spawns) =
            music_with(Some("https://radio.test/live"), true, false, Vec::new());
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        let tools = tools_with_music_and_launcher(music, launcher);
        assert_eq!(
            tools.run(
                music::TOOL_PLAY_MUSIC,
                &serde_json::json!({ "query": "lofi" })
            ),
            music::browser_fallback("lofi")
        );
        assert_eq!(launches.borrow().len(), 1);
        assert!(spawns.borrow().is_empty());
        assert!(requests.borrow().is_empty());
    }

    /// A folder with the audio files the local lookup tests pretend to find.
    fn local_folder(names: &[&str]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for name in names {
            std::fs::write(folder.path().join(name), b"").unwrap();
        }
        folder
    }

    #[test]
    fn a_local_match_plays_the_file_without_the_downloader() {
        const FILE: &str = "3AM - ALBA (Video Oficial) [cm-ezE4URyg].opus";
        let folder = local_folder(&[FILE]);
        // No downloader at all: a local file must not need one.
        let (mut music, _, spawns) = music_with(
            None,
            true,
            false,
            vec![
                Err(ExchangeError::Dead("gone".into())),
                Ok(Answer::Done(Some(serde_json::json!(FILE)))),
            ],
        );
        music.local_dir = Some(folder.path().to_path_buf());
        let answer = tools_with(music).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "3AM ALBA" }),
        );
        assert_eq!(answer, music::started(FILE));
        assert_eq!(
            *spawns.borrow(),
            vec![folder.path().join(FILE).display().to_string()]
        );
    }

    #[test]
    fn a_query_the_folder_does_not_have_falls_back_without_spawning() {
        let folder = local_folder(&["3AM - ALBA.opus"]);
        let (mut music, _, spawns) = music_with(None, true, false, Vec::new());
        music.local_dir = Some(folder.path().to_path_buf());
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        assert_eq!(
            tools_with_music_and_launcher(music, launcher).run(
                music::TOOL_PLAY_MUSIC,
                &serde_json::json!({ "query": "lofi hip hop" })
            ),
            music::browser_fallback("lofi hip hop")
        );
        assert_eq!(launches.borrow().len(), 1);
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn a_query_without_track_words_shuffles_the_local_folder() {
        let folder = local_folder(&["a.opus", "b.opus"]);
        let (mut music, _, spawns) = music_with(
            None,
            true,
            false,
            vec![
                Err(ExchangeError::Dead("gone".into())),
                Ok(Answer::Done(Some(serde_json::json!("a.opus")))),
            ],
        );
        music.local_dir = Some(folder.path().to_path_buf());
        let answer = tools_with(music).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "mi música" }),
        );
        assert!(answer.starts_with("Música: "), "{answer}");
        let spawns = spawns.borrow();
        assert_eq!(spawns.len(), 1);
        let name = std::path::Path::new(&spawns[0])
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        assert!(name == "a.opus" || name == "b.opus", "{name}");
    }

    #[test]
    fn play_music_with_no_mpv_opens_the_youtube_search_in_the_browser() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("assistant-music-history.jsonl");
        let (mut music, requests, spawns) = music_with(None, false, false, Vec::new());
        music.history = Some(history.clone());
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        let tools = tools_with_music_and_launcher(music, launcher);

        let answer = tools.run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "  lofi hip hop " }),
        );

        assert_eq!(answer, music::browser_fallback("lofi hip hop"));
        assert_eq!(
            *launches.borrow(),
            vec![(
                PathBuf::from("xdg-open"),
                vec!["https://www.youtube.com/results?search_query=lofi%20hip%20hop".to_owned()],
            )]
        );
        assert!(requests.borrow().is_empty());
        assert!(spawns.borrow().is_empty());
        let entries = music_history::load(&history);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source, "lofi hip hop");
        assert_eq!(entries[0].outcome, music_history::Outcome::Played);
    }

    #[test]
    fn play_music_without_yt_dlp_opens_the_youtube_search_in_the_browser() {
        let (music, requests, spawns) = music_with(None, true, false, Vec::new());
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        let tools = tools_with_music_and_launcher(music, launcher);

        let answer = tools.run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );

        assert_eq!(answer, music::browser_fallback("lofi hip hop"));
        assert_eq!(launches.borrow().len(), 1);
        assert!(requests.borrow().is_empty());
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn a_failed_mpv_play_falls_back_to_the_browser() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("assistant-music-history.jsonl");
        let (mut music, requests, spawns) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(
                    "https://www.youtube.com/watch?v=otra"
                )))),
                Ok(Answer::Done(Some(serde_json::json!("otra cosa")))),
                Ok(Answer::Failed("invalid parameter".to_owned())),
            ],
        );
        music.history = Some(history.clone());
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        let tools = tools_with_music_and_launcher(music, launcher);

        let answer = tools.run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );

        assert_eq!(answer, music::browser_fallback("lofi hip hop"));
        assert_eq!(launches.borrow().len(), 1);
        assert_eq!(commands(&requests).len(), 3);
        assert!(spawns.borrow().is_empty());
        let entries = music_history::load(&history);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].outcome, music_history::Outcome::Played);
    }

    #[test]
    fn a_browser_that_cannot_open_falls_back_to_gentle_stream() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("assistant-music-history.jsonl");
        let (mut music, _, _) = music_with(None, false, false, Vec::new());
        music.history = Some(history.clone());
        let log: GentleLog = Rc::new(RefCell::new(Vec::new()));
        music.gentle = Some(gentle_with(
            Ok(
                r#"{"ok": true, "running": true, "playing": true, "volume": 80, "name": "Cafe Rain", "genre": "jazz", "mood": "rainy cafe"}"#,
            ),
            log.clone(),
        ));
        let (launcher, launches) = launcher_with(
            Platform::Linux,
            Vec::new(),
            Some("no such file or directory"),
        );
        let tools = tools_with_music_and_launcher(music, launcher);

        let answer = tools.run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );

        assert_eq!(answer, music::gentle_stream_fallback(Some("Cafe Rain")));
        assert_eq!(launches.borrow().len(), 1, "browser was tried first");
        assert_eq!(
            *log.borrow(),
            vec![(
                PathBuf::from("/usr/bin/gentle-stream"),
                vec!["ctl".to_owned(), "start".to_owned(), "--json".to_owned()],
            )]
        );
        let entries = music_history::load(&history);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].outcome, music_history::Outcome::Played);
        assert_eq!(entries[0].title, "Cafe Rain");
    }

    #[test]
    fn when_every_path_is_down_the_answer_is_the_emergency_text() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("assistant-music-history.jsonl");
        let (mut music, requests, spawns) = music_with(None, false, false, Vec::new());
        music.history = Some(history.clone());
        let log: GentleLog = Rc::new(RefCell::new(Vec::new()));
        music.gentle = Some(gentle_with(
            Err("gentle-stream did not answer"),
            log.clone(),
        ));
        let (launcher, launches) = launcher_with(
            Platform::Linux,
            Vec::new(),
            Some("no such file or directory"),
        );
        let tools = tools_with_music_and_launcher(music, launcher);

        let answer = tools.run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );

        assert_eq!(answer, music::emergency());
        assert_eq!(launches.borrow().len(), 1);
        assert_eq!(log.borrow().len(), 1);
        assert!(requests.borrow().is_empty());
        assert!(spawns.borrow().is_empty());
        let entries = music_history::load(&history);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source, "lofi hip hop");
        assert_eq!(entries[0].outcome, music_history::Outcome::Failed);
    }

    #[test]
    fn a_working_mpv_never_tries_the_browser_or_gentle_stream() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("assistant-music-history.jsonl");
        let (mut music, _, spawns) = music_with(
            None,
            true,
            true,
            vec![
                Err(ExchangeError::Dead("no such file".into())),
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
            ],
        );
        music.history = Some(history.clone());
        let log: GentleLog = Rc::new(RefCell::new(Vec::new()));
        music.gentle = Some(gentle_with(Ok("should not be called"), log.clone()));
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        let tools = tools_with_music_and_launcher(music, launcher);

        let answer = tools.run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );

        assert_eq!(answer, music::started(TITLE));
        assert_eq!(*spawns.borrow(), vec!["ytdl://ytsearch1:lofi hip hop"]);
        assert!(launches.borrow().is_empty());
        assert!(log.borrow().is_empty());
        let entries = music_history::load(&history);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].outcome, music_history::Outcome::Played);
    }

    #[test]
    fn the_local_scan_keeps_audio_and_skips_hidden_folders() {
        let folder = local_folder(&["a.opus", "cover.png", "nota.txt"]);
        let hidden = folder.path().join(".stfolder");
        std::fs::create_dir(&hidden).unwrap();
        std::fs::write(hidden.join("hidden.opus"), b"").unwrap();
        let album = folder.path().join("álbum");
        std::fs::create_dir(&album).unwrap();
        std::fs::write(album.join("b.mp3"), b"").unwrap();

        let tracks = scan_local(folder.path());
        let names: Vec<&str> = tracks.iter().map(|track| track.name.as_str()).collect();
        assert_eq!(names, vec!["a.opus", "b.mp3"]);
    }

    #[test]
    fn a_player_that_never_answers_times_out_without_a_second_one() {
        for tool in [music::TOOL_MUSIC_STOP, music::TOOL_MUSIC_NEXT] {
            let (music, _, spawns) =
                music_with(None, true, true, vec![Err(ExchangeError::Timeout)]);
            let answer = tools_with(music).run(tool, &serde_json::json!({ "query": "lofi" }));
            assert_eq!(answer, music::timeout(), "{tool}");
            // A player that hangs is not a player to start beside itself.
            assert!(spawns.borrow().is_empty(), "{tool}");
        }

        // A hanging play still never starts a second mpv; it chains to the
        // browser instead.
        let (music, _, spawns) = music_with(None, true, true, vec![Err(ExchangeError::Timeout)]);
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        let answer = tools_with_music_and_launcher(music, launcher).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi" }),
        );
        assert_eq!(answer, music::browser_fallback("lofi"));
        assert_eq!(launches.borrow().len(), 1);
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn play_music_without_a_query_and_a_refused_load_are_sentences() {
        let (music, _, _) = music_with(None, true, true, Vec::new());
        assert_eq!(
            tools_with(music).run(music::TOOL_PLAY_MUSIC, &serde_json::json!({})),
            music::missing_query()
        );

        let (music, _, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!("otra")))),
                Ok(Answer::Done(Some(serde_json::json!("otra")))),
                Ok(Answer::Failed("invalid parameter".to_owned())),
            ],
        );
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        assert_eq!(
            tools_with_music_and_launcher(music, launcher).run(
                music::TOOL_PLAY_MUSIC,
                &serde_json::json!({ "query": "lofi" })
            ),
            music::browser_fallback("lofi")
        );
        assert_eq!(launches.borrow().len(), 1);
    }

    #[test]
    fn a_search_string_is_not_a_title_to_speak() {
        // mpv reports the search string as the media title until yt-dlp
        // resolves it (measured: up to ~1.4s of a fresh spawn): the round does
        // not read that aloud, it says the track is on its way.
        let (music, _, _) = music_with(
            None,
            true,
            true,
            vec![
                Err(ExchangeError::Dead("not yet".into())),
                Ok(Answer::Done(Some(serde_json::json!(
                    "ytsearch1:lofi hip hop"
                )))),
                Ok(Answer::Done(Some(serde_json::json!(
                    "ytsearch1:lofi hip hop"
                )))),
                Err(ExchangeError::Timeout),
            ],
        );
        let answer = tools_with(music).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );
        assert_eq!(answer, music::started_unconfirmed("«lofi hip hop»"));
    }

    #[test]
    fn a_spawn_that_fails_falls_back_to_the_browser_as_a_sentence() {
        let (mut music, _, _) = music_with(
            None,
            true,
            true,
            vec![Err(ExchangeError::Dead("gone".into()))],
        );
        music.io.spawn =
            Rc::new(|_: &Path, _: &Path, _: &str| Err(std::io::Error::other("permission denied")));
        let (launcher, launches) = launcher_with(Platform::Linux, Vec::new(), None);
        let answer = tools_with_music_and_launcher(music, launcher).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi" }),
        );
        assert_eq!(answer, music::browser_fallback("lofi"));
        assert_eq!(launches.borrow().len(), 1);
    }

    // ---- music memory (S1/S2/S3): history outcomes, feedback and prompt --

    #[test]
    fn music_plays_record_played_and_replaced_entries_with_resolved_titles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant-music-history.jsonl");

        // Nothing of ours playing: a fresh spawn is Played.
        let (mut music, _, _) = music_with(
            None,
            true,
            true,
            vec![
                Err(ExchangeError::Dead("no such file".into())),
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
            ],
        );
        music.history = Some(path.clone());
        let answer = tools_with(music).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "  lofi hip hop " }),
        );
        assert_eq!(answer, music::started(TITLE));

        // A live player with another track: the new one replaces it.
        let (mut music, _, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(
                    "https://www.youtube.com/watch?v=rFZHOHl-L8A"
                )))),
                Ok(Answer::Done(Some(serde_json::json!("una cosa")))),
                Ok(Answer::Done(None)),
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
            ],
        );
        music.history = Some(path.clone());
        let answer = tools_with(music).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );
        assert_eq!(answer, music::started(TITLE));

        let entries = music_history::load(&path);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].source, "lofi hip hop");
        assert_eq!(entries[0].title, TITLE);
        assert_eq!(entries[0].outcome, music_history::Outcome::Played);
        assert_eq!(entries[0].feedback, None);
        assert!(entries[0].timestamp > 0);
        assert_eq!(entries[1].source, "lofi hip hop");
        assert_eq!(entries[1].title, TITLE);
        assert_eq!(entries[1].outcome, music_history::Outcome::Replaced);
    }

    #[test]
    fn play_playlist_and_play_failures_record_their_own_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant-music-history.jsonl");

        // Playlist: the URL is the source, even when the player had to be spawned.
        let (mut music, _, _) = music_with(
            Some("  https://www.youtube.com/playlist?list=PL123  "),
            true,
            true,
            vec![
                Err(ExchangeError::Dead("no such file".into())),
                Ok(Answer::Done(Some(serde_json::json!("Lista de casa")))),
            ],
        );
        music.history = Some(path.clone());
        assert_eq!(
            tools_with(music).run(music::TOOL_PLAY_PLAYLIST, &serde_json::json!({})),
            music::started("Lista de casa")
        );

        // Timeout, missing downloader and a failed spawn with no fallback left
        // are one Failed emergency entry each.
        let (mut music, _, _) = music_with(None, true, true, vec![Err(ExchangeError::Timeout)]);
        music.history = Some(path.clone());
        let (launcher, _) = launcher_with(Platform::Other, Vec::new(), None);
        assert_eq!(
            tools_with_music_and_launcher(music, launcher).run(
                music::TOOL_PLAY_MUSIC,
                &serde_json::json!({ "query": "lofi" })
            ),
            music::emergency()
        );

        let (mut music, _, _) =
            music_with(Some("https://radio.test/live"), true, false, Vec::new());
        music.history = Some(path.clone());
        let (launcher, _) = launcher_with(Platform::Other, Vec::new(), None);
        assert_eq!(
            tools_with_music_and_launcher(music, launcher).run(
                music::TOOL_PLAY_MUSIC,
                &serde_json::json!({ "query": "lofi" })
            ),
            music::emergency()
        );

        let (mut music, _, _) = music_with(
            None,
            true,
            true,
            vec![Err(ExchangeError::Dead("gone".into()))],
        );
        music.history = Some(path.clone());
        music.io.spawn =
            Rc::new(|_: &Path, _: &Path, _: &str| Err(std::io::Error::other("permission denied")));
        let (launcher, _) = launcher_with(Platform::Other, Vec::new(), None);
        assert_eq!(
            tools_with_music_and_launcher(music, launcher).run(
                music::TOOL_PLAY_MUSIC,
                &serde_json::json!({ "query": "electro" })
            ),
            music::emergency()
        );

        let entries = music_history::load(&path);
        assert_eq!(entries.len(), 4);
        assert_eq!(
            entries[0].source,
            "https://www.youtube.com/playlist?list=PL123"
        );
        assert_eq!(entries[0].title, "Lista de casa");
        assert_eq!(entries[0].outcome, music_history::Outcome::Played);
        for entry in &entries[1..] {
            assert_eq!(entry.outcome, music_history::Outcome::Failed);
            assert_eq!(entry.title, "");
            assert!(entry.timestamp > 0);
        }
        assert_eq!(entries[1].source, "lofi");
        assert_eq!(entries[2].source, "lofi");
        assert_eq!(entries[3].source, "electro");
    }

    #[test]
    fn music_next_and_stop_record_advanced_and_stopped_titles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant-music-history.jsonl");

        let (mut music, _, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!("Uno")))),
                Ok(Answer::Done(None)),
                Ok(Answer::Done(Some(serde_json::json!("Dos")))),
            ],
        );
        music.history = Some(path.clone());
        assert_eq!(
            tools_with(music).run(music::TOOL_MUSIC_NEXT, &serde_json::json!({})),
            music::advanced(Some("Dos"))
        );

        let (mut music, _, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
                Ok(Answer::Done(None)),
            ],
        );
        music.history = Some(path.clone());
        assert_eq!(
            tools_with(music).run(music::TOOL_MUSIC_STOP, &serde_json::json!({})),
            music::stopped(Some(TITLE))
        );

        let entries = music_history::load(&path);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].outcome, music_history::Outcome::Advanced);
        assert_eq!(entries[0].title, "Dos");
        assert_eq!(entries[1].outcome, music_history::Outcome::Stopped);
        assert_eq!(entries[1].title, TITLE);
    }

    #[test]
    fn music_feedback_records_liked_and_disliked_by_title_and_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant-music-history.jsonl");
        for (timestamp, title) in [
            (1, "Artist - First"),
            (2, "Artist - Second"),
            (3, "Artist - Third"),
        ] {
            music_history::append(
                &path,
                &music_history::MusicEntry {
                    timestamp,
                    source: "q".into(),
                    title: title.into(),
                    outcome: music_history::Outcome::Played,
                    feedback: None,
                },
            )
            .unwrap();
        }
        let (mut music, requests, spawns) = music_with(None, true, true, Vec::new());
        music.history = Some(path.clone());
        let tools = tools_with(music);

        let liked = tools.run(
            music::TOOL_MUSIC_FEEDBACK,
            &serde_json::json!({ "feedback": "liked", "title": " Artist - First " }),
        );
        assert!(liked.contains("Artist - First"), "{liked}");
        assert!(liked.contains("te gusta"), "{liked}");

        let disliked = tools.run(
            music::TOOL_MUSIC_FEEDBACK,
            &serde_json::json!({ "feedback": "disliked", "title": "Artist - Second" }),
        );
        assert!(disliked.contains("Artist - Second"), "{disliked}");
        assert!(disliked.contains("no te gusta"), "{disliked}");

        // No title and an unknown title both fall back to the last Played entry.
        let fallback = tools.run(
            music::TOOL_MUSIC_FEEDBACK,
            &serde_json::json!({ "feedback": "disliked" }),
        );
        assert!(fallback.contains("Artist - Third"), "{fallback}");
        let unknown_title = tools.run(
            music::TOOL_MUSIC_FEEDBACK,
            &serde_json::json!({ "feedback": "liked", "title": "Nobody - Nope" }),
        );
        assert!(unknown_title.contains("Artist - Third"), "{unknown_title}");

        let entries = music_history::load(&path);
        assert_eq!(entries[0].feedback, Some(music_history::Feedback::Liked));
        assert_eq!(entries[1].feedback, Some(music_history::Feedback::Disliked));
        assert_eq!(entries[2].feedback, Some(music_history::Feedback::Liked));
        // Feedback records taste without driving the player.
        assert!(requests.borrow().is_empty());
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn music_feedback_without_title_anchors_to_the_newest_played_or_replaced_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant-music-history.jsonl");
        for (timestamp, title, outcome) in [
            (1, "Artist - Older", music_history::Outcome::Played),
            (2, "Artist - Newer", music_history::Outcome::Replaced),
        ] {
            music_history::append(
                &path,
                &music_history::MusicEntry {
                    timestamp,
                    source: "q".into(),
                    title: title.into(),
                    outcome,
                    feedback: None,
                },
            )
            .unwrap();
        }
        let (mut music, requests, spawns) = music_with(None, true, true, Vec::new());
        music.history = Some(path.clone());
        let tools = tools_with(music);

        let reply = tools.run(
            music::TOOL_MUSIC_FEEDBACK,
            &serde_json::json!({ "feedback": "disliked" }),
        );
        assert!(reply.contains("Artist - Newer"), "{reply}");
        assert!(reply.contains("no te gusta"), "{reply}");
        let entries = music_history::load(&path);
        assert_eq!(entries[0].feedback, None);
        assert_eq!(entries[1].feedback, Some(music_history::Feedback::Disliked));
        assert!(requests.borrow().is_empty());
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn music_feedback_accepts_a_replaced_only_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant-music-history.jsonl");
        music_history::append(
            &path,
            &music_history::MusicEntry {
                timestamp: 1,
                source: "q".into(),
                title: "Artist - Solo".into(),
                outcome: music_history::Outcome::Replaced,
                feedback: None,
            },
        )
        .unwrap();
        let (mut music, requests, spawns) = music_with(None, true, true, Vec::new());
        music.history = Some(path.clone());
        let tools = tools_with(music);

        let reply = tools.run(
            music::TOOL_MUSIC_FEEDBACK,
            &serde_json::json!({ "feedback": "liked", "title": "Artist - Solo" }),
        );
        assert_ne!(reply, music::nothing_to_rate());
        assert!(reply.contains("Artist - Solo"), "{reply}");
        assert!(reply.contains("te gusta"), "{reply}");
        let entries = music_history::load(&path);
        assert_eq!(entries[0].feedback, Some(music_history::Feedback::Liked));
        assert!(requests.borrow().is_empty());
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn music_feedback_with_nothing_played_says_there_is_nothing_to_rate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("assistant-music-history.jsonl");
        let (mut music, requests, spawns) = music_with(None, true, true, Vec::new());
        music.history = Some(path.clone());
        let tools = tools_with(music);

        assert_eq!(
            tools.run(
                music::TOOL_MUSIC_FEEDBACK,
                &serde_json::json!({ "feedback": "liked" })
            ),
            music::nothing_to_rate()
        );
        assert!(!path.exists(), "nothing to rate creates no history file");
        assert_eq!(
            tools.run(
                music::TOOL_MUSIC_FEEDBACK,
                &serde_json::json!({ "feedback": "meh" })
            ),
            music::feedback_unknown()
        );

        music_history::append(
            &path,
            &music_history::MusicEntry {
                timestamp: 1,
                source: "q".into(),
                title: String::new(),
                outcome: music_history::Outcome::Failed,
                feedback: None,
            },
        )
        .unwrap();
        assert_eq!(
            tools.run(
                music::TOOL_MUSIC_FEEDBACK,
                &serde_json::json!({ "feedback": "liked" })
            ),
            music::nothing_to_rate()
        );
        assert_eq!(music_history::load(&path).len(), 1);
        assert!(requests.borrow().is_empty());
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn a_failing_history_append_does_not_fail_the_tool_call() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the history file should be makes append fail.
        let blocked = dir.path().join("history-is-a-directory");
        std::fs::create_dir(&blocked).unwrap();
        let (mut music, _, _) = music_with(
            None,
            true,
            true,
            vec![
                Err(ExchangeError::Dead("no such file".into())),
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
            ],
        );
        music.history = Some(blocked.clone());
        let answer = tools_with(music).run(
            music::TOOL_PLAY_MUSIC,
            &serde_json::json!({ "query": "lofi hip hop" }),
        );
        assert_eq!(answer, music::started(TITLE));
        assert!(blocked.is_dir(), "the failed append left its path alone");
    }

    #[test]
    fn round_with_injects_the_taste_note_and_self_pick_guidance() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Listo\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (url, server) = serve(response("200 OK", body));
        let dir = tempfile::tempdir().unwrap();
        let path = config_at(dir.path(), &url);
        let history = dir.path().join("assistant-music-history.jsonl");
        for (timestamp, title, feedback) in [
            (
                1,
                "Daft Punk - One More Time",
                Some(music_history::Feedback::Liked),
            ),
            (
                2,
                "Daft Punk - Around the World",
                Some(music_history::Feedback::Disliked),
            ),
        ] {
            music_history::append(
                &history,
                &music_history::MusicEntry {
                    timestamp,
                    source: "q".into(),
                    title: title.into(),
                    outcome: music_history::Outcome::Played,
                    feedback,
                },
            )
            .unwrap();
        }

        let reply = round_with(
            "",
            "pon algo",
            &path,
            Some(&history),
            &|_: &str, _: &Value| panic!("no tool call expected"),
        )
        .unwrap();
        assert_eq!(reply, "Listo!");
        let sent = String::from_utf8(server.join().unwrap()).unwrap();
        let json = body_of(&sent);
        let system = json["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("Música reciente que puse"), "{system}");
        assert!(
            system.contains("Daft Punk - One More Time (me gusta)"),
            "{system}"
        );
        assert!(
            system.contains("Daft Punk - Around the World (no me gusta)"),
            "{system}"
        );
        assert!(system.contains("Gustos por artista"), "{system}");
        assert!(system.contains("sin nombrar un género"), "{system}");
        assert!(system.contains("elige tú la pista"), "{system}");
        assert!(system.contains("music_feedback"), "{system}");
    }

    #[test]
    fn round_with_empty_history_leaves_the_system_prompt_without_music_sections() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hola\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (url, server) = serve(response("200 OK", body));
        let dir = tempfile::tempdir().unwrap();
        let path = config_at(dir.path(), &url);
        let missing_history = dir.path().join("no-history-yet.jsonl");

        let reply = round_with(
            "",
            "hola",
            &path,
            Some(&missing_history),
            &|_: &str, _: &Value| panic!("no tool call expected"),
        )
        .unwrap();
        assert_eq!(reply, "Hola!");
        let sent = String::from_utf8(server.join().unwrap()).unwrap();
        let json = body_of(&sent);
        let system = json["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with("SYS\n\n"), "{system}");
        assert!(
            system.contains("Fecha y hora local del sistema: "),
            "{system}"
        );
        assert!(!system.contains("Música reciente"), "{system}");
        assert!(!system.contains("Gustos por artista"), "{system}");
        assert!(!system.contains("music_feedback"), "{system}");
        assert!(!system.contains("elige tú la pista"), "{system}");
        assert!(!missing_history.exists());
    }

    // ---- music volume (S4/T5): the same fake player ---------------------

    #[test]
    fn volume_up_reads_the_current_level_then_sets_the_next_one() {
        // mpv really answered `{"data":120.000000,...}` here.
        let (music, requests, spawns) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(120.0)))),
                Ok(Answer::Done(None)),
            ],
        );
        let answer = tools_with(music).run(
            music::TOOL_MUSIC_VOLUME,
            &serde_json::json!({ "action": "up" }),
        );

        // A bare "sube" reads before it writes, and the sentence carries the
        // clamped percent the player really got.
        assert_eq!(answer, music::volume_set(130.0));
        assert_eq!(
            commands(&requests),
            vec![
                vec!["get_property".to_owned(), "volume".to_owned()],
                vec![
                    "set_property".to_owned(),
                    "volume".to_owned(),
                    "130".to_owned()
                ],
            ]
        );
        // The volume is the shared player's; nothing new was started.
        assert!(spawns.borrow().is_empty());
    }

    #[test]
    fn volume_down_from_five_lands_on_zero() {
        let (music, requests, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(5.0)))),
                Ok(Answer::Done(None)),
            ],
        );
        let answer = tools_with(music).run(
            music::TOOL_MUSIC_VOLUME,
            &serde_json::json!({ "action": "down" }),
        );

        assert_eq!(answer, music::volume_set(0.0));
        assert_eq!(
            commands(&requests)[1],
            vec![
                "set_property".to_owned(),
                "volume".to_owned(),
                "0".to_owned()
            ]
        );
    }

    #[test]
    fn volume_set_only_sets_and_reports_the_clamped_number() {
        let (music, requests, _) = music_with(None, true, true, vec![Ok(Answer::Done(None))]);
        let answer = tools_with(music).run(
            music::TOOL_MUSIC_VOLUME,
            &serde_json::json!({ "action": "set", "level": 40 }),
        );
        assert_eq!(answer, music::volume_set(40.0));
        // A concrete level needs no read: one request, the set itself.
        assert_eq!(
            commands(&requests),
            vec![vec![
                "set_property".to_owned(),
                "volume".to_owned(),
                "40".to_owned()
            ]]
        );

        // Above what mpv accepts it is clamped, and the model is told the
        // number that was really set so it can speak it.
        let (music, requests, _) = music_with(None, true, true, vec![Ok(Answer::Done(None))]);
        let answer = tools_with(music).run(
            music::TOOL_MUSIC_VOLUME,
            &serde_json::json!({ "action": "set", "level": 150 }),
        );
        assert_eq!(answer, "Música: volumen al 130 %.");
        assert_eq!(commands(&requests)[0][2], "130");
    }

    #[test]
    fn volume_status_reports_the_level_the_mute_state_and_the_title() {
        let (music, requests, _) = music_with(
            None,
            true,
            true,
            vec![
                Ok(Answer::Done(Some(serde_json::json!(60.0)))),
                Ok(Answer::Done(Some(serde_json::json!(false)))),
                Ok(Answer::Done(Some(serde_json::json!(TITLE)))),
            ],
        );
        let answer = tools_with(music).run(
            music::TOOL_MUSIC_VOLUME,
            &serde_json::json!({ "action": "status" }),
        );

        assert_eq!(answer, music::volume_status(60.0, false, Some(TITLE)));
        assert_eq!(
            commands(&requests)[..2],
            [
                vec!["get_property".to_owned(), "volume".to_owned()],
                vec!["get_property".to_owned(), "mute".to_owned()],
            ]
        );
    }

    #[test]
    fn volume_mute_and_unmute_set_the_property() {
        for (action, muted, text) in [
            ("mute", true, music::muted()),
            ("unmute", false, music::unmuted()),
        ] {
            let (music, requests, _) = music_with(None, true, true, vec![Ok(Answer::Done(None))]);
            let answer = tools_with(music).run(
                music::TOOL_MUSIC_VOLUME,
                &serde_json::json!({ "action": action }),
            );
            assert_eq!(answer, text, "{action}");
            assert_eq!(
                commands(&requests),
                vec![vec![
                    "set_property".to_owned(),
                    "mute".to_owned(),
                    muted.to_string()
                ]],
                "{action}"
            );
        }
    }

    #[test]
    fn volume_with_nothing_playing_says_so_and_starts_nothing() {
        for action in [
            serde_json::json!({ "action": "status" }),
            serde_json::json!({ "action": "up" }),
            serde_json::json!({ "action": "set", "level": 40 }),
            serde_json::json!({ "action": "mute" }),
        ] {
            let (music, _, spawns) = music_with(
                None,
                true,
                true,
                vec![Err(ExchangeError::Dead("no such file".into()))],
            );
            let answer = tools_with(music).run(music::TOOL_MUSIC_VOLUME, &action);
            // Never a new player to raise the volume of: the honest sentence.
            assert_eq!(answer, music::nothing_playing(), "{action}");
            assert!(spawns.borrow().is_empty(), "{action}");
        }
    }

    #[test]
    fn a_hanging_or_unreadable_player_is_a_sentence() {
        let (music, _, spawns) = music_with(None, true, true, vec![Err(ExchangeError::Timeout)]);
        assert_eq!(
            tools_with(music).run(
                music::TOOL_MUSIC_VOLUME,
                &serde_json::json!({ "action": "up" })
            ),
            music::timeout()
        );
        assert!(spawns.borrow().is_empty());

        // A reply without a number is nothing to report as a volume.
        let (music, requests, _) = music_with(
            None,
            true,
            true,
            vec![Ok(Answer::Done(Some(serde_json::json!("mucho"))))],
        );
        assert_eq!(
            tools_with(music).run(
                music::TOOL_MUSIC_VOLUME,
                &serde_json::json!({ "action": "status" })
            ),
            music::volume_unreadable()
        );
        assert_eq!(commands(&requests).len(), 1);

        // mpv's own refusal is repeated instead of guessed around.
        let (music, _, _) = music_with(
            None,
            true,
            true,
            vec![Ok(Answer::Failed(
                "unsupported format for accessing property".to_owned(),
            ))],
        );
        assert_eq!(
            tools_with(music).run(
                music::TOOL_MUSIC_VOLUME,
                &serde_json::json!({ "action": "set", "level": 40 })
            ),
            music::failed("unsupported format for accessing property")
        );
    }

    #[test]
    fn volume_arguments_are_read_before_any_request() {
        let (music, requests, spawns) = music_with(None, true, true, Vec::new());
        let tools = tools_with(music);
        assert_eq!(
            tools.run(
                music::TOOL_MUSIC_VOLUME,
                &serde_json::json!({ "action": "set" })
            ),
            music::volume_missing_level()
        );
        assert_eq!(
            tools.run(
                music::TOOL_MUSIC_VOLUME,
                &serde_json::json!({ "action": "subir" })
            ),
            music::volume_unknown_action()
        );
        assert_eq!(
            tools.run(music::TOOL_MUSIC_VOLUME, &serde_json::json!({})),
            music::volume_unknown_action()
        );
        assert!(requests.borrow().is_empty());
        assert!(spawns.borrow().is_empty());
    }

    /// Live check of the tool path a round uses, without a model and without
    /// a microphone: `cargo test -p nova --bins --locked -- --ignored live_tools`.
    #[test]
    #[ignore = "live: needs outbound network to Open-Meteo and DuckDuckGo"]
    fn live_tools_answer_with_real_payloads() {
        let tools = AssistantTools::with_city(Some("Santiago de Chile".to_owned()));

        let weather = tools.run(assistant::TOOL_GET_WEATHER, &serde_json::json!({}));
        eprintln!("nova: {weather}");
        assert!(
            weather.starts_with("Clima en Santiago de Chile (Chile): ahora "),
            "{weather}"
        );

        let search = tools.run(
            assistant::TOOL_WEB_SEARCH,
            &serde_json::json!({ "query": "clima en Santiago de Chile" }),
        );
        eprintln!("nova: {search}");
        assert!(
            search.starts_with("Resultados de DuckDuckGo para") || search.contains("captcha"),
            "{search}"
        );
    }

    /// One `get_property` read on the live player, for the checks below that
    /// need a property no tool exposes (`playlist-count`, `playlist-pos`).
    fn property(music: &Music, name: &str) -> Option<Value> {
        let request =
            serde_json::json!({ "command": ["get_property", name], "request_id": 1 }).to_string();
        match music.ask(&Deadline::new(), 1, &request) {
            Ok(Answer::Done(data)) => data,
            _ => None,
        }
    }

    /// Live check of the real player path, without a model and without a
    /// microphone: `cargo test -p nova --bins --locked -- --ignored live_music`.
    /// It plays ten seconds of audio from YouTube and stops the instance it
    /// started; nothing else is left running.
    #[test]
    #[ignore = "live: starts a real mpv that searches YouTube and plays audio"]
    fn live_music_plays_next_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        let music = Music {
            socket: music::socket_path(dir.path()),
            playlist: None,
            local_dir: None,
            player: player_binary(),
            downloader: downloader_binary(),
            gentle: None,
            io: Player {
                spawn: Rc::new(spawn_detached),
                exchange: Rc::new(exchange),
            },
            history: None,
        };
        assert!(
            music.player.is_some() && music.downloader.is_some(),
            "mpv and yt-dlp have to be installed for this check"
        );

        // No playlist configured: an honest sentence, and nothing started.
        let unset = music.play_playlist();
        eprintln!("nova: {unset}");
        assert_eq!(unset, music::playlist_not_configured());

        // A search: mpv starts detached and resolves the top result.
        let started = music.play_search(
            &serde_json::json!({ "query": "lofi hip hop" }),
            &no_launcher(),
        );
        eprintln!("nova: {started}");
        assert!(started.starts_with("Música: "), "{started}");

        // It is real playback, not a socket that took a request: give the
        // search the seconds a voice round does not spend, then read the
        // track it resolved.
        std::thread::sleep(Duration::from_secs(8));
        let title = music::resolved_title(music.title(&Deadline::new(), 1));
        eprintln!("nova: title {title:?}");
        assert!(title.is_some(), "mpv should name what it plays");

        // One entry in the queue: mpv refuses the next and keeps playing.
        let next = music.next();
        eprintln!("nova: {next}");
        assert!(next.starts_with("Música: "), "{next}");

        let stopped = music.stop();
        eprintln!("nova: {stopped}");
        assert_eq!(stopped, music::stopped(title.as_deref()));

        // `--idle=no` means the instance exits with the track. It answers
        // `property unavailable` for a moment while it does (measured), so
        // the check is that the socket is gone, not that this is instant.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match music.ask(&Deadline::new(), 1, &music::title_request(1)) {
                Err(ExchangeError::Dead(_)) => break,
                other => eprintln!("nova: still exiting ({other:?})"),
            }
            assert!(Instant::now() < deadline, "mpv did not exit after stop");
            std::thread::sleep(Duration::from_millis(100));
        }
        // And a stop with nothing of ours playing says exactly that.
        assert_eq!(music.stop(), music::nothing_playing());
    }

    /// Live check of the volume path against the real player, without a model
    /// and without a microphone: `cargo test -p nova --bins --locked --
    /// --ignored live_music_volume`. It plays a few seconds of audio from
    /// YouTube, at 40 % and muted almost at once, and stops what it started.
    #[test]
    #[ignore = "live: starts a real mpv that searches YouTube and plays audio"]
    fn live_music_volume_moves_and_mutes_the_real_player() {
        let dir = tempfile::tempdir().unwrap();
        let music = Music {
            socket: music::socket_path(dir.path()),
            playlist: music::resolve_playlist(|_| None),
            local_dir: None,
            player: player_binary(),
            downloader: downloader_binary(),
            gentle: None,
            io: Player {
                spawn: Rc::new(spawn_detached),
                exchange: Rc::new(exchange),
            },
            history: None,
        };
        assert!(
            music.player.is_some() && music.downloader.is_some(),
            "mpv and yt-dlp have to be installed for this check"
        );

        // No playlist configured, exactly like the S4 flow.
        assert_eq!(music.play_playlist(), music::playlist_not_configured());

        let started = music.play_search(&serde_json::json!({ "query": "lofi" }), &no_launcher());
        eprintln!("nova: {started}");
        assert!(started.starts_with("Música: "), "{started}");

        // The socket binds a moment after the spawn, and a search answers
        // `ytsearch1:lofi` until yt-dlp resolves the track: wait for a title
        // the assistant would speak before touching the volume.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut title = None;
        while Instant::now() < deadline {
            title = music::resolved_title(music.title(&Deadline::new(), 1));
            if title.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        eprintln!("nova: title {title:?}");
        assert!(title.is_some(), "mpv should name what it plays");

        // Set: the real property takes the number, and the sentence carries it.
        let set = music.volume(&serde_json::json!({ "action": "set", "level": 40 }));
        eprintln!("nova: {set}");
        assert_eq!(set, music::volume_set(40.0));

        let muted = music.volume(&serde_json::json!({ "action": "mute" }));
        eprintln!("nova: {muted}");
        assert_eq!(muted, music::muted());

        // Status reads the real property: 40 and silenced.
        let status = music.volume(&serde_json::json!({ "action": "status" }));
        eprintln!("nova: {status}");
        assert_eq!(status, music::volume_status(40.0, true, title.as_deref()));

        let unmuted = music.volume(&serde_json::json!({ "action": "unmute" }));
        eprintln!("nova: {unmuted}");
        assert_eq!(unmuted, music::unmuted());

        // One bare step up from 40 is the real 55, read from the player.
        let up = music.volume(&serde_json::json!({ "action": "up" }));
        eprintln!("nova: {up}");
        assert_eq!(up, music::volume_set(55.0));

        let stopped = music.stop();
        eprintln!("nova: {stopped}");
        assert_eq!(stopped, music::stopped(title.as_deref()));

        // `--idle=no`: the instance exits with the track, so the socket goes.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match music.ask(&Deadline::new(), 1, &music::title_request(1)) {
                Err(ExchangeError::Dead(_)) => break,
                other => eprintln!("nova: still exiting ({other:?})"),
            }
            assert!(Instant::now() < deadline, "mpv did not exit after stop");
            std::thread::sleep(Duration::from_millis(100));
        }
        // And with the player gone, the volume tool says so instead of
        // starting a new one.
        assert_eq!(
            music.volume(&serde_json::json!({ "action": "up" })),
            music::nothing_playing()
        );
    }

    /// Live check of the playlist path and the launch volume, without a model
    /// and without a microphone: `cargo test -p nova --bins --locked --
    /// --ignored live_music_playlist`. It needs `NOVA_MUSIC_PLAYLIST` exported
    /// (the user's radio mix), expands it into a real queue, skips one entry
    /// and stops what it started. A radio URL takes yt-dlp half a minute to
    /// list, which is why the poll below is generous and the round is not.
    #[test]
    #[ignore = "live: starts a real mpv on the playlist in NOVA_MUSIC_PLAYLIST"]
    fn live_music_playlist_expands_and_advances() {
        let dir = tempfile::tempdir().unwrap();
        let music = Music {
            socket: music::socket_path(dir.path()),
            playlist: music::playlist_from_env(),
            local_dir: None,
            player: player_binary(),
            downloader: downloader_binary(),
            gentle: None,
            io: Player {
                spawn: Rc::new(spawn_detached),
                exchange: Rc::new(exchange),
            },
            history: None,
        };
        assert!(
            music.player.is_some() && music.downloader.is_some(),
            "mpv and yt-dlp have to be installed for this check"
        );
        assert!(
            music.playlist.is_some(),
            "export NOVA_MUSIC_PLAYLIST with the user's playlist URL for this check"
        );

        let started = music.play_playlist();
        eprintln!("nova: {started}");
        assert!(started.starts_with("Música: "), "{started}");

        // The launch volume is in the argv, so the player answers with it
        // before any tool touches it: 55 by default, or whatever
        // NOVA_MUSIC_VOLUME says.
        let expected_volume = music::volume_from_env();
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut count = 0_u64;
        let mut played = None;
        let mut played_path = None;
        while Instant::now() < deadline {
            let (now, title, path) = (
                property(&music, "playlist-count").and_then(|value| value.as_u64()),
                music::resolved_title(music.title(&Deadline::new(), 1)),
                property(&music, "path").and_then(|value| value.as_str().map(str::to_owned)),
            );
            eprintln!("nova: playlist-count {now:?} title {title:?} path {path:?}");
            if let Some(now) = now {
                count = now;
                played = title;
                played_path = path;
                if now > 1 {
                    break;
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        // The headline: the mix is a queue, not one song.
        assert!(count > 1, "mpv did not expand the playlist (count {count})");
        eprintln!("nova: expanded to {count} entries");
        let volume = property(&music, "volume").and_then(|value| value.as_f64());
        eprintln!("nova: volume {volume:?}");
        assert_eq!(volume, Some(expected_volume));
        let start_pos = property(&music, "playlist-pos")
            .and_then(|value| value.as_i64())
            .expect("a queue has a position");

        // And the next entry really is another entry. `playlist-pos` moves as
        // soon as mpv accepts the skip; the new entry's title and path only
        // after it loads, which for a radio entry is seconds later.
        let next = music.next();
        eprintln!("nova: {next}");
        assert_ne!(next, music::no_next(), "music_next has a next entry");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let pos = property(&music, "playlist-pos").and_then(|value| value.as_i64());
            let title = music::resolved_title(music.title(&Deadline::new(), 1));
            let path = property(&music, "path").and_then(|value| value.as_str().map(str::to_owned));
            eprintln!("nova: playlist-pos {start_pos} -> {pos:?} title {title:?} path {path:?}");
            if let Some(pos) = pos {
                assert!(pos > start_pos, "playlist-next did not move");
                if title != played || path != played_path {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "the skipped entry never loaded: mpv still reports {played:?}"
            );
            std::thread::sleep(Duration::from_secs(1));
        }

        let stopped = music.stop();
        eprintln!("nova: {stopped}");
        assert!(stopped.starts_with("Música: "), "{stopped}");

        // `--idle=no`: the instance exits, so nothing is left running.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match music.ask(&Deadline::new(), 1, &music::title_request(1)) {
                Err(ExchangeError::Dead(_)) => break,
                other => eprintln!("nova: still exiting ({other:?})"),
            }
            assert!(Instant::now() < deadline, "mpv did not exit after stop");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    // ---- launcher (S3/S4): the dispatch, with the spawn injected --------

    #[test]
    fn open_app_launches_the_matched_entry_with_gio_and_skips_hidden_ones() {
        let dir = tempfile::tempdir().unwrap();
        write_desktop(
            dir.path(),
            "firefox",
            "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\n\n[Desktop Action new-window]\nName=Nueva ventana\nExec=firefox --new-window\n",
        );
        write_desktop(
            dir.path(),
            "oculta",
            "[Desktop Entry]\nType=Application\nName=Oculta\nExec=oculta\nNoDisplay=true\n",
        );
        write_desktop(
            dir.path(),
            "musica",
            "[Desktop Entry]\nType=Application\nName=Música\nExec=musica\n",
        );
        // Nested directories are not top-level entries.
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        write_desktop(
            &dir.path().join("sub"),
            "anidada",
            "[Desktop Entry]\nName=Anidada\nExec=anidada\n",
        );
        let (launcher, log) = launcher_with(Platform::Linux, vec![dir.path().to_path_buf()], None);
        let tools = tools_with_launcher(launcher);

        let answer = tools.run(
            launcher::TOOL_OPEN_APP,
            &serde_json::json!({ "app": "firefox" }),
        );
        assert_eq!(answer, launcher::app_opened("Firefox"));
        assert_eq!(
            *log.borrow(),
            vec![(
                PathBuf::from("gio"),
                vec![
                    "launch".to_owned(),
                    dir.path()
                        .join("firefox.desktop")
                        .to_string_lossy()
                        .into_owned(),
                ],
            )]
        );

        // Accents and case do not matter, and the display name is reported.
        let answer = tools.run(
            launcher::TOOL_OPEN_APP,
            &serde_json::json!({ "app": "MUSICA" }),
        );
        assert_eq!(answer, launcher::app_opened("Música"));
        assert_eq!(log.borrow().len(), 2);
    }

    #[test]
    fn open_app_handles_no_match_ambiguity_and_missing_argument() {
        let dir = tempfile::tempdir().unwrap();
        write_desktop(
            dir.path(),
            "editor-a",
            "[Desktop Entry]\nName=Editor Norte\nExec=editor-a\n",
        );
        write_desktop(
            dir.path(),
            "editor-b",
            "[Desktop Entry]\nName=Editor Sur\nExec=editor-b\n",
        );
        // A hidden entry is skipped, so it never creates a match or a tie.
        write_desktop(
            dir.path(),
            "firefox",
            "[Desktop Entry]\nName=Firefox\nExec=firefox\nNoDisplay=true\n",
        );
        let (launcher, log) = launcher_with(Platform::Linux, vec![dir.path().to_path_buf()], None);
        let tools = tools_with_launcher(launcher);

        assert_eq!(
            tools.run(
                launcher::TOOL_OPEN_APP,
                &serde_json::json!({ "app": "firefox" })
            ),
            launcher::app_not_found("firefox")
        );
        assert_eq!(
            tools.run(
                launcher::TOOL_OPEN_APP,
                &serde_json::json!({ "app": "editor" })
            ),
            launcher::app_ambiguous("editor", &["Editor Norte", "Editor Sur"])
        );
        assert_eq!(
            tools.run(launcher::TOOL_OPEN_APP, &serde_json::json!({})),
            launcher::missing_app()
        );
        assert_eq!(
            tools.run(launcher::TOOL_OPEN_APP, &serde_json::json!({ "app": "  " })),
            launcher::missing_app()
        );
        assert!(log.borrow().is_empty(), "nothing is launched");
    }

    #[test]
    fn open_app_on_macos_uses_open_with_the_display_name() {
        let (launcher, log) = launcher_with(Platform::MacOs, Vec::new(), None);
        let tools = tools_with_launcher(launcher);
        let answer = tools.run(
            launcher::TOOL_OPEN_APP,
            &serde_json::json!({ "app": "Firefox" }),
        );
        assert_eq!(answer, launcher::app_opened("Firefox"));
        assert_eq!(
            *log.borrow(),
            vec![(
                PathBuf::from("open"),
                vec!["-a".to_owned(), "Firefox".to_owned()],
            )]
        );
    }

    #[test]
    fn open_app_spawn_failure_is_a_sentence() {
        let dir = tempfile::tempdir().unwrap();
        write_desktop(
            dir.path(),
            "firefox",
            "[Desktop Entry]\nName=Firefox\nExec=firefox\n",
        );
        let (launcher, log) = launcher_with(
            Platform::Linux,
            vec![dir.path().to_path_buf()],
            Some("permission denied"),
        );
        let tools = tools_with_launcher(launcher);
        let answer = tools.run(
            launcher::TOOL_OPEN_APP,
            &serde_json::json!({ "app": "firefox" }),
        );
        assert_eq!(answer, launcher::spawn_failed("permission denied"));
        assert_eq!(log.borrow().len(), 1);
    }

    #[test]
    fn open_url_opens_http_and_https_in_the_default_browser() {
        for url in ["http://example.com", "https://example.com/a?b=c#d"] {
            let (launcher, log) = launcher_with(Platform::Linux, Vec::new(), None);
            let tools = tools_with_launcher(launcher);
            let answer = tools.run(launcher::TOOL_OPEN_URL, &serde_json::json!({ "url": url }));
            assert_eq!(answer, launcher::url_opened(url));
            assert_eq!(
                *log.borrow(),
                vec![(PathBuf::from("xdg-open"), vec![url.to_owned()])],
                "{url}"
            );
        }

        let (launcher, log) = launcher_with(Platform::MacOs, Vec::new(), None);
        let tools = tools_with_launcher(launcher);
        let url = "https://example.com";
        assert_eq!(
            tools.run(launcher::TOOL_OPEN_URL, &serde_json::json!({ "url": url })),
            launcher::url_opened(url)
        );
        assert_eq!(
            *log.borrow(),
            vec![(PathBuf::from("open"), vec![url.to_owned()])]
        );
    }

    #[test]
    fn open_url_rejects_other_schemes_missing_arguments_and_spawn_failures() {
        let (launcher, log) = launcher_with(Platform::Linux, Vec::new(), None);
        let tools = tools_with_launcher(launcher);
        for rejected in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<h1>x</h1>",
            "ftp://example.com",
            "steam://run/123",
            "https://example.com/a b",
            "--flag",
        ] {
            assert_eq!(
                tools.run(
                    launcher::TOOL_OPEN_URL,
                    &serde_json::json!({ "url": rejected })
                ),
                launcher::url_rejected(),
                "{rejected}"
            );
        }
        assert_eq!(
            tools.run(launcher::TOOL_OPEN_URL, &serde_json::json!({})),
            launcher::missing_url()
        );
        assert_eq!(
            tools.run(launcher::TOOL_OPEN_URL, &serde_json::json!({ "url": "  " })),
            launcher::missing_url()
        );
        assert!(log.borrow().is_empty(), "nothing is launched");

        let (launcher, log) = launcher_with(
            Platform::Linux,
            Vec::new(),
            Some("no such file or directory"),
        );
        let tools = tools_with_launcher(launcher);
        assert_eq!(
            tools.run(
                launcher::TOOL_OPEN_URL,
                &serde_json::json!({ "url": "https://example.com" })
            ),
            launcher::spawn_failed("no such file or directory")
        );
        assert_eq!(log.borrow().len(), 1);
    }

    #[test]
    fn launcher_tools_on_an_unsupported_platform_say_so_without_launching() {
        let (launcher, log) = launcher_with(Platform::Other, Vec::new(), None);
        let tools = tools_with_launcher(launcher);
        assert_eq!(
            tools.run(
                launcher::TOOL_OPEN_APP,
                &serde_json::json!({ "app": "firefox" })
            ),
            launcher::unsupported_platform()
        );
        assert_eq!(
            tools.run(
                launcher::TOOL_OPEN_URL,
                &serde_json::json!({ "url": "https://example.com" })
            ),
            launcher::unsupported_platform()
        );
        assert!(log.borrow().is_empty());
    }

    #[test]
    fn a_missing_or_invalid_config_is_a_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.toml");
        let error = round("", "hola", &missing).unwrap_err();
        assert!(
            matches!(
                error,
                TurnError::Config(gentle_core::llm::LlmError::NotFound { .. })
            ),
            "{error:?}"
        );

        let broken = dir.path().join("broken.toml");
        std::fs::write(&broken, "default_provider = \"nope\"\n").unwrap();
        let error = round("", "hola", &broken).unwrap_err();
        assert!(matches!(error, TurnError::Config(_)), "{error:?}");
    }
}
