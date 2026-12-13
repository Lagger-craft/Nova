//! Music through mpv: the argv of the one detached player, the IPC one-liners
//! that drive it over its socket, the parsers that read mpv's replies and the
//! Spanish text the model reads back.
//!
//! Deterministic on purpose, like the rest of this module: no process is
//! spawned, no socket is opened and no environment is read here. The app owns
//! the spawn, the socket and its timeouts (see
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

/// The user's fixed playlist, a URL. Unset (or blank): `play_playlist` says
/// no playlist is configured instead of guessing one.
pub const ENV_MUSIC_PLAYLIST: &str = "NOVA_MUSIC_PLAYLIST";
/// The player the music tools drive.
pub const PLAYER_PROGRAM: &str = "mpv";
/// What resolves a search into a stream: mpv's own yt-dlp hook runs it.
pub const DOWNLOADER_PROGRAM: &str = "yt-dlp";
/// The socket file, inside the session's runtime directory, that every music
/// call talks to: one shared player for the whole app.
pub const SOCKET_FILE: &str = "nova-mpv.sock";
/// `yt-dlp`'s search pseudo-URL: the first YouTube result for a query.
pub const SEARCH_PREFIX: &str = "ytdl://ytsearch1:";
/// Budget for one whole music tool call. The player is never awaited longer
/// than this: a slow or dead mpv degrades to a sentence instead of stalling
/// the voice round.
pub const TIMEOUT_MS: u64 = 2_000;

pub const TOOL_PLAY_MUSIC: &str = "play_music";
pub const TOOL_PLAY_PLAYLIST: &str = "play_playlist";
pub const TOOL_MUSIC_STOP: &str = "music_stop";
pub const TOOL_MUSIC_NEXT: &str = "music_next";

/// The four music tools, in the order [`tool_specs`] offers them.
pub const TOOL_NAMES: [&str; 4] = [
    TOOL_PLAY_MUSIC,
    TOOL_PLAY_PLAYLIST,
    TOOL_MUSIC_STOP,
    TOOL_MUSIC_NEXT,
];

/// The music tools as the model sees them: one takes a search query, the
/// other three take nothing.
pub fn tool_specs() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": TOOL_PLAY_MUSIC,
                "description": "Pone música: busca el texto en YouTube y la reproduce con mpv. \
                                Devuelve el título (o avisa de que todavía no lo confirma).",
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

/// The media a playlist plays: the configured URL, as the user wrote it.
pub fn playlist_media(url: &str) -> String {
    url.trim().to_owned()
}

/// The arguments that start the detached player on `media` listening on
/// `socket`. The program name is not included; the caller spawns
/// [`PLAYER_PROGRAM`] with these.
///
/// Every element is one argument: the media is never split and no shell reads
/// it, so a query can carry spaces, quotes or a ñ without escaping.
pub fn player_argv(socket: &Path, media: &str) -> Vec<String> {
    vec![
        "--no-video".to_owned(),
        "--force-window=no".to_owned(),
        "--no-terminal".to_owned(),
        // One instance per playback: it exits when the track ends, so a dead
        // socket means nothing is playing instead of an idle player.
        "--idle=no".to_owned(),
        format!("--input-ipc-server={}", socket.display()),
        media.to_owned(),
    ]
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

/// The title to speak, when mpv has resolved one. Until a search resolves,
/// `media-title` is the search string itself (`ytsearch1:lofi hip hop`) and
/// `path` is the `ytdl://` URL it was given; reading either of those aloud is
/// worse than saying the track is still loading.
pub fn resolved_title(title: Option<String>) -> Option<String> {
    let title = title?;
    const NOT_TITLES: [&str; 4] = ["http://", "https://", "ytdl://", "ytsearch"];
    let waiting = NOT_TITLES.iter().any(|prefix| title.starts_with(prefix));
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

/// Whether the music tools can run at all: `mpv` has to be installed.
pub fn player_available(find: impl Fn(&str) -> Option<PathBuf>) -> bool {
    find(PLAYER_PROGRAM).is_some()
}

/// Whether a search can play: mpv asks `yt-dlp` for the stream, so it has to
/// be installed too (a playlist URL loads, a search does not).
pub fn downloader_available(find: impl Fn(&str) -> Option<PathBuf>) -> bool {
    find(DOWNLOADER_PROGRAM).is_some()
}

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

/// What the model reads when nobody configured a playlist.
pub fn playlist_not_configured() -> String {
    format!(
        "Música: no hay playlist configurada, así que no puedo ponerla. Pídele al usuario que \
         defina {ENV_MUSIC_PLAYLIST} con la URL de su lista (por ejemplo la de YouTube) y vuelva \
         a abrir Nova."
    )
}

/// What the model reads when `mpv` is not installed.
pub fn player_missing() -> String {
    format!(
        "Música: no puedo poner música porque {PLAYER_PROGRAM} no está instalado. Pídele al \
         usuario que lo instale (por ejemplo `sudo pacman -S mpv`)."
    )
}

/// What the model reads when a search cannot resolve because `yt-dlp` is not
/// installed: a playlist URL would still play, a search would not.
pub fn downloader_missing() -> String {
    format!(
        "Música: no puedo buscar en YouTube porque {DOWNLOADER_PROGRAM} no está instalado, y es \
         lo que mpv usa para resolver las búsquedas. Una playlist configurada sí sonaría."
    )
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

/// One request as mpv reads it: a JSON object with its `command` and the
/// `request_id` its reply echoes (the workspace's `serde_json` keeps the
/// insertion order, so the line is exactly this shape).
fn json_line(request_id: u64, command: &[&str]) -> String {
    json!({ "command": command, "request_id": request_id }).to_string()
}
