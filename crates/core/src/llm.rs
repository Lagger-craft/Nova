//! Pure, network-free LLM client core ported from Ana's `config.py` and
//! `client.py`: strict TOML providers, key resolution (inline `api_key` or
//! `api_key_env`, which takes precedence), request builders for both wire
//! dialects and an incremental SSE parser.
//!
//! Transport and tool execution are deliberately absent: T7 owns them.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";
/// OpenCode's gateway rejects a request without it (HTTP 400
/// `MissingSessionID`), and the direct path has no agent session to borrow
/// the value from (a Pi agent tab sends its own).
const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";
const OPENCODE_HOST: &str = "opencode.ai";
const DEFAULT_SYSTEM_PROMPT: &str =
    "You are Nova, a personal assistant. Always respond in Spanish.";

/// `$XDG_CONFIG_HOME/nova/config.toml`, or `~/.config/nova/config.toml`.
pub fn default_config_path() -> PathBuf {
    default_config_path_with(|name| std::env::var_os(name).map(PathBuf::from))
}

fn default_config_path_with<F>(lookup: F) -> PathBuf
where
    F: Fn(&str) -> Option<PathBuf>,
{
    if let Some(dir) = lookup("XDG_CONFIG_HOME").filter(|dir| !dir.as_os_str().is_empty()) {
        return dir.join("nova").join("config.toml");
    }
    lookup("HOME")
        .unwrap_or_default()
        .join(".config")
        .join("nova")
        .join("config.toml")
}

/// Configuration errors: bad TOML, invalid provider definitions, missing keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmError {
    /// Invalid TOML, provider definition or provider event.
    Invalid(String),
    /// The configuration file does not exist.
    NotFound { path: PathBuf },
    /// The configuration file exists but cannot be read as UTF-8 text.
    Unreadable { path: PathBuf, detail: String },
    /// The configuration file was read but rejected by [`Config::parse`].
    Parse { path: PathBuf, detail: String },
}

impl LlmError {
    fn new(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => f.write_str(message),
            Self::NotFound { path } => write!(f, "config file not found: {}", path.display()),
            Self::Unreadable { path, detail } => {
                write!(f, "cannot read config file {}: {detail}", path.display())
            }
            Self::Parse { path, detail } => {
                write!(f, "invalid config file {}: {detail}", path.display())
            }
        }
    }
}

impl std::error::Error for LlmError {}

/// Wire dialect of a provider. Only these two are supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ApiStyle {
    #[serde(rename = "chat")]
    Chat,
    #[serde(rename = "anthropic")]
    Anthropic,
}

/// One `[providers.<name>]` table. The key comes from `api_key_env` when set,
/// otherwise from the inline `api_key` (any characters except quotes and
/// newlines); `Debug` redacts it.
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderConfig {
    pub base_url: String,
    pub api_style: ApiStyle,
    pub api_key_env: String,
    /// Inline secret from `[providers.<name>] api_key`, used only when
    /// `api_key_env` is empty.
    pub api_key: Option<String>,
    pub default_model: String,
    /// Extra request headers from `[providers.<name>.headers]`, in name order.
    /// Sent after the dialect's own headers, so a repeated name replaces the
    /// one Nova would send (see [`build_request`]).
    pub headers: BTreeMap<String, String>,
}

/// Renders a secret field without ever exposing its value.
struct Redacted<'a>(Option<&'a str>);

impl fmt::Debug for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(_) => f.write_str("Some(REDACTED)"),
            None => f.write_str("None"),
        }
    }
}

impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("base_url", &self.base_url)
            .field("api_style", &self.api_style)
            .field("api_key_env", &self.api_key_env)
            .field("api_key", &Redacted(self.api_key.as_deref()))
            .field("default_model", &self.default_model)
            .field("headers", &self.headers)
            .finish()
    }
}

/// Optional `[tts]` section of `~/.config/nova/config.toml` (ElevenLabs TTS).
/// Values may contain any character except quotes and newlines; unknown
/// fields are ignored so unrelated sections never break TTS resolution.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
pub struct TtsConfig {
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

impl fmt::Debug for TtsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TtsConfig")
            .field("api_key", &Redacted(self.api_key.as_deref()))
            .field("voice", &self.voice)
            .field("model", &self.model)
            .finish()
    }
}

impl TtsConfig {
    /// Parse the optional `[tts]` section from a config document. Unknown
    /// fields and other top-level sections are ignored; any error yields
    /// `None` so the caller keeps its fallback.
    pub fn parse(input: &str) -> Option<Self> {
        #[derive(Deserialize)]
        struct RawTtsFile {
            #[serde(default)]
            tts: Option<TtsConfig>,
        }
        toml::from_str::<RawTtsFile>(input).ok()?.tts
    }

    /// Read the `[tts]` section from `path`; a missing or invalid file yields
    /// `None` rather than an error.
    pub fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        Self::parse(&text)
    }
}

/// Parsed and validated Ana config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub default_provider: String,
    pub fallback_provider: Option<String>,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub system_prompt: Option<String>,
    /// Optional `[tts]` section kept by the same document.
    pub tts: Option<TtsConfig>,
}

// `deny_unknown_fields` is the Rust counterpart of config.py's explicit
// known-key sets: a typo is an error, never a silently ignored setting.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    default_provider: String,
    #[serde(default)]
    fallback_provider: Option<String>,
    #[serde(default)]
    providers: BTreeMap<String, RawProvider>,
    #[serde(default)]
    system_prompt: Option<String>,
    #[serde(default)]
    tts: Option<TtsConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProvider {
    #[serde(default)]
    base_url: String,
    #[serde(default = "default_api_style")]
    api_style: ApiStyle,
    #[serde(default)]
    api_key_env: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    default_model: String,
    /// `[providers.<name>.headers]`: routing or vendor headers the provider
    /// needs and Nova cannot know. Never holds a secret.
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

fn default_api_style() -> ApiStyle {
    ApiStyle::Chat
}

fn known_providers(providers: &BTreeMap<String, ProviderConfig>) -> String {
    if providers.is_empty() {
        "(none)".into()
    } else {
        providers.keys().cloned().collect::<Vec<_>>().join(", ")
    }
}

impl Config {
    /// Read a TOML file and validate it with [`Self::parse`].
    pub fn load(path: &Path) -> Result<Self, LlmError> {
        let text = std::fs::read_to_string(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => LlmError::NotFound {
                path: path.to_path_buf(),
            },
            _ => LlmError::Unreadable {
                path: path.to_path_buf(),
                detail: error.to_string(),
            },
        })?;
        Self::parse(&text).map_err(|error| LlmError::Parse {
            path: path.to_path_buf(),
            detail: error.to_string(),
        })
    }

    /// The configured system prompt, or the minimal Nova placeholder.
    pub fn system_prompt(&self) -> &str {
        self.system_prompt
            .as_deref()
            .unwrap_or(DEFAULT_SYSTEM_PROMPT)
    }

    /// Parse a TOML document, rejecting unknown keys and wrong types.
    pub fn parse(input: &str) -> Result<Self, LlmError> {
        let raw: RawConfig = toml::from_str(input)
            .map_err(|e| LlmError::new(format!("invalid config TOML: {e}")))?;
        let mut providers = BTreeMap::new();
        for (name, provider) in raw.providers {
            if provider.base_url.is_empty() {
                return Err(LlmError::new(format!(
                    "provider '{name}': base_url is required"
                )));
            }
            if provider
                .headers
                .keys()
                .any(|header| header.trim().is_empty())
            {
                return Err(LlmError::new(format!(
                    "provider '{name}': header name cannot be empty"
                )));
            }
            providers.insert(
                name,
                ProviderConfig {
                    base_url: provider.base_url,
                    api_style: provider.api_style,
                    api_key_env: provider.api_key_env,
                    api_key: provider.api_key.filter(|key| !key.trim().is_empty()),
                    default_model: provider.default_model,
                    headers: provider.headers,
                },
            );
        }
        if !providers.contains_key(&raw.default_provider) {
            return Err(LlmError::new(format!(
                "provider '{}' is not defined in the config (known: {})",
                raw.default_provider,
                known_providers(&providers)
            )));
        }
        if let Some(fallback) = raw.fallback_provider.as_deref()
            && !providers.contains_key(fallback)
        {
            return Err(LlmError::new(format!(
                "provider '{fallback}' is not defined in the config (known: {})",
                known_providers(&providers)
            )));
        }
        Ok(Self {
            default_provider: raw.default_provider,
            fallback_provider: raw.fallback_provider,
            providers,
            system_prompt: raw.system_prompt,
            tts: raw.tts,
        })
    }

    /// Named provider, or the default when `name` is `None`.
    pub fn provider(&self, name: Option<&str>) -> Result<&ProviderConfig, LlmError> {
        let key = name.unwrap_or(&self.default_provider);
        self.providers.get(key).ok_or_else(|| {
            LlmError::new(format!(
                "provider '{key}' is not defined in the config (known: {})",
                known_providers(&self.providers)
            ))
        })
    }

    /// Resolve the API key from the process environment at call time, or the
    /// provider's inline `api_key` when no variable is named. `api_key_env`
    /// takes precedence when both are configured.
    pub fn resolve_key(&self, provider: &ProviderConfig) -> Result<Option<String>, LlmError> {
        self.resolve_key_with(provider, |name| std::env::var(name).ok())
    }

    /// Same semantics as [`Self::resolve_key`] with an injected lookup,
    /// so callers and tests can control the environment without mutating it.
    pub fn resolve_key_with<F>(
        &self,
        provider: &ProviderConfig,
        lookup: F,
    ) -> Result<Option<String>, LlmError>
    where
        F: Fn(&str) -> Option<String>,
    {
        if !provider.api_key_env.is_empty() {
            let value = lookup(&provider.api_key_env).filter(|value| !value.is_empty());
            return value.map(Some).ok_or_else(|| {
                let name = self
                    .providers
                    .iter()
                    .find(|(_, configured)| *configured == provider)
                    .map(|(name, _)| name.as_str())
                    .unwrap_or("unknown");
                LlmError::new(format!(
                    "provider '{}': environment variable {} is not set. Export it, then try again.",
                    name, provider.api_key_env
                ))
            });
        }
        Ok(provider
            .api_key
            .clone()
            .filter(|key| !key.trim().is_empty()))
    }
}

/// One history entry. Assistant tool calls and tool results are enough for
/// later rounds to compose; executing the tools belongs to T7.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<ToolCall>,
    },
    ToolResult {
        tool_call_id: String,
        content: String,
    },
}

/// A normalized tool call shared by requests and stream events.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// A ready-to-send request: no HTTP client is involved.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

fn chat_message(message: &Message) -> Value {
    match message {
        Message::User(text) => json!({ "role": "user", "content": text }),
        Message::Assistant { text, tool_calls } if tool_calls.is_empty() => {
            json!({ "role": "assistant", "content": text })
        }
        Message::Assistant { text, tool_calls } => {
            let calls: Vec<Value> = tool_calls
                .iter()
                .map(|call| {
                    let arguments =
                        serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".into());
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": { "name": call.name, "arguments": arguments },
                    })
                })
                .collect();
            let content = if text.is_empty() {
                Value::Null
            } else {
                Value::String(text.clone())
            };
            json!({ "role": "assistant", "content": content, "tool_calls": calls })
        }
        Message::ToolResult {
            tool_call_id,
            content,
        } => json!({
            "role": "tool",
            "tool_call_id": tool_call_id,
            "content": content,
        }),
    }
}

fn anthropic_message(message: &Message) -> Value {
    match message {
        Message::User(text) => json!({ "role": "user", "content": text }),
        Message::Assistant { text, tool_calls } if tool_calls.is_empty() => {
            json!({ "role": "assistant", "content": text })
        }
        Message::Assistant { text, tool_calls } => {
            let mut blocks = Vec::new();
            if !text.is_empty() {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            for call in tool_calls {
                blocks.push(json!({
                    "type": "tool_use",
                    "id": call.id,
                    "name": call.name,
                    "input": call.arguments,
                }));
            }
            json!({ "role": "assistant", "content": blocks })
        }
        Message::ToolResult {
            tool_call_id,
            content,
        } => json!({
            "role": "user",
            "content": [{
                "type": "tool_result",
                "tool_use_id": tool_call_id,
                "content": content,
            }],
        }),
    }
}

fn auth_headers(api_key: Option<&str>, anthropic: bool) -> Vec<(String, String)> {
    let mut headers = vec![("Content-Type".into(), "application/json".into())];
    if let Some(key) = api_key {
        if anthropic {
            headers.push(("x-api-key".into(), key.into()));
            headers.push(("anthropic-version".into(), DEFAULT_ANTHROPIC_VERSION.into()));
        } else {
            headers.push(("Authorization".into(), format!("Bearer {key}")));
        }
    }
    headers
}

/// Append the provider's own `[providers.<name>.headers]` after the dialect's.
/// A name Nova already sends is overridden in place, so exactly one value of
/// each name reaches the provider and the user's value is the one that lands.
fn with_configured_headers(
    mut headers: Vec<(String, String)>,
    configured: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    for (name, value) in configured {
        match headers
            .iter_mut()
            .find(|(existing, _)| existing.eq_ignore_ascii_case(name))
        {
            Some((_, existing_value)) => *existing_value = value.clone(),
            None => headers.push((name.clone(), value.clone())),
        }
    }
    headers
}

/// A per-process identity for the direct (non-agent-tab) LLM path.
///
/// Generated once and reused for the whole process: providers that route by
/// session need a value that stays the same across rounds but differs from
/// another Nova's. It is never persisted and never derived from the machine.
pub fn process_session_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        use std::hash::{BuildHasher, Hash, Hasher};
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        std::process::id().hash(&mut hasher);
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default()
            .hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    })
}

/// The host of a base URL, lower-cased: no scheme, user info, port or path.
fn url_host(url: &str) -> Option<String> {
    let authority = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = authority.split(['/', '?', '#']).next().unwrap_or(authority);
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match host_port.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next().unwrap_or(bracketed),
        None => host_port.split(':').next().unwrap_or(host_port),
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Whether `base_url` points at OpenCode's own gateway. A self-hosted proxy
/// that happens to speak the same protocol is not touched.
fn is_opencode_host(base_url: &str) -> bool {
    url_host(base_url)
        .is_some_and(|host| host == OPENCODE_HOST || host.ends_with(&format!(".{OPENCODE_HOST}")))
}

/// The session header OpenCode requires, unless the provider configures its
/// own value for it.
fn session_headers(provider: &ProviderConfig, session: Option<&str>) -> Vec<(String, String)> {
    let Some(session) = session.map(str::trim).filter(|id| !id.is_empty()) else {
        return Vec::new();
    };
    if !is_opencode_host(&provider.base_url)
        || provider
            .headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case(OPENCODE_SESSION_HEADER))
    {
        return Vec::new();
    }
    vec![(OPENCODE_SESSION_HEADER.into(), format!("nova-{session}"))]
}

/// Build the endpoint, headers and JSON body for one provider dialect.
///
/// The provider's configured `headers` come last, so they can override the
/// dialect's own (an `x-api-key` of your own, a different `anthropic-version`);
/// with none configured the request is exactly what Nova always sent.
///
/// `session` is the caller's per-process identity ([`process_session_id`]).
/// On an OpenCode host and with no `x-opencode-session` configured it is sent
/// as `nova-<session>`, because that gateway refuses a request without one;
/// every other host, and every caller that passes `None`, gets nothing extra.
pub fn build_request(
    provider: &ProviderConfig,
    api_key: Option<&str>,
    messages: &[Message],
    model: &str,
    system: Option<&str>,
    tools: Option<&[Value]>,
    session: Option<&str>,
) -> Request {
    let base = provider.base_url.trim_end_matches('/');
    let anthropic = provider.api_style == ApiStyle::Anthropic;
    let serialized: Vec<Value> = messages
        .iter()
        .map(|message| {
            if anthropic {
                anthropic_message(message)
            } else {
                chat_message(message)
            }
        })
        .collect();
    let mut body = json!({ "model": model, "messages": serialized, "stream": true });
    if let Some(system) = system.filter(|text| !text.is_empty()) {
        if anthropic {
            body["system"] = json!(system);
        } else {
            body["messages"]
                .as_array_mut()
                .expect("messages is an array")
                .insert(0, json!({ "role": "system", "content": system }));
        }
    }
    if let Some(tools) = tools.filter(|specs| !specs.is_empty()) {
        body["tools"] = json!(tools);
    }
    let mut headers = with_configured_headers(auth_headers(api_key, anthropic), &provider.headers);
    headers.extend(session_headers(provider, session));
    Request {
        method: "POST",
        url: if anthropic {
            format!("{base}/messages")
        } else {
            format!("{base}/chat/completions")
        },
        headers,
        body,
    }
}

/// Normalized stream event for both dialects.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    TextDelta(String),
    Reasoning(String),
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    Finish {
        finish_reason: String,
    },
}

#[derive(Debug, Default)]
struct PendingCall {
    id: String,
    name: String,
    args: String,
}

/// ana/client.py's argument fallback: keep malformed fragments inspectable
/// instead of failing the whole stream.
fn parse_tool_args(raw: &str) -> Value {
    match serde_json::from_str::<Value>(if raw.is_empty() { "{}" } else { raw }) {
        Ok(value) if value.is_object() => value,
        Ok(value) => json!({ "__value__": value }),
        Err(_) => json!({ "__raw__": raw }),
    }
}

fn tool_event(slot: PendingCall) -> StreamEvent {
    StreamEvent::ToolCall {
        id: if slot.id.is_empty() {
            "0".into()
        } else {
            slot.id
        },
        name: slot.name,
        arguments: parse_tool_args(&slot.args),
    }
}

fn event_index(event: &Value) -> usize {
    event.get("index").and_then(Value::as_u64).unwrap_or(0) as usize
}

/// Incremental SSE parser: feed arbitrary chunks, collect whole events.
#[derive(Debug)]
pub struct SseParser {
    style: ApiStyle,
    buffer: String,
    calls: BTreeMap<usize, PendingCall>,
    finish_reason: Option<String>,
    closed: bool,
}

impl SseParser {
    pub fn new(style: ApiStyle) -> Self {
        Self {
            style,
            buffer: String::new(),
            calls: BTreeMap::new(),
            finish_reason: None,
            closed: false,
        }
    }

    pub fn ingest(&mut self, chunk: &str) -> Result<Vec<StreamEvent>, LlmError> {
        self.buffer.push_str(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.buffer.find('\n') {
            let line: String = self.buffer.drain(..=end).collect();
            self.consume_line(line.trim(), &mut events)?;
        }
        Ok(events)
    }

    /// Flush a trailing unterminated line and finalize the stream.
    pub fn end(&mut self) -> Result<Vec<StreamEvent>, LlmError> {
        let mut events = Vec::new();
        let tail = self.buffer.trim().to_owned();
        self.buffer.clear();
        if !tail.is_empty() {
            self.consume_line(&tail, &mut events)?;
        }
        self.close(&mut events);
        Ok(events)
    }

    fn consume_line(&mut self, line: &str, events: &mut Vec<StreamEvent>) -> Result<(), LlmError> {
        if line.is_empty()
            || line.starts_with(':')
            || line.starts_with("event:")
            || line.starts_with("id:")
        {
            return Ok(());
        }
        let Some(payload) = line.strip_prefix("data:") else {
            return Ok(());
        };
        let payload = payload.trim();
        if payload.is_empty() || self.closed {
            return Ok(());
        }
        if payload == "[DONE]" {
            self.close(events);
            return Ok(());
        }
        let event: Value = serde_json::from_str(payload)
            .map_err(|e| LlmError::new(format!("malformed SSE chunk from provider: {e}")))?;
        if let Some(error) = event.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
                .unwrap_or_default();
            return Err(LlmError::new(if message.is_empty() {
                format!("provider error: {event}")
            } else {
                format!("provider error: {message}")
            }));
        }
        match self.style {
            ApiStyle::Chat => self.chat_event(&event, events),
            ApiStyle::Anthropic => self.anthropic_event(&event, events),
        }
        Ok(())
    }

    fn chat_event(&mut self, event: &Value, events: &mut Vec<StreamEvent>) {
        let Some(choice) = event
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return;
        };
        let delta = choice.get("delta");
        let reasoning = delta
            .and_then(|d| d.get("reasoning").or_else(|| d.get("reasoning_content")))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        if let Some(text) = reasoning {
            events.push(StreamEvent::Reasoning(text.into()));
        }
        let text = delta
            .and_then(|d| d.get("content"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        if let Some(text) = text {
            events.push(StreamEvent::TextDelta(text.into()));
        }
        if let Some(calls) = delta
            .and_then(|d| d.get("tool_calls"))
            .and_then(Value::as_array)
        {
            for call in calls {
                let slot = self.calls.entry(event_index(call)).or_default();
                if let Some(id) = call
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                {
                    slot.id = id.into();
                }
                if let Some(function) = call.get("function") {
                    if let Some(name) = function
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                    {
                        slot.name = name.into();
                    }
                    if let Some(args) = function.get("arguments").and_then(Value::as_str) {
                        slot.args.push_str(args);
                    }
                }
            }
        }
        if let Some(reason) = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
        {
            self.finish_reason = Some(reason.into());
        }
    }

    fn anthropic_event(&mut self, event: &Value, events: &mut Vec<StreamEvent>) {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "content_block_start" => {
                let block = event.get("content_block");
                if block.and_then(|b| b.get("type")).and_then(Value::as_str) == Some("tool_use") {
                    let slot = self.calls.entry(event_index(event)).or_default();
                    slot.id = block
                        .and_then(|b| b.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .into();
                    slot.name = block
                        .and_then(|b| b.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .into();
                }
            }
            "content_block_delta" => {
                let delta = event.get("delta");
                let delta_kind = delta
                    .and_then(|d| d.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match delta_kind {
                    "thinking_delta" => {
                        let thinking = delta
                            .and_then(|d| d.get("thinking"))
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty());
                        if let Some(text) = thinking {
                            events.push(StreamEvent::Reasoning(text.into()));
                        }
                    }
                    "text_delta" => {
                        let text = delta
                            .and_then(|d| d.get("text"))
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty());
                        if let Some(text) = text {
                            events.push(StreamEvent::TextDelta(text.into()));
                        }
                    }
                    "input_json_delta" => {
                        let part = delta
                            .and_then(|d| d.get("partial_json"))
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty());
                        if let Some(part) = part
                            && let Some(slot) = self.calls.get_mut(&event_index(event))
                        {
                            slot.args.push_str(part);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(slot) = self.calls.remove(&event_index(event)) {
                    events.push(tool_event(slot));
                }
            }
            // Anthropic ends with `message_stop` instead of `[DONE]`.
            // Normalize it to the same terminal Finish as the chat dialect.
            "message_stop" => self.close(events),
            "message_delta" => {
                let reason = event
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                    .filter(|reason| !reason.is_empty());
                if let Some(reason) = reason {
                    self.finish_reason = Some(reason.into());
                }
            }
            _ => {}
        }
    }

    fn close(&mut self, events: &mut Vec<StreamEvent>) {
        if self.closed {
            return;
        }
        self.closed = true;
        for (_, slot) in std::mem::take(&mut self.calls) {
            events.push(tool_event(slot));
        }
        let default = if self.style == ApiStyle::Chat {
            "stop"
        } else {
            "end_turn"
        };
        events.push(StreamEvent::Finish {
            finish_reason: self.finish_reason.take().unwrap_or_else(|| default.into()),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"
default_provider = "local"
system_prompt = "You are Ana."

[providers.local]
base_url = "http://127.0.0.1:11434/v1"
api_style = "chat"
api_key_env = ""
default_model = "qwen3:8b"

[providers.cloud]
base_url = "https://api.anthropic.com/v1/"
api_style = "anthropic"
api_key_env = "ANTHROPIC_API_KEY"
default_model = "claude"
"#;

    const HEADERS: &str = r#"
default_provider = "oc"

[providers.oc]
base_url = "https://opencode.ai/zen/go/v1"
api_key_env = "OPENCODE_API_KEY"
default_model = "mimo"

[providers.oc.headers]
"x-opencode-session" = "nova-test"
"HTTP-Referer" = "https://nova.example"
"#;

    fn parsed() -> Config {
        Config::parse(TEXT).expect("valid config")
    }

    fn error(input: &str) -> String {
        Config::parse(input)
            .expect_err("must reject invalid config")
            .to_string()
    }

    fn local() -> ProviderConfig {
        parsed().provider(Some("local")).unwrap().clone()
    }

    fn cloud() -> ProviderConfig {
        parsed().provider(Some("cloud")).unwrap().clone()
    }

    fn data(value: Value) -> String {
        format!("data: {value}\n\n")
    }

    fn feed<S: AsRef<str>>(style: ApiStyle, chunks: &[S]) -> Vec<StreamEvent> {
        let mut parser = SseParser::new(style);
        let mut events = Vec::new();
        for chunk in chunks {
            events.extend(parser.ingest(chunk.as_ref()).expect("valid SSE chunk"));
        }
        events.extend(parser.end().expect("valid SSE end"));
        events
    }

    #[test]
    fn valid_config_keeps_providers_prompt_and_default() {
        let cfg = parsed();
        assert_eq!(cfg.default_provider, "local");
        assert_eq!(cfg.system_prompt.as_deref(), Some("You are Ana."));
        assert_eq!(cfg.providers.len(), 2);
        assert_eq!(cfg.provider(None).unwrap().default_model, "qwen3:8b");
        let cloud = cfg.provider(Some("cloud")).unwrap();
        assert_eq!(cloud.api_style, ApiStyle::Anthropic);
        assert_eq!(cloud.api_key_env, "ANTHROPIC_API_KEY");
    }

    #[test]
    fn minimal_config_defaults_are_lenient() {
        let cfg = Config::parse(
            "default_provider = \"x\"\n[providers.x]\nbase_url = \"http://localhost\"\n",
        )
        .unwrap();
        assert_eq!(cfg.system_prompt, None);
        let p = cfg.provider(None).unwrap();
        assert_eq!(p.api_style, ApiStyle::Chat);
        assert_eq!(p.api_key_env, "");
        assert_eq!(p.default_model, "");
    }

    #[test]
    fn unknown_top_level_and_provider_keys_are_rejected() {
        assert!(error(&format!("surprise = 1\n{TEXT}")).contains("unknown field"));
        let extra = TEXT.replace(
            "default_model = \"qwen3:8b\"",
            "default_model = \"qwen3:8b\"\nsurprise = 1",
        );
        assert!(error(&extra).contains("unknown field"));
    }

    #[test]
    fn wrong_types_are_rejected() {
        let bad = [
            TEXT.replace("default_provider = \"local\"", "default_provider = 7"),
            TEXT.replace("system_prompt = \"You are Ana.\"", "system_prompt = 4"),
            TEXT.replace(
                "base_url = \"http://127.0.0.1:11434/v1\"",
                "base_url = [1, 2]",
            ),
            TEXT.replace("api_key_env = \"\"", "api_key_env = false"),
            TEXT.replace(
                "default_model = \"qwen3:8b\"",
                "default_model = \"qwen3:8b\"\nheaders = 3",
            ),
            TEXT.replace(
                "default_model = \"qwen3:8b\"",
                "default_model = \"qwen3:8b\"\nheaders = { x = 1 }",
            ),
            TEXT.replace("[providers.local]", "providers = 3\n[providers.local]"),
        ];
        for input in bad {
            assert!(Config::parse(&input).is_err(), "accepted: {input}");
        }
    }

    #[test]
    fn api_style_must_be_exactly_chat_or_anthropic() {
        for style in ["Chat", "claude", "openai", "1"] {
            let input = TEXT.replace("api_style = \"chat\"", &format!("api_style = \"{style}\""));
            assert!(Config::parse(&input).is_err(), "accepted api_style {style}");
        }
    }

    #[test]
    fn provider_headers_are_parsed_per_provider() {
        let cfg = Config::parse(HEADERS).expect("valid config with headers");
        let headers = &cfg.provider(None).unwrap().headers;
        assert_eq!(
            headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("HTTP-Referer", "https://nova.example"),
                ("x-opencode-session", "nova-test"),
            ]
        );
        // A provider without a headers table keeps the empty default.
        let plain = Config::parse(TEXT).unwrap();
        assert!(plain.provider(Some("local")).unwrap().headers.is_empty());
        assert!(plain.provider(Some("cloud")).unwrap().headers.is_empty());
    }

    #[test]
    fn empty_header_names_are_rejected() {
        for name in ["\"\"", "\"  \""] {
            let input = format!(
                "default_provider = \"x\"\n[providers.x]\nbase_url = \"http://localhost\"\n\n[providers.x.headers]\n{name} = \"v\"\n"
            );
            let message = error(&input);
            assert!(
                message.contains("provider 'x': header name cannot be empty"),
                "{message}"
            );
        }
    }

    #[test]
    fn empty_base_url_is_rejected() {
        let input = TEXT.replace(
            "base_url = \"http://127.0.0.1:11434/v1\"",
            "base_url = \"\"",
        );
        assert!(error(&input).contains("base_url is required"));
    }

    #[test]
    fn default_provider_must_resolve_to_a_defined_provider() {
        let input = TEXT.replace(
            "default_provider = \"local\"",
            "default_provider = \"gone\"",
        );
        let message = error(&input);
        assert!(
            message.contains("provider 'gone' is not defined in the config (known: cloud, local)"),
            "{message}"
        );
        assert!(parsed().provider(Some("gone")).is_err());
    }

    #[test]
    fn fallback_provider_is_accepted_when_it_is_defined_and_loaded_from_a_file() {
        let input = format!("fallback_provider = \"cloud\"\n{TEXT}");
        let cfg = Config::parse(&input).expect("valid config with fallback");
        assert_eq!(cfg.fallback_provider.as_deref(), Some("cloud"));
        let dir = TestDir::new("fallback");
        let path = dir.write("config.toml", &input);
        let loaded = Config::load(&path).expect("loaded fallback config");
        assert_eq!(loaded.default_provider, "local");
        assert_eq!(loaded.fallback_provider.as_deref(), Some("cloud"));
    }

    #[test]
    fn fallback_provider_must_resolve_to_a_defined_provider() {
        let input = format!("fallback_provider = \"gone\"\n{TEXT}");
        let message = error(&input);
        assert!(
            message.contains("provider 'gone' is not defined in the config (known: cloud, local)"),
            "{message}"
        );
        let same = Config::parse(&format!("fallback_provider = \"local\"\n{TEXT}"))
            .expect("a fallback equal to the default is allowed");
        assert_eq!(same.fallback_provider.as_deref(), Some("local"));
    }

    #[test]
    fn empty_api_key_env_means_no_key_and_no_lookup() {
        let cfg = parsed();
        let p = cfg.provider(None).unwrap();
        assert_eq!(
            cfg.resolve_key_with(p, |_| panic!("empty api_key_env must not be looked up")),
            Ok(None)
        );
    }

    #[test]
    fn missing_or_empty_environment_value_is_an_error() {
        let cfg = parsed();
        let p = cfg.provider(Some("cloud")).unwrap();
        let absent = cfg.resolve_key_with(p, |_| None).unwrap_err().to_string();
        assert_eq!(
            absent,
            "provider 'cloud': environment variable ANTHROPIC_API_KEY is not set. Export it, then try again."
        );
        let empty = cfg
            .resolve_key_with(p, |name| {
                assert_eq!(name, "ANTHROPIC_API_KEY");
                Some(String::new())
            })
            .unwrap_err()
            .to_string();
        assert!(empty.contains("ANTHROPIC_API_KEY is not set"), "{empty}");
    }

    #[test]
    fn present_environment_value_is_read_at_resolve_time() {
        let cfg = parsed();
        let p = cfg.provider(Some("cloud")).unwrap();
        assert_eq!(
            cfg.resolve_key_with(p, |_| Some("first".into()))
                .unwrap()
                .as_deref(),
            Some("first")
        );
        assert_eq!(
            cfg.resolve_key_with(p, |_| Some("second".into()))
                .unwrap()
                .as_deref(),
            Some("second")
        );
    }

    const INLINE: &str = r#"
default_provider = "inline"

[providers.inline]
base_url = "https://api.example.test/v1"
api_style = "chat"
api_key = "sk-inline-secret-123"
default_model = "m"
"#;

    #[test]
    fn inline_api_key_is_parsed_and_resolved_without_environment() {
        let cfg = Config::parse(INLINE).expect("valid config with inline key");
        let p = cfg.provider(None).unwrap();
        assert_eq!(p.api_key.as_deref(), Some("sk-inline-secret-123"));
        assert_eq!(
            cfg.resolve_key_with(p, |_| panic!("inline key must not consult the environment")),
            Ok(Some("sk-inline-secret-123".into()))
        );
    }

    #[test]
    fn api_key_env_takes_precedence_over_an_inline_key() {
        let input = INLINE.replace(
            "api_key = \"sk-inline-secret-123\"",
            "api_key = \"sk-inline-secret-123\"\napi_key_env = \"CLOUD_SECRET_KEY\"",
        );
        let cfg = Config::parse(&input).expect("valid config with both key sources");
        let p = cfg.provider(None).unwrap();
        assert_eq!(
            cfg.resolve_key_with(p, |name| {
                assert_eq!(name, "CLOUD_SECRET_KEY");
                Some("sk-from-env".into())
            }),
            Ok(Some("sk-from-env".into()))
        );
        // Precedence means the environment variable is authoritative: when it
        // is missing the resolution fails instead of silently using the file.
        let err = cfg.resolve_key_with(p, |_| None).unwrap_err().to_string();
        assert!(err.contains("CLOUD_SECRET_KEY is not set"), "{err}");
        assert!(!err.contains("sk-inline-secret-123"), "{err}");
    }

    #[test]
    fn blank_inline_api_key_means_no_key() {
        let input = INLINE.replace("sk-inline-secret-123", "");
        let cfg = Config::parse(&input).expect("valid config with blank key");
        let p = cfg.provider(None).unwrap();
        assert_eq!(p.api_key, None);
        assert_eq!(cfg.resolve_key_with(p, |_| None), Ok(None));
    }

    #[test]
    fn inline_key_never_reaches_debug_output() {
        const SECRET: &str = "sk-inline-secret-123";
        let cfg = Config::parse(INLINE).expect("valid config with inline key");
        let provider = format!("{:?}", cfg.provider(None).unwrap());
        let config = format!("{cfg:?}");
        for rendered in [&provider, &config] {
            assert!(!rendered.contains(SECRET), "{rendered}");
            assert!(rendered.contains("Some(REDACTED)"), "{rendered}");
        }
    }

    #[test]
    fn tts_section_is_parsed_with_unknown_fields_ignored() {
        let input = format!(
            "{TEXT}\n[tts]\napi_key = \"elv-secret\"\nvoice = \"voice-1\"\nmodel = \"model-1\"\nsurprise = 1\n"
        );
        let cfg = Config::parse(&input).expect("config with [tts]");
        let tts = cfg.tts.expect("[tts] section");
        assert_eq!(tts.api_key.as_deref(), Some("elv-secret"));
        assert_eq!(tts.voice.as_deref(), Some("voice-1"));
        assert_eq!(tts.model.as_deref(), Some("model-1"));
        assert_eq!(parsed().tts, None);

        let rendered = format!("{tts:?}");
        assert!(!rendered.contains("elv-secret"), "{rendered}");
        assert!(rendered.contains("Some(REDACTED)"), "{rendered}");
    }

    #[test]
    fn tts_config_reads_a_file_and_is_lenient_when_it_cannot() {
        let dir = TestDir::new("tts");
        let path = dir.write(
            "config.toml",
            "[tts]\napi_key = \"elv-key\"\nvoice = \"v\"\n\nsurprise = 1\n",
        );
        let tts = TtsConfig::load(&path).expect("tts section");
        assert_eq!(tts.api_key.as_deref(), Some("elv-key"));
        assert_eq!(tts.voice.as_deref(), Some("v"));
        assert_eq!(tts.model, None);

        assert_eq!(TtsConfig::load(&dir.0.join("absent.toml")), None);
        let invalid = dir.write("invalid.toml", "not toml = [");
        assert_eq!(TtsConfig::load(&invalid), None);
        let no_section = dir.write("providers.toml", TEXT);
        assert_eq!(TtsConfig::load(&no_section), None);
        let wrong_type = dir.write("wrong.toml", "[tts]\napi_key = 4\n");
        assert_eq!(TtsConfig::load(&wrong_type), None);
    }

    #[test]
    fn resolve_key_reads_the_process_environment() {
        let p = ProviderConfig {
            base_url: "http://localhost".into(),
            api_style: ApiStyle::Chat,
            api_key_env: "NOVA_T3_TEST_ABSENT_API_KEY_9F42".into(),
            api_key: None,
            default_model: "m".into(),
            headers: BTreeMap::new(),
        };
        let err = parsed().resolve_key(&p).unwrap_err().to_string();
        assert!(err.contains("NOVA_T3_TEST_ABSENT_API_KEY_9F42"), "{err}");
    }

    fn provider_with(base_url: &str, style: ApiStyle, headers: &[(&str, &str)]) -> ProviderConfig {
        ProviderConfig {
            base_url: base_url.into(),
            api_style: style,
            api_key_env: String::new(),
            api_key: None,
            default_model: "m".into(),
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn configured_headers_are_sent_after_the_dialect_headers() {
        let provider = provider_with(
            "https://api.example.test/v1",
            ApiStyle::Chat,
            &[
                ("HTTP-Referer", "https://nova.example"),
                ("X-Title", "Nova"),
            ],
        );
        let request = build_request(
            &provider,
            Some("sk-test"),
            &[Message::User("hi".into())],
            "m",
            None,
            None,
            None,
        );
        assert_eq!(
            request.headers,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("Authorization".into(), "Bearer sk-test".into()),
                ("HTTP-Referer".into(), "https://nova.example".into()),
                ("X-Title".into(), "Nova".into()),
            ]
        );
        assert_eq!(request.url, "https://api.example.test/v1/chat/completions");
    }

    #[test]
    fn a_configured_header_overrides_the_one_nova_would_send() {
        let provider = provider_with(
            "https://api.anthropic.com/v1",
            ApiStyle::Anthropic,
            &[
                ("x-api-key", "own-key"),
                ("anthropic-version", "2024-01-01"),
            ],
        );
        let request = build_request(
            &provider,
            Some("sk-ant"),
            &[Message::User("hola".into())],
            "claude",
            None,
            None,
            None,
        );
        assert_eq!(
            request.headers,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("x-api-key".into(), "own-key".into()),
                ("anthropic-version".into(), "2024-01-01".into()),
            ]
        );
    }

    fn chat_headers(provider: &ProviderConfig, session: Option<&str>) -> Vec<(String, String)> {
        build_request(
            provider,
            None,
            &[Message::User("hi".into())],
            "m",
            None,
            None,
            session,
        )
        .headers
    }

    #[test]
    fn opencode_hosts_get_one_stable_session_header() {
        let provider = provider_with("https://opencode.ai/zen/go/v1", ApiStyle::Chat, &[]);
        let first = chat_headers(&provider, Some("abc123"));
        let second = chat_headers(&provider, Some("abc123"));
        assert_eq!(
            first, second,
            "the same session id must build the same request"
        );
        assert_eq!(
            first,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("x-opencode-session".into(), "nova-abc123".into()),
            ]
        );
        // The host is matched, not the base path: a port and an upper-case
        // host are still that provider.
        for base_url in [
            "https://api.opencode.ai/v1",
            "https://OpenCode.AI/v1",
            "http://opencode.ai:8080/v1",
        ] {
            let provider = provider_with(base_url, ApiStyle::Chat, &[]);
            assert!(
                chat_headers(&provider, Some("abc123"))
                    .iter()
                    .any(|(name, value)| name == "x-opencode-session" && value == "nova-abc123"),
                "{base_url} must carry the session header"
            );
        }
    }

    #[test]
    fn no_other_host_gets_a_session_header() {
        for base_url in [
            "http://127.0.0.1:11434/v1",
            "https://api.anthropic.com/v1",
            "https://opencode.ai.example.test/v1",
            "https://my-opencode.ai/proxy/v1",
        ] {
            let provider = provider_with(base_url, ApiStyle::Chat, &[]);
            assert!(
                !chat_headers(&provider, Some("abc123"))
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("x-opencode-session")),
                "{base_url} must not carry the session header"
            );
        }
    }

    #[test]
    fn a_configured_session_header_wins_and_an_absent_id_sends_none() {
        let configured = provider_with(
            "https://opencode.ai/zen/go/v1",
            ApiStyle::Chat,
            &[("x-opencode-session", "mine")],
        );
        assert_eq!(
            chat_headers(&configured, Some("abc123")),
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("x-opencode-session".into(), "mine".into()),
            ]
        );
        // Without a session id the request is exactly the old one.
        let opencode = provider_with("https://opencode.ai/zen/go/v1", ApiStyle::Chat, &[]);
        assert_eq!(
            chat_headers(&opencode, None),
            vec![("Content-Type".into(), "application/json".into())]
        );
    }

    #[test]
    fn the_process_session_id_is_stable_and_hex() {
        let first = process_session_id();
        assert_eq!(first, process_session_id());
        assert_eq!(first.len(), 16, "{first}");
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()), "{first}");
        let provider = provider_with("https://opencode.ai/zen/go/v1", ApiStyle::Chat, &[]);
        assert_eq!(
            chat_headers(&provider, Some(first)).last().cloned(),
            Some(("x-opencode-session".into(), format!("nova-{first}")))
        );
    }

    #[test]
    fn empty_headers_keep_the_exact_old_header_list() {
        let configured = provider_with("http://127.0.0.1:11434/v1", ApiStyle::Chat, &[]);
        for key in [None, Some("sk-test")] {
            let messages = [Message::User("hi".into())];
            assert_eq!(
                build_request(&configured, key, &messages, "m", None, None, None).headers,
                build_request(&local(), key, &messages, "m", None, None, None).headers,
                "an empty headers table must not change the request"
            );
        }
        assert_eq!(
            build_request(&configured, Some("sk-test"), &[], "m", None, None, None).headers,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("Authorization".into(), "Bearer sk-test".into()),
            ]
        );
    }

    #[test]
    fn chat_request_uses_bearer_auth_and_leading_system_message() {
        let request = build_request(
            &local(),
            Some("sk-test"),
            &[Message::User("hi".into())],
            "qwen3:8b",
            Some("You are Ana."),
            None,
            None,
        );
        assert_eq!(request.method, "POST");
        assert_eq!(request.url, "http://127.0.0.1:11434/v1/chat/completions");
        assert_eq!(
            request.headers,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("Authorization".into(), "Bearer sk-test".into()),
            ]
        );
        assert_eq!(
            request.body,
            json!({
                "model": "qwen3:8b",
                "messages": [
                    {"role": "system", "content": "You are Ana."},
                    {"role": "user", "content": "hi"},
                ],
                "stream": true,
            })
        );
    }

    #[test]
    fn local_provider_without_key_omits_auth_header() {
        let request = build_request(
            &local(),
            None,
            &[Message::User("hi".into())],
            "qwen3:8b",
            None,
            None,
            None,
        );
        assert_eq!(
            request.headers,
            vec![("Content-Type".into(), "application/json".into())]
        );
        assert!(request.body.get("system").is_none());
    }

    #[test]
    fn anthropic_request_uses_messages_path_and_top_level_system() {
        let request = build_request(
            &cloud(),
            Some("sk-ant"),
            &[Message::User("hola".into())],
            "claude",
            Some("Eres Ana."),
            None,
            None,
        );
        assert_eq!(request.url, "https://api.anthropic.com/v1/messages");
        assert_eq!(
            request.headers,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("x-api-key".into(), "sk-ant".into()),
                ("anthropic-version".into(), "2023-06-01".into()),
            ]
        );
        assert_eq!(
            request.body,
            json!({
                "model": "claude",
                "messages": [{"role": "user", "content": "hola"}],
                "stream": true,
                "system": "Eres Ana.",
            })
        );
    }

    #[test]
    fn chat_tool_round_serializes_assistant_calls_and_tool_results() {
        let call = ToolCall {
            id: "call_1".into(),
            name: "current_time".into(),
            arguments: json!({"tz": "America/Santiago"}),
        };
        let history = [
            Message::User("¿qué hora es?".into()),
            Message::Assistant {
                text: String::new(),
                tool_calls: vec![call],
            },
            Message::ToolResult {
                tool_call_id: "call_1".into(),
                content: "2026-12-09".into(),
            },
            Message::User("gracias".into()),
        ];
        let tools = [json!({
            "type": "function",
            "function": {"name": "current_time", "parameters": {}},
        })];
        let request = build_request(
            &local(),
            None,
            &history,
            "qwen3:8b",
            None,
            Some(&tools),
            None,
        );
        assert_eq!(
            request.body["messages"],
            json!([
                {"role": "user", "content": "¿qué hora es?"},
                {"role": "assistant", "content": null, "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "current_time",
                        "arguments": "{\"tz\":\"America/Santiago\"}",
                    },
                }]},
                {"role": "tool", "tool_call_id": "call_1", "content": "2026-12-09"},
                {"role": "user", "content": "gracias"},
            ])
        );
        assert_eq!(request.body["tools"], json!(tools));
    }

    #[test]
    fn anthropic_tool_round_uses_content_blocks_and_user_tool_results() {
        let call = ToolCall {
            id: "tu_1".into(),
            name: "current_time".into(),
            arguments: json!({"tz": "UTC"}),
        };
        let history = [
            Message::User("hora".into()),
            Message::Assistant {
                text: "consulto".into(),
                tool_calls: vec![call],
            },
            Message::ToolResult {
                tool_call_id: "tu_1".into(),
                content: "12:00".into(),
            },
            Message::User("gracias".into()),
        ];
        let request = build_request(&cloud(), Some("k"), &history, "claude", None, None, None);
        assert_eq!(
            request.body["messages"],
            json!([
                {"role": "user", "content": "hora"},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "consulto"},
                    {"type": "tool_use", "id": "tu_1", "name": "current_time", "input": {"tz": "UTC"}},
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "tu_1", "content": "12:00"},
                ]},
                {"role": "user", "content": "gracias"},
            ])
        );
        assert!(request.body.get("system").is_none());
        assert!(request.body.get("tools").is_none());
    }

    #[test]
    fn chat_sse_survives_mid_line_and_mid_event_splits() {
        let chunks = [
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hel",
            "lo\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\r\n\n",
            "event: message\ndata: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        ];
        assert_eq!(
            feed(ApiStyle::Chat, &chunks),
            vec![
                StreamEvent::TextDelta("Hello".into()),
                StreamEvent::TextDelta(" world".into()),
                StreamEvent::TextDelta("!".into()),
                StreamEvent::Finish {
                    finish_reason: "stop".into()
                },
            ]
        );
    }

    #[test]
    fn chat_tool_call_fragments_assemble_by_index_and_emit_before_finish() {
        let a1 = data(json!({"choices":[{"delta":{"tool_calls":[
            {"index":0,"id":"call_a","function":{"name":"web_search"}}
        ]}}]}));
        let b1 = data(json!({"choices":[{"delta":{"tool_calls":[
            {"index":1,"id":"call_b","function":{"name":"current_time","arguments":"{}"}}
        ]}}]}));
        let a2 = data(json!({"choices":[{"delta":{"tool_calls":[
            {"index":0,"function":{"arguments":"{\"q\":"}}
        ]}}]}));
        let a3 = data(json!({"choices":[{"delta":{"tool_calls":[
            {"index":0,"function":{"arguments":"\"nova\"}"}}
        ]}}]}));
        let text = data(json!({"choices":[{"delta":{"content":"buscando"},
            "finish_reason":"tool_calls"}]}));
        let done = "data: [DONE]\n\n";
        let pieces = [
            a1.as_str(),
            b1.as_str(),
            a2.as_str(),
            text.as_str(),
            a3.as_str(),
            done,
        ];
        let events = feed(ApiStyle::Chat, &pieces);
        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta("buscando".into()),
                StreamEvent::ToolCall {
                    id: "call_a".into(),
                    name: "web_search".into(),
                    arguments: json!({"q": "nova"}),
                },
                StreamEvent::ToolCall {
                    id: "call_b".into(),
                    name: "current_time".into(),
                    arguments: json!({}),
                },
                StreamEvent::Finish {
                    finish_reason: "tool_calls".into()
                },
            ]
        );
    }

    #[test]
    fn chat_reasoning_and_unterminated_last_line_are_handled() {
        let chunks = [
            &data(json!({"choices":[{"delta":{"reasoning":"pienso"}}]})),
            &data(json!({"choices":[{"delta":{"reasoning_content":"..."}}]})),
            "data: {\"choices\":[{\"delta\":{\"content\":\"listo\"}}]}",
        ];
        assert_eq!(
            feed(ApiStyle::Chat, &chunks),
            vec![
                StreamEvent::Reasoning("pienso".into()),
                StreamEvent::Reasoning("...".into()),
                StreamEvent::TextDelta("listo".into()),
                StreamEvent::Finish {
                    finish_reason: "stop".into()
                },
            ]
        );
    }

    #[test]
    fn anthropic_sse_assembles_tool_use_fragments_and_stop_reason() {
        let start = data(
            json!({"type":"content_block_start","index":0,"content_block":{
            "type":"tool_use","id":"tu_1","name":"current_time"}}),
        );
        let text = data(json!({"type":"content_block_delta","index":0,"delta":{
            "type":"text_delta","text":"Voy a "}}));
        let arg1 = data(json!({"type":"content_block_delta","index":0,"delta":{
            "type":"input_json_delta","partial_json":"{\"tz\":"}}));
        let arg2 = data(json!({"type":"content_block_delta","index":0,"delta":{
            "type":"input_json_delta","partial_json":"\"UTC\"}"}}));
        let stop_block = data(json!({"type":"content_block_stop","index":0}));
        let message = data(json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}));
        let end = data(json!({"type":"message_stop"}));
        let events = feed(
            ApiStyle::Anthropic,
            &[
                &start[..18],
                &start[18..],
                &text,
                &arg1,
                &arg2,
                &stop_block,
                &message,
                &end,
            ],
        );
        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta("Voy a ".into()),
                StreamEvent::ToolCall {
                    id: "tu_1".into(),
                    name: "current_time".into(),
                    arguments: json!({"tz": "UTC"}),
                },
                StreamEvent::Finish {
                    finish_reason: "tool_use".into()
                },
            ]
        );
    }

    #[test]
    fn anthropic_text_and_thinking_deltas_do_not_need_a_start_block() {
        let chunks = [
            &data(json!({"type":"content_block_delta","delta":{
                "type":"thinking_delta","thinking":"veamos"}})),
            &data(json!({"type":"content_block_delta","delta":{
                "type":"text_delta","text":"hola"}})),
            &data(json!({"type":"content_block_delta","delta":{
                "type":"text_delta","text":"!"}})),
            &data(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}})),
        ];
        assert_eq!(
            feed(ApiStyle::Anthropic, &chunks),
            vec![
                StreamEvent::Reasoning("veamos".into()),
                StreamEvent::TextDelta("hola".into()),
                StreamEvent::TextDelta("!".into()),
                StreamEvent::Finish {
                    finish_reason: "end_turn".into()
                },
            ]
        );
    }

    #[test]
    fn anthropic_message_stop_closes_the_stream_once() {
        let mut parser = SseParser::new(ApiStyle::Anthropic);
        let delta = parser
            .ingest(&data(
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
            ))
            .unwrap();
        assert!(delta.is_empty());
        let stop = parser
            .ingest(&data(json!({"type":"message_stop"})))
            .unwrap();
        assert_eq!(
            stop,
            vec![StreamEvent::Finish {
                finish_reason: "end_turn".into()
            }]
        );
        assert!(parser.end().unwrap().is_empty());
    }

    #[test]
    fn comments_ids_and_done_do_not_produce_events_twice() {
        let mut parser = SseParser::new(ApiStyle::Chat);
        let first = parser
            .ingest(": ping\nid: 1\nevent: message\ndata: [DONE]\n\n")
            .unwrap();
        assert_eq!(
            first,
            vec![StreamEvent::Finish {
                finish_reason: "stop".into()
            }]
        );
        assert!(parser.end().unwrap().is_empty());
    }

    #[test]
    fn sse_output_is_identical_for_every_chunk_boundary() {
        let stream = ": keepalive\r\nevent: message\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n";
        let expected = vec![
            StreamEvent::TextDelta("ok".into()),
            StreamEvent::Finish {
                finish_reason: "stop".into(),
            },
        ];
        for split in 0..=stream.len() {
            assert_eq!(
                feed(ApiStyle::Chat, &[&stream[..split], &stream[split..]]),
                expected,
                "split at byte {split}"
            );
        }
        let bytes: Vec<String> = stream.chars().map(|c| c.to_string()).collect();
        let one_char_chunks: Vec<&str> = bytes.iter().map(String::as_str).collect();
        assert_eq!(feed(ApiStyle::Chat, &one_char_chunks), expected);
    }

    #[test]
    fn malformed_sse_and_provider_error_events_fail() {
        let mut parser = SseParser::new(ApiStyle::Chat);
        let bad = parser.ingest("data: {oops\n\n").unwrap_err().to_string();
        assert!(bad.contains("malformed SSE chunk from provider"), "{bad}");
        let mut parser = SseParser::new(ApiStyle::Anthropic);
        let err = parser
            .ingest(&data(
                json!({"type":"error","error":{"message":"overloaded"}}),
            ))
            .unwrap_err()
            .to_string();
        assert_eq!(err, "provider error: overloaded");
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "nova-llm-{tag}-{}-{nanos}-{seq}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn load_reads_full_config_from_a_file() {
        let dir = TestDir::new("full");
        let path = dir.write("config.toml", TEXT);
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.default_provider, "local");
        assert_eq!(cfg.system_prompt(), "You are Ana.");
        assert_eq!(cfg.providers.len(), 2);
        assert_eq!(
            cfg.provider(Some("cloud")).unwrap().api_style,
            ApiStyle::Anthropic
        );
    }

    #[test]
    fn load_missing_file_names_the_path() {
        let dir = TestDir::new("missing");
        let path = dir.0.join("absent.toml");
        let error = Config::load(&path).unwrap_err();
        assert!(matches!(error, LlmError::NotFound { .. }));
        let err = error.to_string();
        assert!(err.contains("not found"), "{err}");
        assert!(err.contains(&path.to_string_lossy().into_owned()), "{err}");
    }

    #[test]
    fn load_reports_an_unreadable_file() {
        let dir = TestDir::new("unreadable");
        let path = dir.0.join("binary.toml");
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        let error = Config::load(&path).unwrap_err();
        assert!(matches!(error, LlmError::Unreadable { .. }));
        assert!(error.to_string().contains("cannot read config file"));
    }

    #[test]
    fn load_rejects_unknown_fields() {
        let dir = TestDir::new("unknown");
        let path = dir.write("config.toml", &format!("surprise = 1\n{TEXT}"));
        let error = Config::load(&path).unwrap_err();
        assert!(matches!(error, LlmError::Parse { .. }));
        let err = error.to_string();
        assert!(err.contains("unknown field"), "{err}");
    }

    #[test]
    fn load_minimal_file_uses_the_placeholder_system_prompt() {
        let dir = TestDir::new("minimal");
        let path = dir.write(
            "config.toml",
            "default_provider = \"x\"\n[providers.x]\nbase_url = \"http://localhost\"\n",
        );
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.system_prompt(), DEFAULT_SYSTEM_PROMPT);
        assert_eq!(cfg.system_prompt.as_deref(), None);
    }

    #[test]
    fn placeholder_system_prompt_answers_in_spanish() {
        let dir = TestDir::new("spanish");
        let path = dir.write(
            "config.toml",
            "default_provider = \"x\"\n[providers.x]\nbase_url = \"http://localhost\"\n",
        );
        let cfg = Config::load(&path).unwrap();
        assert!(
            cfg.system_prompt().contains("Spanish"),
            "the placeholder must keep replies in Spanish: {:?}",
            cfg.system_prompt()
        );
    }

    #[test]
    fn default_config_path_respects_xdg_then_home() {
        let xdg = PathBuf::from("/xdg-home");
        let home = PathBuf::from("/home/nova");
        let from_env = |name: &str| match name {
            "XDG_CONFIG_HOME" => Some(xdg.clone()),
            "HOME" => Some(home.clone()),
            _ => None,
        };
        assert_eq!(
            default_config_path_with(from_env),
            PathBuf::from("/xdg-home/nova/config.toml")
        );
        assert_eq!(
            default_config_path_with(|name| (name == "HOME").then(|| home.clone())),
            PathBuf::from("/home/nova/.config/nova/config.toml")
        );
        assert_eq!(
            default_config_path_with(|_| None),
            PathBuf::from(".config/nova/config.toml")
        );
        assert!(default_config_path().ends_with("nova/config.toml"));
    }
}
