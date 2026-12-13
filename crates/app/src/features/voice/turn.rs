//! Streaming LLM transport for T7: send a core `Request` with ureq and feed
//! the response bytes into the incremental SSE parser in `gentle_core::llm`.
//! [`round`] adds the shared, compacted session history and the configured
//! system prompt; UI injection and TTS still live outside this module.

use std::fmt;
use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use gentle_core::llm::{
    ApiStyle, Config, LlmError, Message, Request, SseParser, StreamEvent, build_request,
};
use serde_json::Value;

const ERROR_SNIPPET_CHARS: usize = 512;
/// Cap for reading a non-2xx diagnostic body: a proxy error page can be a
/// huge HTML document, and the snippet is all we keep.
const ERROR_BODY_BYTES: u64 = 4 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const READ_CHUNK: usize = 8 * 1024;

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

fn collect(events: Vec<StreamEvent>, reply: &mut String, finished: &mut bool) {
    for event in events {
        match event {
            StreamEvent::TextDelta(text) => reply.push_str(&text),
            StreamEvent::Finish { .. } => *finished = true,
            StreamEvent::Reasoning(_) | StreamEvent::ToolCall { .. } => {}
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

/// One complete voice round: load the config, build a tool-free request from
/// the shared context plus the latest transcript, and stream the reply.
/// The caller supplies `session_text` (the active session file) so the loop
/// sees the same compacted history as the window.
pub fn round(
    session_text: &str,
    transcript: &str,
    config_path: &Path,
) -> Result<String, TurnError> {
    let config = Config::load(config_path).map_err(TurnError::Config)?;
    let provider = config.provider(None).map_err(TurnError::Config)?;
    let key = config.resolve_key(provider).map_err(TurnError::Config)?;
    let mut messages = context_messages(session_text);
    messages.push(Message::User(transcript.to_owned()));
    let request = build_request(
        provider,
        key.as_deref(),
        &messages,
        &provider.default_model,
        Some(config.system_prompt()),
        None,
        Some(gentle_core::llm::process_session_id()),
    );
    stream_text(&request, provider.api_style)
}

/// Perform one streaming request and collect the assistant's text reply.
///
/// Text comes only from `SseParser::ingest`; `SseParser::end` is never used to
/// invent a finish, so a connection that closes mid-answer is an error.
pub fn stream_text(request: &Request, style: ApiStyle) -> Result<String, TurnError> {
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
    let mut reply = String::new();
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

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use gentle_core::llm::{Message, ProviderConfig, build_request};

    use super::*;

    fn provider(style: ApiStyle) -> ProviderConfig {
        ProviderConfig {
            base_url: "http://127.0.0.1:1/v1".into(),
            api_style: style,
            api_key_env: String::new(),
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

    /// Serve one request, returning the URL and the bytes the client sent.
    fn serve(answer: Vec<u8>) -> (String, JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/v1/llm", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let (mut stream, _) = loop {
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
            stream.write_all(&answer).unwrap();
            sent
        });
        (url, server)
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
    fn round_returns_the_reply_with_system_first_and_no_tools() {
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
        assert!(json.get("tools").is_none(), "{json}");
        let messages = json["messages"].as_array().unwrap();
        let roles: Vec<_> = messages
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["system", "user", "user"]);
        assert_eq!(messages[0]["content"], "SYS");
        assert_eq!(messages[1]["content"], "before");
        assert_eq!(messages[2]["content"], "now");
        assert_eq!(json["model"], "test-model");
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
