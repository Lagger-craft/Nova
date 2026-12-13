//! DuckDuckGo, keyless: the HTML-only `lite` endpoint and a small parser for
//! the markup it answers with.
//!
//! DuckDuckGo rate-limits and, past that, answers with a captcha page instead
//! of results; [`is_blocked`] tells that apart from a search that legitimately
//! found nothing, so the round can say which one happened.

use super::MAX_SEARCH_RESULTS;
use super::encode_component;

pub const LITE_ENDPOINT: &str = "https://lite.duckduckgo.com/lite/";
/// The class the `lite` page marks every result link with.
const RESULT_LINK: &str = "class='result-link'";
/// The class of the cell that carries a result's snippet.
const RESULT_SNIPPET: &str = "class='result-snippet'";
/// The captcha wall's marker: it never appears on a results page.
const CAPTCHA_MARKER: &str = "anomaly-modal";
/// Snippets are spoken summaries, not pages: a long one is cut here.
const SNIPPET_CHARS: usize = 240;

/// One result: the title, its link and the snippet under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// The search request for a query.
pub fn search_url(query: &str) -> String {
    format!("{LITE_ENDPOINT}?q={}", encode_component(query.trim()))
}

/// The top results of a `lite` page, at most [`super::MAX_SEARCH_RESULTS`].
pub fn parse_results(html: &str) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    let mut cursor = 0;
    while hits.len() < MAX_SEARCH_RESULTS {
        let Some(marker) = html[cursor..].find(RESULT_LINK).map(|at| cursor + at) else {
            break;
        };
        // The tag carrying the class is the `<a …>` the marker belongs to.
        let tag_start = html[cursor..marker]
            .rfind('<')
            .map_or(marker, |at| cursor + at);
        let Some(open_end) = html[marker..].find('>').map(|at| marker + at) else {
            break;
        };
        let tag = &html[tag_start..open_end];
        let body_start = open_end + 1;
        let body_end = html[body_start..]
            .find("</a>")
            .map_or(html.len(), |at| body_start + at);
        // A result's own window ends where the next one starts, so a result
        // without a snippet never borrows the next one's text.
        let window_end = html[body_start..]
            .find(RESULT_LINK)
            .map_or(html.len(), |at| body_start + at);
        // Past the anchor's own text: the next marker is still searched from
        // there, so its `<a …>` tag stays inside the slice that is read.
        cursor = body_end;
        let Some(url) = attribute(tag, "href").and_then(|href| clean_url(&href)) else {
            continue;
        };
        hits.push(SearchHit {
            title: text_of(&html[body_start..body_end]),
            url,
            snippet: snippet_in(&html[body_end..window_end]),
        });
    }
    hits
}

/// Whether the page is DuckDuckGo's captcha wall instead of results.
pub fn is_blocked(html: &str) -> bool {
    html.contains(CAPTCHA_MARKER)
}

/// The results as the compact text the model reads.
pub fn render_results(query: &str, hits: &[SearchHit]) -> String {
    let mut text = format!("Resultados de DuckDuckGo para «{}»:", query.trim());
    for (index, hit) in hits.iter().enumerate() {
        text.push_str(&format!("\n{}. {}", index + 1, hit.title));
        text.push_str(&format!("\n   {}", hit.url));
        let snippet = trim_snippet(&hit.snippet);
        if !snippet.is_empty() {
            text.push_str(&format!("\n   {snippet}"));
        }
    }
    text
}

/// What the model reads when the search legitimately found nothing.
pub fn no_results(query: &str) -> String {
    format!(
        "Búsqueda: DuckDuckGo no encontró resultados para «{}».",
        query.trim()
    )
}

/// What the model reads when DuckDuckGo walled the request behind a captcha.
pub fn blocked() -> String {
    "Búsqueda: DuckDuckGo bloqueó la consulta con un captcha (responde con una página de \
     «anomaly», no con resultados). No pude buscar nada: dilo con franqueza en vez de inventar."
        .to_owned()
}

/// What the model reads when the call arrived without a query.
pub fn missing_query() -> String {
    "Búsqueda: la llamada llegó sin el campo «query». Vuelve a llamar a web_search con lo que \
     pidió el usuario."
        .to_owned()
}

/// What the model reads when the service answers with an error status.
pub fn http_failed(status: u16) -> String {
    format!("Búsqueda: DuckDuckGo respondió HTTP {status}.")
}

/// What the model reads when the request never reached the service.
pub fn unreachable(detail: &str) -> String {
    format!("Búsqueda: no pude conectarme con DuckDuckGo ({detail}).")
}

fn trim_snippet(snippet: &str) -> String {
    if snippet.chars().count() <= SNIPPET_CHARS {
        return snippet.to_owned();
    }
    let head: String = snippet.chars().take(SNIPPET_CHARS - 1).collect();
    format!("{}…", head.trim_end())
}

/// The snippet of the result whose window starts at `window`.
fn snippet_in(window: &str) -> String {
    let Some(marker) = window.find(RESULT_SNIPPET) else {
        return String::new();
    };
    let Some(open_end) = window[marker..].find('>').map(|at| marker + at) else {
        return String::new();
    };
    let body = &window[open_end + 1..];
    let end = body.find("</td>").unwrap_or(body.len());
    text_of(&body[..end])
}

/// The value of one attribute in a tag, single or double quoted.
fn attribute(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(at) = tag.find(&needle) {
            let rest = &tag[at + needle.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_owned());
            }
        }
    }
    None
}

/// The real target of a `lite` link, which is wrapped in DuckDuckGo's own
/// redirector (`//duckduckgo.com/l/?uddg=<percent-encoded target>&rut=…`).
fn clean_url(href: &str) -> Option<String> {
    let href = unescape(href);
    let href = href.trim();
    if let Some(at) = href.find("uddg=") {
        let rest = &href[at + "uddg=".len()..];
        let target = percent_decode(rest.split('&').next().unwrap_or(rest));
        return target.starts_with("http").then_some(target);
    }
    if let Some(rest) = href.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    href.starts_with("http").then(|| href.to_owned())
}

/// A result's text: its tags dropped, its entities decoded and its runs of
/// whitespace collapsed to one space, the way the page means it to be read.
fn text_of(html: &str) -> String {
    let mut without_tags = String::with_capacity(html.len());
    let mut inside_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => inside_tag = true,
            '>' => inside_tag = false,
            _ if !inside_tag => without_tags.push(ch),
            _ => {}
        }
    }
    let mut out = String::with_capacity(without_tags.len());
    let mut last_was_space = true;
    for ch in unescape(&without_tags).chars() {
        if ch.is_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else {
            out.push(ch);
            last_was_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Decode the entities a snippet or a link attribute carries.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        match entity(tail) {
            Some((decoded, consumed)) => {
                out.push(decoded);
                rest = &tail[consumed..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// One entity at the front of `tail`: the character and how many bytes it
/// took, or `None` when it is not one this parser knows.
fn entity(tail: &str) -> Option<(char, usize)> {
    let end = tail
        .char_indices()
        .skip(1)
        .take(11)
        .find(|(_, ch)| *ch == ';')
        .map(|(at, _)| at)?;
    let name = &tail[1..end];
    let code = match name {
        "amp" => Some(u32::from('&')),
        "lt" => Some(u32::from('<')),
        "gt" => Some(u32::from('>')),
        "quot" => Some(u32::from('"')),
        "apos" => Some(u32::from('\'')),
        "nbsp" => Some(u32::from(' ')),
        _ => {
            let digits = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X"));
            match digits {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => name.strip_prefix('#').and_then(|dec| dec.parse().ok()),
            }
        }
    }?;
    char::from_u32(code).map(|ch| (ch, end + 1))
}

/// Percent-decoding for the redirector's target. `+` stays as it is: it is a
/// real character in these URLs, and query spaces travel as `%20`.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = |byte: u8| (byte as char).to_digit(16);
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
