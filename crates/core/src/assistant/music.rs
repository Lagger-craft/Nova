//! Music through mpv: the argv of the one detached player, the IPC one-liners
//! that drive it over its socket, the parsers that read mpv's replies and the
//! Spanish text the model reads back.
//!
//! Deterministic on purpose, like the rest of this module: no process is
//! spawned and no socket is opened here. The only environment read is through
//! the `*_from_env` resolvers ([`playlist_from_env`], [`volume_from_env`]),
//! each of them a thin wrapper over an injected lookup the tests drive. The
//! app owns the spawn, the socket and its timeouts (see
//! `crates/app/src/features/voice/turn.rs`); the pure parts are [`player_argv`],
//! the request builders, [`parse_reply`] and the texts.
//!
//! The shapes below are the ones mpv v0.42.0 really used, captured while
//! writing this: every request carries a `request_id`, every reply echoes it
//! with `"error":"success"` (plus `data` when the command answers with one) or
//! the failure mpv named, and the same socket also streams `event` objects
//! that are not replies at all.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::music_history::Feedback;

/// The user's fixed playlist, a URL. Unset (or blank): `play_playlist` says
/// no playlist is configured instead of guessing one.
pub const ENV_MUSIC_PLAYLIST: &str = "NOVA_MUSIC_PLAYLIST";
/// The volume a freshly spawned player starts at, in percent. Unset (or
/// blank, or not a number): [`DEFAULT_VOLUME`].
pub const ENV_MUSIC_VOLUME: &str = "NOVA_MUSIC_VOLUME";
/// Where the music starts: the user wants it at 55 % instead of mpv's own
/// 100 %. `music_volume` still moves it afterwards.
pub const DEFAULT_VOLUME: f64 = 55.0;
/// The local folder `play_music` reads first: `NOVA_MUSIC_LOCAL_DIR` when it
/// names one, [`DEFAULT_LOCAL_DIR`] otherwise.
pub const ENV_MUSIC_LOCAL_DIR: &str = "NOVA_MUSIC_LOCAL_DIR";
/// The local music folder this build ships configured: the user's own library
/// on disk. Overridden by [`ENV_MUSIC_LOCAL_DIR`]; on a machine where the path
/// does not exist the local scan finds nothing and the tool behaves exactly
/// as it always did (the online search).
pub const DEFAULT_LOCAL_DIR: &str = "/mnt/externo/music";
/// The extensions the local scan keeps: what mpv plays from disk. `webm` and
/// `mkv` are there because that is what yt-dlp downloads audio into.
pub const AUDIO_EXTENSIONS: [&str; 10] = [
    "mp3", "flac", "ogg", "opus", "m4a", "aac", "wav", "wma", "webm", "mkv",
];
/// The player the music tools drive.
pub const PLAYER_PROGRAM: &str = "mpv";
/// What resolves a search into a stream: mpv's own yt-dlp hook runs it.
pub const DOWNLOADER_PROGRAM: &str = "yt-dlp";
/// The socket file, inside the session's runtime directory, that every music
/// call talks to: one shared player for the whole app.
pub const SOCKET_FILE: &str = "nova-mpv.sock";
/// `yt-dlp`'s search pseudo-URL: the first YouTube result for a query.
pub const SEARCH_PREFIX: &str = "ytdl://ytsearch1:";
/// What tells mpv's yt-dlp hook to load the whole playlist a URL names.
/// Measured on mpv v0.42.0: without it a `…&list=RD…&start_radio=1` URL came
/// up with `playlist-count` 1 and `playlist-next` was refused, so the mix the
/// user picked played as a single song. `mpv` passes `--ytdl-raw-options`
/// straight to `yt-dlp`, where `key=` with an empty value is the flag itself
/// (`--yes-playlist`), which expands the list; on a `ytsearch1:` media it is a
/// no-op because there is one result to load.
pub const YTDL_RAW_OPTIONS: &str = "--ytdl-raw-options=yes-playlist=";
/// Budget for one whole music tool call. The player is never awaited longer
/// than this: a slow or dead mpv degrades to a sentence instead of stalling
/// the voice round.
pub const TIMEOUT_MS: u64 = 2_000;

pub const TOOL_PLAY_MUSIC: &str = "play_music";
pub const TOOL_PLAY_PLAYLIST: &str = "play_playlist";
pub const TOOL_MUSIC_STOP: &str = "music_stop";
pub const TOOL_MUSIC_NEXT: &str = "music_next";
pub const TOOL_MUSIC_VOLUME: &str = "music_volume";
pub const TOOL_MUSIC_FEEDBACK: &str = "music_feedback";

/// The loudest volume mpv accepts here (`--volume-max` defaults to 130). A
/// higher percent is not clamped by mpv, it is refused: `set_property volume
/// 150` answers `unsupported format for accessing property` and leaves the
/// volume as it was (measured), so the request builder clamps first.
pub const MAX_VOLUME: f64 = 130.0;
/// What one bare "sube"/"baja" moves the volume, in percent.
pub const VOLUME_STEP: f64 = 15.0;

/// The six music tools, in the order [`tool_specs`] offers them.
pub const TOOL_NAMES: [&str; 6] = [
    TOOL_PLAY_MUSIC,
    TOOL_PLAY_PLAYLIST,
    TOOL_MUSIC_STOP,
    TOOL_MUSIC_NEXT,
    TOOL_MUSIC_VOLUME,
    TOOL_MUSIC_FEEDBACK,
];

/// The music tools as the model sees them: one takes a search query, three
/// take nothing, the volume one takes its action (plus a level for `set`), and
/// the feedback one takes liked/disliked (plus an optional title).
pub fn tool_specs() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": TOOL_PLAY_MUSIC,
                "description": "Pone música: primero busca el texto entre los archivos de música \
                                local del usuario y, si no hay coincidencia, lo busca en YouTube y lo \
                                reproduce con mpv. Si mpv o yt-dlp no están disponibles o fallan, \
                                encadena sola: abre la búsqueda de YouTube en el navegador y, si \
                                tampoco se puede, pone música de fondo con gentle-stream. Decide tú \
                                sin pedir permiso; solo pregunta al usuario si hay que instalar \
                                software, si la acción es de riesgo alto o fuera de lo conocido, o \
                                si todas las vías fallaron (emergencia). Devuelve el título o dice \
                                por dónde quedó sonando.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Qué música poner, en palabras clave: artista, género, una canción.",
                        }
                    },
                    "required": ["query"],
                },
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": TOOL_PLAY_PLAYLIST,
                "description": "Pone la playlist fija que el usuario configuró en NOVA_MUSIC_PLAYLIST. \
                                No lleva argumentos.",
                "parameters": { "type": "object", "properties": {} },
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": TOOL_MUSIC_STOP,
                "description": "Detiene la música que puso Nova. No lleva argumentos.",
                "parameters": { "type": "object", "properties": {} },
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": TOOL_MUSIC_NEXT,
                "description": "Pasa a la siguiente pista de lo que está sonando. No lleva argumentos.",
                "parameters": { "type": "object", "properties": {} },
            }
        }),
        // One tool for every volume action on purpose: the model already
        // picks a name, an action string keeps its choice surface as small as
        // the other music tools' instead of adding six more names to learn.
        json!({
            "type": "function",
            "function": {
                "name": TOOL_MUSIC_VOLUME,
                "description": "Mueve el volumen de la música que puso Nova (el del reproductor, \
                                nunca el del sistema). Acciones: up (subir un paso), down (bajar \
                                un paso), set (poner un nivel concreto con level), mute (silenciar), \
                                unmute (quitar el silencio) y status (en qué volumen está). Devuelve \
                                el porcentaje real que quedó puesto.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["up", "down", "set", "mute", "unmute", "status"],
                            "description": "Qué hacer con el volumen.",
                        },
                        "level": {
                            "type": "number",
                            "description": "Solo para action=set: el volumen en porcentaje (0 a 130).",
                        },
                    },
                    "required": ["action"],
                },
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": TOOL_MUSIC_FEEDBACK,
                "description": "Anota si al usuario le gusta o no la canción que está sonando o la \
                                última que puse. No pone música: solo guarda el gusto para las \
                                próximas rondas.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "feedback": {
                            "type": "string",
                            "enum": ["liked", "disliked"],
                            "description": "liked si le gusta; disliked si no le gusta.",
                        },
                        "title": {
                            "type": "string",
                            "description": "Opcional: el título de la canción que se valora, si lo sabes.",
                        },
                    },
                    "required": ["feedback"],
                },
            }
        }),
    ]
}

/// The socket file of the shared player inside `runtime_dir`.
pub fn socket_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join(SOCKET_FILE)
}

/// The media a search plays: `yt-dlp`'s `ytsearch1:` pseudo-URL, one string.
pub fn search_media(query: &str) -> String {
    format!("{SEARCH_PREFIX}{}", query.trim())
}

/// The YouTube search page for `query`, with the query percent-encoded as one
/// URL component so spaces, accents and `&` never break the address.
pub fn youtube_search_url(query: &str) -> String {
    format!(
        "https://www.youtube.com/results?search_query={}",
        super::encode_component(query.trim())
    )
}

/// Where a failed mpv path goes next when its fallbacks are checked in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackStep {
    Browser,
    GentleStream,
    Emergency,
}

/// The next fallback to try for music when mpv/yt-dlp could not play: the
/// user's browser first, gentle-stream background music second, and the
/// emergency text when neither is available.
pub fn next_fallback(browser: bool, gentle_stream: bool) -> FallbackStep {
    if browser {
        FallbackStep::Browser
    } else if gentle_stream {
        FallbackStep::GentleStream
    } else {
        FallbackStep::Emergency
    }
}

/// The media a playlist plays: the configured URL, as the user wrote it.
pub fn playlist_media(url: &str) -> String {
    url.trim().to_owned()
}

/// The arguments that start the detached player on `media`, at `volume`, and
/// listening on `socket`. The program name is not included; the caller spawns
/// [`PLAYER_PROGRAM`] with these.
///
/// Every element is one argument: the media is never split and no shell reads
/// it, so a query can carry spaces, quotes or a ñ without escaping.
pub fn player_argv(socket: &Path, media: &str, volume: f64) -> Vec<String> {
    vec![
        "--no-video".to_owned(),
        "--force-window=no".to_owned(),
        "--no-terminal".to_owned(),
        // One instance per playback: it exits when the track ends, so a dead
        // socket means nothing is playing instead of an idle player.
        "--idle=no".to_owned(),
        // The launch volume, so a fresh player is already at it before the
        // first track instead of after it.
        volume_arg(volume),
        YTDL_RAW_OPTIONS.to_owned(),
        format!("--input-ipc-server={}", socket.display()),
        media.to_owned(),
    ]
}

/// `--volume=<n>`: the option that puts a freshly spawned player at `percent`,
/// [clamped](clamp_volume) to what mpv accepts and written as a whole percent
/// when it is one (`--volume=55`, not `--volume=55.0`). After that the volume
/// belongs to the `music_volume` tool and its IPC requests.
pub fn volume_arg(percent: f64) -> String {
    format!("--volume={}", volume_number(percent))
}

/// How `loadfile` treats the playlist: a new play replaces what is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadMode {
    Replace,
    Append,
}

/// `loadfile`: put `media` in the player, replacing or appending to the queue.
pub fn loadfile_request(request_id: u64, media: &str, mode: LoadMode) -> String {
    let mode = match mode {
        LoadMode::Replace => "replace",
        LoadMode::Append => "append",
    };
    json_line(request_id, &["loadfile", media, mode])
}

/// `stop`: the player accepts it and, started with `--idle=no`, exits.
pub fn stop_request(request_id: u64) -> String {
    json_line(request_id, &["stop"])
}

/// `playlist-next`: the next entry of the queue (a YouTube playlist).
pub fn next_request(request_id: u64) -> String {
    json_line(request_id, &["playlist-next"])
}

/// `get_property media-title`: what is playing, as the title to speak.
pub fn title_request(request_id: u64) -> String {
    json_line(request_id, &["get_property", "media-title"])
}

/// `get_property path`: the media the player resolved, which is the video a
/// search picked and not the search string itself.
pub fn path_request(request_id: u64) -> String {
    json_line(request_id, &["get_property", "path"])
}

/// `set_property volume`: the percent [clamped](clamp_volume) to what mpv
/// accepts, written as an integer when it is a whole percent (`60`, not
/// `60.0`).
pub fn volume_request(request_id: u64, percent: f64) -> String {
    json_command(
        request_id,
        json!(["set_property", "volume", volume_number(percent)]),
    )
}

/// `get_property volume`: the percent the player is at, which is what a bare
/// "sube"/"baja" steps from.
pub fn get_volume_request(request_id: u64) -> String {
    json_line(request_id, &["get_property", "volume"])
}

/// `set_property mute`: silence this player without touching any other.
pub fn mute_request(request_id: u64, muted: bool) -> String {
    json_command(request_id, json!(["set_property", "mute", muted]))
}

/// `get_property mute`: whether this player is silenced right now.
pub fn mute_state_request(request_id: u64) -> String {
    json_line(request_id, &["get_property", "mute"])
}

/// The volume [clamped](clamp_volume) to what mpv accepts; a value no JSON
/// number should have produced (`NaN`) lands on silence instead of passing
/// through as `null`.
pub fn volume_number(percent: f64) -> Value {
    let percent = clamp_volume(percent);
    if percent.fract() == 0.0 {
        json!(percent as i64)
    } else {
        json!(percent)
    }
}

/// A percent inside mpv's usable range: `0` is silence, `130` is its
/// loudest, and mpv refuses anything outside instead of clamping it.
pub fn clamp_volume(percent: f64) -> f64 {
    if percent.is_nan() {
        return 0.0;
    }
    percent.clamp(0.0, MAX_VOLUME)
}

/// [`clamp_volume`] applied to `current + delta`: where one step up or down
/// lands, and the only arithmetic a bare "sube"/"baja" needs.
pub fn stepped_volume(current: f64, delta: f64) -> f64 {
    clamp_volume(current + delta)
}

/// What the model asked `music_volume` to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VolumeAction {
    Up,
    Down,
    /// A percent the model computed; the request builder clamps it.
    Set(f64),
    Mute,
    Unmute,
    Status,
}

/// `music_volume`'s arguments after parsing: an action to run, or the reason
/// there is nothing to run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VolumeCall {
    Run(VolumeAction),
    /// `action: "set"` without a usable `level`.
    MissingLevel,
    /// No `action`, or one this tool does not offer.
    Unknown,
}

/// The `action` argument of `music_volume` as one [`VolumeCall`]. Read
/// forgivingly — trimmed, any case, and a `level` written as `60`, `60.0` or
/// `"60 %"` — because a model speaking Spanish writes all three.
pub fn volume_call(arguments: &Value) -> VolumeCall {
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase();
    match action.as_str() {
        "up" => VolumeCall::Run(VolumeAction::Up),
        "down" => VolumeCall::Run(VolumeAction::Down),
        "set" => match level_of(arguments.get("level")) {
            Some(level) => VolumeCall::Run(VolumeAction::Set(level)),
            None => VolumeCall::MissingLevel,
        },
        "mute" => VolumeCall::Run(VolumeAction::Mute),
        "unmute" => VolumeCall::Run(VolumeAction::Unmute),
        "status" => VolumeCall::Run(VolumeAction::Status),
        _ => VolumeCall::Unknown,
    }
}

/// What the model asked `music_feedback` to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedbackCall {
    Run {
        feedback: Feedback,
        title: Option<String>,
    },
    /// No `feedback`, or one other than liked/disliked.
    Unknown,
}

/// The arguments of `music_feedback` as one [`FeedbackCall`]. The feedback
/// word is read forgivingly (trimmed, any case); a blank `title` is none, so
/// it falls back to the last track.
pub fn feedback_call(arguments: &Value) -> FeedbackCall {
    let feedback = arguments
        .get("feedback")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let feedback = match feedback.as_str() {
        "liked" => Feedback::Liked,
        "disliked" => Feedback::Disliked,
        _ => return FeedbackCall::Unknown,
    };
    let title = arguments
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned);
    FeedbackCall::Run { feedback, title }
}

/// `set`'s `level`: a number, or the text a model may write instead.
fn level_of(value: Option<&Value>) -> Option<f64> {
    let level = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().trim_end_matches('%').trim().parse().ok()?,
        _ => return None,
    };
    level.is_finite().then_some(level)
}

/// One line of mpv's socket, matched against the request it answers.
#[derive(Debug, Clone, PartialEq)]
pub enum IpcReply {
    /// mpv accepted the command: its `data`, when the command answers with one.
    Ok(Option<Value>),
    /// mpv refused it, in its own words (`property not found`, …).
    Failed(String),
    /// Not our reply: an event, or the answer to another request.
    Ignored,
}

/// Read one socket line as the reply to `request_id`. Anything that is not
/// that reply — an `event` object, another request's answer, a line that is
/// not JSON — is [`IpcReply::Ignored`], so the caller keeps reading.
pub fn parse_reply(line: &str, request_id: u64) -> IpcReply {
    let Ok(reply) = serde_json::from_str::<Value>(line.trim()) else {
        return IpcReply::Ignored;
    };
    if reply.get("event").is_some()
        || reply.get("request_id").and_then(Value::as_u64) != Some(request_id)
    {
        return IpcReply::Ignored;
    }
    match reply.get("error").and_then(Value::as_str) {
        Some("success") => IpcReply::Ok(reply.get("data").cloned().filter(|data| !data.is_null())),
        Some(error) => IpcReply::Failed(error.to_owned()),
        None => IpcReply::Ignored,
    }
}

/// The text a property reply carried (`media-title`, `path`), or none: a
/// missing, blank or non-text value is no title to speak.
pub fn reply_text(reply: &IpcReply) -> Option<String> {
    match reply {
        IpcReply::Ok(data) => data_text(data.as_ref()),
        IpcReply::Failed(_) | IpcReply::Ignored => None,
    }
}

/// [`reply_text`] for a caller that already holds its reply's `data`.
pub fn data_text(data: Option<&Value>) -> Option<String> {
    let text = data?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The percent a `get_property volume` reply carried (mpv answers
/// `{"data":100.000000,...}`).
pub fn reply_volume(reply: &IpcReply) -> Option<f64> {
    match reply {
        IpcReply::Ok(data) => data_volume(data.as_ref()),
        IpcReply::Failed(_) | IpcReply::Ignored => None,
    }
}

/// [`reply_volume`] for a caller that already holds its reply's `data`.
pub fn data_volume(data: Option<&Value>) -> Option<f64> {
    data?.as_f64().filter(|value| value.is_finite())
}

/// The flag a `get_property mute` reply carried.
pub fn data_muted(data: Option<&Value>) -> Option<bool> {
    data?.as_bool()
}

/// The title to speak, when mpv has resolved one. Until a search resolves,
/// `media-title` is the search string itself (`ytsearch1:lofi hip hop`) and
/// `path` is the `ytdl://` URL it was given; reading either of those aloud is
/// worse than saying the track is still loading.
pub fn resolved_title(title: Option<String>) -> Option<String> {
    let title = title?;
    const NOT_TITLES: [&str; 4] = ["http://", "https://", "ytdl://", "ytsearch"];
    // While yt-dlp is still expanding a playlist URL (20-40 s on the RD radio
    // mix, measured), mpv names the media after that URL with its scheme gone:
    // `watch?v=6JpUu7ttpdI&list=RD6JpUu7ttpdI&start_radio=1`, or with the `?`
    // escaped as `watch%3Fv=`. These markers are the URL forms themselves and
    // not the word "watch", so a song called "Watch Me (Whip/Nae Nae)" is
    // still a title.
    const URL_MARKERS: [&str; 4] = ["?v=", "%3Fv=", "list=RD", "youtu.be/"];
    let waiting = NOT_TITLES.iter().any(|prefix| title.starts_with(prefix))
        || URL_MARKERS.iter().any(|marker| title.contains(marker));
    (!waiting).then_some(title)
}

/// [`ENV_MUSIC_PLAYLIST`] from the process environment.
pub fn playlist_from_env() -> Option<String> {
    resolve_playlist(|name| std::env::var(name).ok())
}

/// The playlist setting with an injected lookup, so the trimming rule is
/// testable without mutating the process environment.
pub fn resolve_playlist(getenv: impl Fn(&str) -> Option<String>) -> Option<String> {
    getenv(ENV_MUSIC_PLAYLIST)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// [`ENV_MUSIC_VOLUME`] from the process environment, for the spawn.
pub fn volume_from_env() -> f64 {
    resolve_volume(|name| std::env::var(name).ok())
}

/// The volume a fresh player starts at: the setting read the same forgiving
/// way as the playlist — trimmed, and unset or blank meaning the default —
/// plus the two cases a percent can arrive as and still not be one: text that
/// is not a number (`alto`, `55%`) and a number mpv cannot use (`NaN`, `inf`)
/// both fall back to [`DEFAULT_VOLUME`] instead of to silence. A real number
/// is [clamped](clamp_volume) to mpv's range, so `200` starts at 130 and `-5`
/// at 0.
pub fn resolve_volume(getenv: impl Fn(&str) -> Option<String>) -> f64 {
    getenv(ENV_MUSIC_VOLUME)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map_or(DEFAULT_VOLUME, clamp_volume)
}

/// Whether the music tools can run at all: `mpv` has to be installed.
pub fn player_available(find: impl Fn(&str) -> Option<PathBuf>) -> bool {
    find(PLAYER_PROGRAM).is_some()
}

/// Whether a search can play: mpv asks `yt-dlp` for the stream, so it has to
/// be installed too (a playlist URL loads, a search does not).
pub fn downloader_available(find: impl Fn(&str) -> Option<PathBuf>) -> bool {
    find(DOWNLOADER_PROGRAM).is_some()
}

/// One audio file the local scan found: `path` is what mpv plays, `name` is
/// the file name the lookup reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalTrack {
    pub path: PathBuf,
    pub name: String,
}

/// Whether `name` is one of [`AUDIO_EXTENSIONS`]'s files: what the local scan
/// keeps, while covers, thumbnails and notes are dropped by their extension.
pub fn is_audio_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .is_some_and(|extension| AUDIO_EXTENSIONS.contains(&extension.as_str()))
}

/// [`ENV_MUSIC_LOCAL_DIR`] from the process environment.
pub fn local_dir() -> PathBuf {
    resolve_local_dir(|name| std::env::var(name).ok())
}

/// The local folder with an injected lookup, so the trimming rule is testable
/// without mutating the process environment: trimmed, and unset or blank
/// meaning [`DEFAULT_LOCAL_DIR`], the same forgiving read as the playlist.
pub fn resolve_local_dir(getenv: impl Fn(&str) -> Option<String>) -> PathBuf {
    getenv(ENV_MUSIC_LOCAL_DIR)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_LOCAL_DIR), PathBuf::from)
}

/// The words a music request carries that are never part of a track's name:
/// the ask itself ("pon", "escuchar"), the generic nouns ("música",
/// "canción") and the glue ("de", "la", "mi"). Compared against folded
/// tokens, so every entry is lowercase and accent-free. A query left with no
/// words after dropping these ("mi música") is a request over the whole
/// folder, not a search for a track called that.
const QUERY_NOISE: &[&str] = &[
    // The ask itself: verbs and politeness.
    "pon",
    "pone",
    "poner",
    "ponerme",
    "poneme",
    "ponme",
    "ponte",
    "ponga",
    "pongan",
    "pongeme",
    "ponle",
    "quiero",
    "quisiera",
    "escuchar",
    "escucha",
    "escuchemos",
    "suena",
    "suene",
    "dame",
    "ponerle",
    // The generic nouns a request carries.
    "musica",
    "cancion",
    "canciones",
    "tema",
    "temas",
    "artista",
    "canto",
    // Articles, pronouns and glue: Spanish.
    "el",
    "la",
    "los",
    "las",
    "un",
    "una",
    "unos",
    "unas",
    "lo",
    "le",
    "les",
    "al",
    "del",
    "de",
    "y",
    "o",
    "u",
    "en",
    "con",
    "por",
    "para",
    "que",
    "se",
    "su",
    "mi",
    "tu",
    "mis",
    "sus",
    "nos",
    "yo",
    // …and English.
    "the",
    "a",
    "an",
    "of",
    "and",
    "or",
    "in",
    "to",
    "my",
    "your",
    "with",
    "please",
    // A request over the whole folder.
    "algo",
    "cualquier",
    "cualquiera",
    "random",
    "aleatorio",
    "azar",
    // Naming the folder itself instead of a track: "poné música de mi
    // carpeta" is a request over it, not a search for a file called that.
    "carpeta",
    "carpetas",
    "local",
    "locales",
    "archivo",
    "archivos",
    "biblioteca",
    "disco",
    "discos",
    "guardada",
    "guardadas",
    "guardado",
    "guardados",
];

/// Lowercase with the accents folded away, so the query "mérida" and the
/// file "Merida" are the same word. `ñ` folds to `n` on both sides too:
/// "cancion" and "canción" are one word for a lookup.
fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|character| match character {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

/// `text` as the words a lookup compares: lowercase, folded, split on
/// anything that is not a letter or a digit.
fn tokens(text: &str) -> Vec<String> {
    fold(text)
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What the local lookup decided for one query over the scanned tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalLookup {
    /// This track plays: its index in the scanned list. A query that
    /// resembles a file's name lands here on the best-covered file; a query
    /// that names no track at all ("mi música") lands here on a pick over
    /// the folder, chosen from `seed` so the rule stays testable.
    Match(usize),
    /// Nothing local plays: the folder is empty, or nothing in it resembles
    /// the query. The caller searches online instead.
    NoMatch,
}

/// The local track `query` plays: the file whose name covers the most of the
/// query, when that cover is the whole query or one strong word of it —
/// because a spoken request arrives mangled ("Peter Heavey The Inventor of
/// the Kiss" over "Piter-G | El inventor del beso") and a long query carries
/// words the folder will never have. Only short survivors ("net" in "net
/// ring") are coincidence, not resemblance: those fall back to the online
/// search, as does everything else.
pub fn local_lookup(query: &str, tracks: &[LocalTrack], seed: u64) -> LocalLookup {
    if tracks.is_empty() {
        return LocalLookup::NoMatch;
    }
    let wanted: Vec<String> = tokens(query)
        .into_iter()
        .filter(|token| token.len() >= 2 && !QUERY_NOISE.contains(&token.as_str()))
        .collect();
    if wanted.is_empty() {
        return LocalLookup::Match((seed % tracks.len() as u64) as usize);
    }
    // The best cover, in the length of the words it matched; the first file
    // wins a tie, and the scan order is the sorted one.
    let mut best: Option<(usize, usize, usize, usize)> = None;
    for (index, track) in tracks.iter().enumerate() {
        let name = tokens(&track.name);
        let (mut score, mut count, mut longest) = (0, 0, 0);
        for word in &wanted {
            if name.iter().any(|token| token == word) {
                let length = word.chars().count();
                score += length;
                count += 1;
                longest = longest.max(length);
            }
        }
        if score == 0 {
            continue;
        }
        if best.is_none_or(|(_, best_score, _, _)| score > best_score) {
            best = Some((index, score, count, longest));
        }
    }
    match best {
        // Every word of the request is there, or a strong one is: play the
        // file. Otherwise the resemblance is coincidence.
        Some((index, _, count, longest)) if count == wanted.len() || longest >= STRONG_WORD => {
            LocalLookup::Match(index)
        }
        _ => LocalLookup::NoMatch,
    }
}

/// The length a matched word needs to carry a match on its own: short words
/// ("net", "rap") turn up in unrelated names, long ones ("inventor",
/// "darling") are the title.
const STRONG_WORD: usize = 4;

/// What the model reads after a play call whose title arrived.
pub fn started(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return started_unconfirmed("la música");
    }
    format!("Música: ya está sonando «{title}».")
}

/// What the model reads after a play call that could not wait for the title
/// (a search takes seconds to resolve, and the round does not wait): the
/// player was told what to play, which is all that is known so far.
pub fn started_unconfirmed(source: &str) -> String {
    format!(
        "Música: le pedí a mpv que ponga {source}; debería empezar en unos segundos, \
         aunque todavía no me confirma el título."
    )
}

/// What the model reads when the player was already playing that same media
/// and was left alone.
pub fn already_playing(title: Option<&str>) -> String {
    match title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => format!("Música: ya está sonando «{title}», no la reinicié."),
        None => "Música: ya hay música sonando, no la reinicié.".to_owned(),
    }
}

/// What the model reads after `music_stop`.
pub fn stopped(title: Option<&str>) -> String {
    match title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => format!("Música: detuve «{title}»."),
        None => "Música: detuve la música.".to_owned(),
    }
}

/// What the model reads after `music_next` moved to another entry.
pub fn advanced(title: Option<&str>) -> String {
    match title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => format!("Música: pasé a «{title}»."),
        None => "Música: pasé a la siguiente pista.".to_owned(),
    }
}

/// What the model reads when the queue has no next entry: mpv refuses
/// `playlist-next` with `error running command` and keeps playing.
pub fn no_next() -> String {
    "Música: no hay otra pista en la cola, así que sigue sonando la misma. Si querías otra \
     cosa, dime qué poner."
        .to_owned()
}

/// What the model reads when nothing of ours is playing (no socket, or the
/// player already exited).
pub fn nothing_playing() -> String {
    "Música: no hay nada sonando ahora mismo.".to_owned()
}

/// What the model reads after the volume moved, with the percent that was
/// really set — after clamping, so the next bare "sube"/"baja" starts from
/// the truth instead of over- or undershooting.
pub fn volume_set(percent: f64) -> String {
    format!("Música: volumen al {} %.", clamp_volume(percent))
}

/// What the model reads after `mute`.
pub fn muted() -> String {
    "Música: silencié la música; sigue sonando, sin audio.".to_owned()
}

/// What the model reads after `unmute`.
pub fn unmuted() -> String {
    "Música: quité el silencio, la música vuelve a sonar.".to_owned()
}

/// What the model reads for `status`: the volume, whether it is silenced, and
/// the title when the player names one.
pub fn volume_status(percent: f64, muted: bool, title: Option<&str>) -> String {
    let percent = clamp_volume(percent);
    let silence = if muted { ", en silencio" } else { "" };
    match title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) if muted => format!("Música: «{title}» está al {percent} %{silence}."),
        Some(title) => format!("Música: «{title}» suena al {percent} %."),
        None => format!("Música: el volumen está al {percent} %{silence}."),
    }
}

/// What the model reads when `set` arrived without a number.
pub fn volume_missing_level() -> String {
    "Música: para poner un volumen concreto falta el número en el argumento level (de 0 a \
     130)."
        .to_owned()
}

/// What the model reads when it asked for a volume action that does not exist.
pub fn volume_unknown_action() -> String {
    "Música: esa acción de volumen no existe. Las que hay son up (subir), down (bajar), set \
     (con level), mute (silenciar), unmute (quitar el silencio) y status (en qué volumen está)."
        .to_owned()
}

/// What the model reads when the player answered without a volume to report.
pub fn volume_unreadable() -> String {
    "Música: mpv no me dijo en qué volumen está, así que no lo toqué.".to_owned()
}

/// What the model reads when nobody configured a playlist.
pub fn playlist_not_configured() -> String {
    format!(
        "Música: no hay playlist configurada, así que no puedo ponerla. Pídele al usuario que \
         defina {ENV_MUSIC_PLAYLIST} con la URL de su lista (por ejemplo la de YouTube) y vuelva \
         a abrir Nova."
    )
}

/// What the model reads when `mpv` is not installed. The install request is
/// reserved for the emergency text; by itself this is only why mpv was
/// skipped and a fallback was tried instead.
pub fn player_missing() -> String {
    format!(
        "Música: {PLAYER_PROGRAM} no está instalado, así que no tengo reproductor local para \
         poner música."
    )
}

/// What the model reads when a search cannot resolve because `yt-dlp` is not
/// installed: a playlist URL would still play, a search would not. The
/// install request is reserved for the emergency text.
pub fn downloader_missing() -> String {
    format!(
        "Música: {DOWNLOADER_PROGRAM} no está instalado, así que mpv no puede resolver búsquedas \
         en YouTube. Una playlist configurada sí sonaría."
    )
}

/// What the model reads when the fallback chain opened the YouTube search in
/// the user's default browser.
pub fn browser_fallback(query: &str) -> String {
    format!(
        "Música: abrí la búsqueda de YouTube en el navegador para «{}»; la música sigue ahí.",
        query.trim()
    )
}

/// What the model reads when the fallback chain put gentle-stream background
/// music on instead, naming the piece when the player reported one.
pub fn gentle_stream_fallback(title: Option<&str>) -> String {
    match title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => {
            format!("Música: puse música de fondo con gentle-stream («{title}»), así que ya suena.")
        }
        None => "Música: puse música de fondo con gentle-stream, así que ya suena.".to_owned(),
    }
}

/// What the model reads when every music path is down: tell the user and wait
/// instead of retrying forever. This is the one place the install hint lives.
pub fn emergency() -> String {
    "Música: no pude poner música por ninguna vía: mpv/yt-dlp no están disponibles o fallaron, \
     el navegador no se pudo abrir y gentle-stream tampoco respondió. Dile al usuario que no hay \
     música sonando y que revise si le falta instalar mpv, yt-dlp o el navegador; espera su \
     respuesta en vez de reintentar."
        .to_owned()
}

/// What the model reads when the player could not be started.
pub fn spawn_failed(detail: &str) -> String {
    format!("Música: no pude arrancar {PLAYER_PROGRAM} ({detail}), así que no hay música sonando.")
}

/// What the model reads when mpv accepted nothing in time. The round never
/// waits longer: a player that does not answer is a player to retry later.
pub fn timeout() -> String {
    format!(
        "Música: {PLAYER_PROGRAM} no respondió a tiempo, así que no toqué nada. Se puede volver a \
         intentar."
    )
}

/// What the model reads when mpv refused a command, in mpv's own words.
pub fn failed(detail: &str) -> String {
    format!("Música: {PLAYER_PROGRAM} no aceptó el pedido ({detail}).")
}

/// What the model reads when `play_music` arrived without a query.
pub fn missing_query() -> String {
    "Música: falta el texto a buscar en el argumento query.".to_owned()
}

/// What the model reads after `music_feedback` recorded the user's taste.
pub fn feedback_recorded(feedback: Feedback, title: Option<&str>) -> String {
    let verdict = match feedback {
        Feedback::Liked => "que te gusta",
        Feedback::Disliked => "que no te gusta",
    };
    match title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => format!("Música: anoté {verdict} «{title}»."),
        None => format!("Música: anoté {verdict} la última canción."),
    }
}

/// What the model reads when `music_feedback` arrives before anything played:
/// there is no track to rate yet.
pub fn nothing_to_rate() -> String {
    "Música: todavía no hay ninguna canción que haya puesto, así que no hay nada que valorar."
        .to_owned()
}

/// What the model reads when `music_feedback` arrived without liked/disliked.
pub fn feedback_unknown() -> String {
    "Música: para valorar una canción manda feedback con liked o disliked.".to_owned()
}

/// What the model reads when the feedback could not be saved to disk.
pub fn feedback_save_failed(detail: &str) -> String {
    format!("Música: no pude guardar la valoración ({detail}).")
}

/// One request as mpv reads it: a JSON object with its `command` and the
/// `request_id` its reply echoes (the workspace's `serde_json` keeps the
/// insertion order, so the line is exactly this shape).
fn json_line(request_id: u64, command: &[&str]) -> String {
    json_command(request_id, json!(command))
}

/// [`json_line`] for a command that carries more than text (a volume, a flag).
fn json_command(request_id: u64, command: Value) -> String {
    json!({ "command": command, "request_id": request_id }).to_string()
}
