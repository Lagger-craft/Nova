//! Opening desktop applications and web pages: how a `.desktop` file is read,
//! how a spoken name is matched against the installed applications, which URLs
//! are safe to hand a browser, and the Spanish text the model reads back.
//!
//! Deterministic on purpose, like the rest of this module: no filesystem, no
//! processes, no network. The app scans the application directories and spawns
//! the launcher (see `crates/app/src/features/voice/turn.rs`); here live the
//! parsers, the matcher, the URL validator and the texts.

use serde_json::{Value, json};

use crate::web_browsers;

/// The tool that opens a desktop application by name.
pub const TOOL_OPEN_APP: &str = "open_app";
/// The tool that opens an http(s) page in the user's default browser.
pub const TOOL_OPEN_URL: &str = "open_url";

/// The launcher tools, in the order [`tool_specs`] offers them.
pub const TOOL_NAMES: [&str; 2] = [TOOL_OPEN_APP, TOOL_OPEN_URL];

/// How many tied candidates an ambiguity sentence names: enough to tell them
/// apart without turning the spoken answer into a list.
const MAX_AMBIGUOUS_NAMES: usize = 3;

/// The launcher tools as the model sees them: one takes an application name,
/// the other an http(s) URL.
pub fn tool_specs() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": TOOL_OPEN_APP,
                "description": "Abre una aplicación del escritorio por su nombre (por ejemplo \
                                Firefox, GIMP o Spotify). Úsala cuando el usuario pida abrir un \
                                programa.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "app": {
                            "type": "string",
                            "description": "Nombre de la aplicación a abrir.",
                        }
                    },
                    "required": ["app"],
                },
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": TOOL_OPEN_URL,
                "description": "Abre una página web en el navegador predeterminado del usuario. \
                                Solo enlaces http o https. Si el usuario pidió música y mpv o \
                                yt-dlp no pueden, abre sin preguntar la búsqueda de YouTube en \
                                el navegador; para cualquier otro enlace que no sea de música, \
                                pregunta primero si es de riesgo alto o fuera de lo conocido.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {
                            "type": "string",
                            "description": "La dirección web que se abre, con http:// o https://.",
                        }
                    },
                    "required": ["url"],
                },
            }
        }),
    ]
}

/// The fields of a `.desktop` file's main `[Desktop Entry]` section that the
/// launcher needs: what to call the application, its command and whether the
/// desktop hides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub name: String,
    pub exec: Option<String>,
    pub no_display: bool,
    pub hidden: bool,
}

impl DesktopEntry {
    /// Whether the desktop shows this application: a NoDisplay or Hidden entry
    /// is an implementation detail, not something the user can open by name.
    pub fn displays(&self) -> bool {
        !self.no_display && !self.hidden
    }
}

/// Read the main `[Desktop Entry]` section of a `.desktop` file: `Name`,
/// `Exec` and the `NoDisplay`/`Hidden` flags. `[Desktop Action …]` sections
/// (and any other group) are ignored so an action can never replace the
/// application's own name or command. A file without a `[Desktop Entry]`
/// section or without a `Name` is not an entry.
pub fn desktop_entry(content: &str) -> Option<DesktopEntry> {
    let mut in_main = false;
    let mut name: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut no_display = false;
    let mut hidden = false;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "Name" if !value.is_empty() => name = Some(value.to_owned()),
            "Exec" if !value.is_empty() => exec = Some(value.to_owned()),
            "NoDisplay" => no_display = parse_flag(value),
            "Hidden" => hidden = parse_flag(value),
            _ => {}
        }
    }
    Some(DesktopEntry {
        name: name?,
        exec,
        no_display,
        hidden,
    })
}

/// A `.desktop` flag (`NoDisplay`, `Hidden`): only `true` (any case) is one.
fn parse_flag(value: &str) -> bool {
    value.eq_ignore_ascii_case("true")
}

/// One application a spoken name can match: its desktop id and the name it
/// shows.
pub type AppCandidate<'a> = (&'a str, &'a str);

/// What a spoken application name resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppMatch<'a> {
    /// One candidate clearly wins.
    Found(AppCandidate<'a>),
    /// Several candidates tie at the best rank; the model has to ask.
    Ambiguous(Vec<AppCandidate<'a>>),
    /// Nothing matched.
    None,
}

/// Pick the best candidate for a spoken `query`. Comparison ignores case and
/// accents. An exact name (or desktop id) beats a match at the start of a word
/// ("fire" → Firefox), which beats a match inside a word ("fox" → Firefox);
/// ties with more than one candidate are ambiguous.
pub fn match_app<'a>(candidates: &[AppCandidate<'a>], query: &str) -> AppMatch<'a> {
    let query = fold(query);
    if query.is_empty() {
        return AppMatch::None;
    }
    let mut best_rank = u8::MAX;
    let mut best: Vec<AppCandidate<'a>> = Vec::new();
    for &(desktop_id, display_name) in candidates {
        let Some(rank) = rank_candidate(desktop_id, display_name, &query) else {
            continue;
        };
        if rank < best_rank {
            best_rank = rank;
            best.clear();
            best.push((desktop_id, display_name));
        } else if rank == best_rank {
            best.push((desktop_id, display_name));
        }
    }
    match best.len() {
        0 => AppMatch::None,
        1 => AppMatch::Found(best[0]),
        _ => {
            best.sort_by(|a, b| {
                a.1.to_lowercase()
                    .cmp(&b.1.to_lowercase())
                    .then_with(|| a.0.cmp(b.0))
            });
            AppMatch::Ambiguous(best)
        }
    }
}

/// How well one candidate matches an already folded `query`: 0 exact,
/// 1 start of a word, 2 substring; `None` when it does not match.
fn rank_candidate(desktop_id: &str, display_name: &str, query: &str) -> Option<u8> {
    let name = fold(display_name);
    let id = fold(desktop_id);
    if name == query || id == query {
        return Some(0);
    }
    let starts_word = |text: &str| {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .any(|word| word.starts_with(query))
    };
    if starts_word(&name) || starts_word(&id) {
        return Some(1);
    }
    (name.contains(query) || id.contains(query)).then_some(2)
}

/// Lowercased, accent-folded text so `Música` and `MUSICA` compare equal.
fn fold(text: &str) -> String {
    text.trim()
        .chars()
        .flat_map(char::to_lowercase)
        .map(fold_char)
        .collect()
}

/// The base letter of a Latin accented character; everything else is itself.
fn fold_char(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        'ý' | 'ÿ' => 'y',
        other => other,
    }
}

/// The `app` argument of `open_app`, when the model actually sent one.
pub fn app_query(arguments: &Value) -> Option<String> {
    arguments
        .get("app")?
        .as_str()
        .map(str::trim)
        .filter(|app| !app.is_empty())
        .map(str::to_owned)
}

/// The `url` argument of `open_url`, trimmed; still to be validated with
/// [`allowed_url`].
pub fn url_argument(arguments: &Value) -> Option<String> {
    arguments
        .get("url")?
        .as_str()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
}

/// Whether `url` is safe to hand the default browser: only http or https,
/// with nothing before the scheme (so it cannot read as an option) and no
/// spaces or control characters. `file:`, `javascript:`, `data:` and custom
/// schemes are refused.
pub fn allowed_url(url: &str) -> bool {
    let web_scheme = url.starts_with("http://") || url.starts_with("https://");
    web_scheme && web_browsers::is_web_url(url)
}

/// What the model reads after an application was launched.
pub fn app_opened(name: &str) -> String {
    format!("Sistema: abrí la aplicación «{}».", name.trim())
}

/// What the model reads after a page was handed to the default browser.
pub fn url_opened(url: &str) -> String {
    format!(
        "Sistema: abrí {} en el navegador predeterminado.",
        url.trim()
    )
}

/// What the model reads when no installed application matches the name. It
/// names nothing installed: only the query the user already said.
pub fn app_not_found(query: &str) -> String {
    format!(
        "Sistema: no encontré ninguna aplicación instalada que se llame «{}».",
        query.trim()
    )
}

/// What the model reads when several applications tie for the spoken name:
/// the top candidates, so it can ask which one.
pub fn app_ambiguous(query: &str, names: &[&str]) -> String {
    let shown: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| !name.trim().is_empty())
        .take(MAX_AMBIGUOUS_NAMES)
        .collect();
    format!(
        "Sistema: «{}» coincide con varias aplicaciones: {}. Dime cuál con más detalle.",
        query.trim(),
        quoted_list(&shown)
    )
}

/// `«a», «b» y «c»`.
fn quoted_list(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("«{name}»")).collect();
    match quoted.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} y {last}", rest.join(", ")),
    }
}

/// What the model reads when `open_app` arrived without an app name.
pub fn missing_app() -> String {
    "Sistema: falta el nombre de la aplicación en el argumento app.".to_owned()
}

/// What the model reads when `open_url` arrived without a URL.
pub fn missing_url() -> String {
    "Sistema: falta el enlace en el argumento url.".to_owned()
}

/// What the model reads when the URL is not an http(s) web address.
pub fn url_rejected() -> String {
    "Sistema: solo puedo abrir enlaces http o https; ese no es un enlace válido para el \
     navegador."
        .to_owned()
}

/// What the model reads when the platform has no launcher wired up.
pub fn unsupported_platform() -> String {
    "Sistema: abrir aplicaciones y enlaces no está disponible en esta plataforma.".to_owned()
}

/// What the model reads when the launcher could not be started.
pub fn spawn_failed(detail: &str) -> String {
    format!("Sistema: no pude iniciar el lanzador ({detail}).")
}
