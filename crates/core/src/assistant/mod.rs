//! Pure logic for the tools a voice round can call: the clock injected into
//! the system prompt, the weather from Open-Meteo, web results from
//! DuckDuckGo, the music the assistant plays through mpv, and the desktop
//! applications and web pages the launcher opens.
//!
//! This module is deterministic on purpose: no network, no clock, no
//! filesystem, no processes, except [`music_history`], whose functions read
//! and rewrite the one JSONL path their caller hands them. [`clock_note`]
//! takes the instant and the local offset, the parsers take the bytes a
//! caller already fetched, and [`music`] builds the player's argv, its socket
//! requests and its texts; the app crate owns the HTTP calls, the spawns, the
//! timeouts and the tool loop (see
//! `crates/app/src/features/voice/turn.rs`).

use serde_json::{Value, json};

pub mod duckduckgo;
pub mod launcher;
pub mod music;
pub mod music_history;
pub mod open_meteo;

#[cfg(test)]
mod tests;

/// The city whose weather `get_weather` reports, as the user typed it. Unset
/// (or blank): the tool says no location is configured instead of guessing.
pub const ENV_WEATHER_CITY: &str = "NOVA_WEATHER_CITY";
/// The tool that answers with the weather of [`ENV_WEATHER_CITY`].
pub const TOOL_GET_WEATHER: &str = "get_weather";
/// The tool that searches the web through DuckDuckGo.
pub const TOOL_WEB_SEARCH: &str = "web_search";
/// Model calls one round may spend: the loop asks for tools at most until the
/// last of them, which withholds them so the round always ends in a reply.
pub const MAX_TOOL_ITERATIONS: usize = 4;
/// Cap for one tool's HTTP call, geocoding hop included.
pub const TOOL_TIMEOUT_SECS: u64 = 10;
/// How many search results are handed to the model.
pub const MAX_SEARCH_RESULTS: usize = 5;

const WEEKDAYS: [&str; 7] = [
    "jueves",
    "viernes",
    "sábado",
    "domingo",
    "lunes",
    "martes",
    "miércoles",
];
const MONTHS: [&str; 12] = [
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
];
const CLOCK_RULE: &str =
    "Responde las preguntas sobre la fecha o la hora con este dato; no las inventes.";
/// Music guidance appended only when the history has something to remember: how
/// to self-pick on open-ended requests and when to record explicit taste.
const MUSIC_GUIDANCE: &str = "Cuando el usuario pida música sin nombrar un género, un artista ni una \
canción, elige tú la pista: que sea diferente de lo que pusiste recientemente, prefiriendo lo que le gustó \
y evitando lo que recibió una valoración negativa, y dile qué elegiste. Cuando exprese que le gusta o no \
le gusta la canción actual o la última que pusiste, llama a music_feedback. Cuando tengas que poner música, \
decide tú dónde y cómo reproducirla sin pedir permiso y encadena las alternativas mecánicas si una falla o \
no está disponible (local, yt-dlp/mpv, abrir la búsqueda de YouTube en el navegador y gentle-stream de \
fondo). Solo pide permiso o deja el paso al usuario cuando haya que instalar software (mpv, yt-dlp, \
sudo/xbps), cuando la acción sea de riesgo alto o fuera de lo conocido (URLs que no son de música, \
aplicaciones desconocidas, cambios de configuración del sistema) o cuando todo esté roto (emergencia: \
nada suena y todas las vías fallaron; avísale y espera, no reintentes).";

/// The `tools` array of a request, in the wire shape both dialects of
/// `gentle_core::llm` serialize today, so the model knows what it can call:
/// the clock needs no tool, and the weather, the search, the five music tools
/// and the two launcher tools are offered every round.
pub fn tool_specs() -> Vec<Value> {
    let mut specs = vec![
        json!({
            "type": "function",
            "function": {
                "name": TOOL_GET_WEATHER,
                "description": "El clima de ahora y el pronóstico de los próximos días en la \
                                ciudad configurada. No lleva argumentos: la ciudad ya está elegida.",
                "parameters": { "type": "object", "properties": {} },
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": TOOL_WEB_SEARCH,
                "description": "Busca en internet con DuckDuckGo y devuelve los títulos, los \
                                enlaces y los fragmentos de los primeros resultados. Úsala para \
                                noticias, precios, estrenos o cualquier cosa que no sepas de memoria.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Qué buscar, en palabras clave.",
                        }
                    },
                    "required": ["query"],
                },
            }
        }),
    ];
    specs.append(&mut music::tool_specs());
    specs.append(&mut launcher::tool_specs());
    specs
}

/// The names [`tool_specs`] offers, for a caller that has to tell a known
/// tool from a hallucinated one.
pub fn tool_names() -> [&'static str; 10] {
    let [
        play_music,
        play_playlist,
        music_stop,
        music_next,
        music_volume,
        music_feedback,
    ] = music::TOOL_NAMES;
    let [open_app, open_url] = launcher::TOOL_NAMES;
    [
        TOOL_GET_WEATHER,
        TOOL_WEB_SEARCH,
        play_music,
        play_playlist,
        music_stop,
        music_next,
        music_volume,
        music_feedback,
        open_app,
        open_url,
    ]
}

/// The clock block of the system prompt: the local date, time and offset of
/// one instant, plus the rule that answers come from it.
pub fn clock_note(unix_secs: i64, offset_secs: i64) -> String {
    let local = unix_secs.saturating_add(offset_secs);
    let days = local.div_euclid(86_400);
    let seconds = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = WEEKDAYS[days.rem_euclid(7) as usize];
    format!(
        "Fecha y hora local del sistema: {weekday} {day} de {} de {year}, {:02}:{:02} ({}).\n{CLOCK_RULE}",
        MONTHS[(month - 1) as usize],
        seconds / 3600,
        (seconds % 3600) / 60,
        zone_label(offset_secs),
    )
}

/// The machine block of the system prompt: the real platform Nova runs on,
/// plus the rule that keeps answers on that platform instead of assuming
/// another one (the classic "answers for Windows on a Linux box").
const MACHINE_RULE: &str = "Úsalo cuando te pregunten por el equipo, el sistema o la ubicación de algo: responde para \
ese sistema operativo y no asumas otro (por ejemplo Windows) salvo que el usuario lo pida.";

/// The platform and host Nova runs on, as the system prompt block that stops
/// the model from answering for a machine the user is not on. An empty
/// `hostname` leaves only the platform.
pub fn machine_note(platform: &str, hostname: &str) -> String {
    let host = if hostname.is_empty() {
        String::new()
    } else {
        format!(" (hostname: {hostname})")
    };
    format!("Equipo donde corre Nova: {platform}{host}.\n{MACHINE_RULE}")
}

/// The configured personality with the clock block appended, so every round
/// carries the date and time without spending a tool call on them. A non-empty
/// taste note is appended as its own section followed by the music guidance;
/// no note (empty history) leaves the prompt byte-identical to the clock-only
/// one.
pub fn system_prompt_with_clock(base: &str, note: &str, taste: Option<&str>) -> String {
    let base = base.trim_end();
    let mut prompt = if note.is_empty() {
        base.to_owned()
    } else {
        format!("{base}\n\n{note}")
    };
    if let Some(taste) = taste.map(str::trim).filter(|taste| !taste.is_empty()) {
        prompt.push_str("\n\n");
        prompt.push_str(taste);
        prompt.push_str("\n\n");
        prompt.push_str(MUSIC_GUIDANCE);
    }
    prompt
}

/// [`ENV_WEATHER_CITY`] from the process environment.
pub fn weather_city_from_env() -> Option<String> {
    resolve_weather_city(|name| std::env::var(name).ok())
}

/// The city setting with an injected lookup, so the trimming rule is testable
/// without mutating the process environment.
pub fn resolve_weather_city(getenv: impl Fn(&str) -> Option<String>) -> Option<String> {
    getenv(ENV_WEATHER_CITY)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The `query` argument of `web_search`, when the model actually sent one.
pub fn search_query(arguments: &Value) -> Option<String> {
    arguments
        .get("query")?
        .as_str()
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .map(str::to_owned)
}

/// What the model gets back for a tool nobody offers.
pub fn unknown_tool(name: &str) -> String {
    format!(
        "Herramienta desconocida: «{name}». Las que existen son {}.",
        listed_tools()
    )
}

/// [`tool_names`] as one Spanish enumeration: `a, b, c y d`.
fn listed_tools() -> String {
    let names = tool_names();
    let (last, rest) = names.split_last().expect("the tools are never empty");
    format!("{} y {last}", rest.join(", "))
}

/// Percent-encode one URL component (query value) as UTF-8, keeping the
/// unreserved characters: the same shape for both services' builders.
pub(crate) fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's
/// `civil_from_days`, the same in every libc).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// `UTC-03:00`: the offset is the zone the app can state without a timezone
/// database, and the model needs no name to answer.
fn zone_label(offset_secs: i64) -> String {
    let minutes = offset_secs.div_euclid(60);
    let sign = if minutes < 0 { '-' } else { '+' };
    let absolute = minutes.abs();
    format!("UTC{sign}{:02}:{:02}", absolute / 60, absolute % 60)
}
