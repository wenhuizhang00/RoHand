//! Model providers: how the transcript is sent to an API and how the reply is added back to it.
//!
//! Each provider keeps the transcript in its own API's native format, so what the model edits in transcript.json is
//! what is sent. The agent loop only uses the methods of [`Provider`].

pub mod anthropic;
pub mod chat;
pub mod convert;
pub mod responses;
pub mod sse;

use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::{ANTHROPIC, CHAT, Config, RESPONSES};
use crate::util;

pub const IMAGE_REMOVED: &str =
    "[harness] an attached image was removed because the API rejected it as invalid image data";

/// One part of a user message.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    /// A `data:` URL.
    Image(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    /// Why the call must not run (a reply cut off mid-call), shown to the model as its result.
    pub invalid: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    /// All input tokens, cached and cache-written ones included.
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    /// The service's own figure, when it reports one (some gateways do).
    pub cost_usd: Option<f64>,
}

/// A model call's reply, normalized: `output` stays in the provider's native shape.
#[derive(Debug, Clone, Default)]
pub struct Response {
    pub output: Value,
    pub usage: Usage,
    pub incomplete: bool,
    pub incomplete_details: Option<Value>,
    pub refusal: Option<Value>,
    pub stop_reason: Option<String>,
    pub model: Option<String>,
    pub latency_s: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Text(String),
    Reasoning(String),
    ReasoningDone,
}

#[derive(Debug)]
pub enum CallError {
    /// The API answered with an error status.
    Status {
        status: u16,
        body: String,
        retry_after: Option<f64>,
    },
    /// The stream reported a failure after the HTTP 200.
    Stream {
        code: Option<String>,
        body: String,
        retry_after: Option<f64>,
    },
    /// The reply ended before it was complete (a cut connection, an idle stream, an unfinished body).
    Interrupted(String),
    /// No answer at all: the connection, not the service. `connect`: no connection could be made (a lost network).
    Network {
        message: String,
        refused_local: bool,
        connect: bool,
    },
    Cancelled,
}

/// What a model call needs from the agent.
pub struct Request<'a> {
    pub cfg: &'a Config,
    pub prompt: &'a str,
    pub items: &'a [Value],
    /// Neutral tool specs: `{"name", "description", "parameters"}`.
    pub tools: &'a [Value],
    pub session_id: &'a str,
    /// Message counts at the end of the last requests (Claude cache breakpoints).
    pub request_ends: &'a [usize],
}

/// A request ready to go: `body` is what the trace records (items unmarked), `wire` what is sent.
pub struct Prepared {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
    pub wire: Value,
    pub key: &'static str,
    pub cache_points: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Responses,
    Anthropic,
    Chat,
}

impl Provider {
    pub fn from_name(name: &str) -> Result<Provider, String> {
        match name {
            RESPONSES | "openai" | "responses" | "" => Ok(Provider::Responses),
            ANTHROPIC | "claude" => Ok(Provider::Anthropic),
            CHAT | "chat" => Ok(Provider::Chat),
            other => Err(format!("unknown provider {other:?}; choose one of {RESPONSES}, {ANTHROPIC}, {CHAT}")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Responses => RESPONSES,
            Provider::Anthropic => ANTHROPIC,
            Provider::Chat => CHAT,
        }
    }

    /// What an image is called in this API's transcript format (fills `{image_part}` in the prompt).
    pub fn image_part(self) -> &'static str {
        match self {
            Provider::Responses => responses::IMAGE_PART,
            Provider::Anthropic => anthropic::IMAGE_PART,
            Provider::Chat => chat::IMAGE_PART,
        }
    }

    pub fn format_name(self) -> &'static str {
        match self {
            Provider::Responses => "OpenAI Responses",
            Provider::Anthropic => "Anthropic Messages",
            Provider::Chat => "Chat Completions",
        }
    }

    pub fn user(self, parts: &[Part]) -> Value {
        match self {
            Provider::Responses => responses::user(parts),
            Provider::Anthropic => anthropic::user(parts),
            Provider::Chat => chat::user(parts),
        }
    }

    /// A harness note or status line, as a message the API accepts mid-conversation.
    pub fn note(self, text: &str) -> Value {
        match self {
            Provider::Responses => responses::note(text),
            Provider::Anthropic => anthropic::note(text),
            Provider::Chat => chat::note(text),
        }
    }

    pub fn tool_result(self, call_id: &str, output: &str) -> Value {
        match self {
            Provider::Responses => responses::tool_result(call_id, output),
            Provider::Anthropic => anthropic::tool_result(call_id, output),
            Provider::Chat => chat::tool_result(call_id, output),
        }
    }

    /// (items to append, tool calls, reply text) from a normalized response.
    pub fn digest(self, resp: &Response, keep_reasoning: bool) -> (Vec<Value>, Vec<ToolCall>, String) {
        match self {
            Provider::Responses => responses::digest(resp, keep_reasoning),
            Provider::Anthropic => anthropic::digest(resp, keep_reasoning),
            Provider::Chat => chat::digest(resp, keep_reasoning),
        }
    }

    /// Call IDs that have no result yet (after an interrupt).
    pub fn open_calls(self, items: &[Value]) -> Vec<String> {
        match self {
            Provider::Responses => responses::open_calls(items),
            Provider::Anthropic => anthropic::open_calls(items),
            Provider::Chat => chat::open_calls(items),
        }
    }

    /// Give every call without a result an error result in place (after a crash); returns how many.
    pub fn pair_calls(self, items: &mut Vec<Value>, text: &str) -> usize {
        match self {
            Provider::Responses => responses::pair_calls(items, text),
            Provider::Anthropic => anthropic::pair_calls(items, text),
            Provider::Chat => chat::pair_calls(items, text),
        }
    }

    pub fn strip_images(self, items: &mut [Value]) -> usize {
        strip_image_parts(items)
    }

    pub fn strip_reasoning(self, items: &mut Vec<Value>) -> usize {
        match self {
            Provider::Responses => responses::strip_reasoning(items),
            Provider::Anthropic => anthropic::strip_reasoning(items),
            Provider::Chat => chat::strip_reasoning(items),
        }
    }

    pub fn prepare(self, req: &Request) -> Result<Prepared, CallError> {
        let mut p = match self {
            Provider::Responses => responses::prepare(req),
            Provider::Anthropic => anthropic::prepare(req),
            Provider::Chat => chat::prepare(req)?,
        };
        if let Some(extra) = &req.cfg.request_extra {
            for (k, v) in extra {
                p.body[k] = v.clone();
                p.wire[k] = v.clone();
            }
        }
        Ok(p)
    }

    /// One model call. Streamed text and reasoning go to *on_event* as they arrive.
    pub async fn send(
        self,
        client: &reqwest::Client,
        prepared: &Prepared,
        token: Option<&str>,
        idle: Duration,
        cancel: &CancellationToken,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<Response, CallError> {
        let mut headers = prepared.headers.clone();
        if let Some(t) = token {
            match self {
                Provider::Anthropic => headers.push(("x-api-key".into(), t.into())),
                _ => headers.push(("authorization".into(), format!("Bearer {t}"))),
            }
        }
        let mut wire = prepared.wire.clone();
        let body = match sse::post(client, &prepared.url, &headers, &wire, idle, cancel).await {
            Err(CallError::Status { status: 400, body, .. })
                if self == Provider::Chat
                    && body.contains("stream_options")
                    && wire.get("stream_options").is_some() =>
            {
                // Some compatible servers reject the usage option; without it the call still works, unmetered.
                wire.as_object_mut().map(|m| m.remove("stream_options"));
                sse::post(client, &prepared.url, &headers, &wire, idle, cancel).await?
            }
            other => other?,
        };
        match self {
            Provider::Responses => responses::read(body, cancel, on_event).await,
            Provider::Anthropic => anthropic::read(body, cancel, on_event).await,
            Provider::Chat => chat::read(body, cancel, on_event).await,
        }
    }
}

/// The name a request carries for *model*. *accounts* maps a gateway prefix to one account behind it, as LiteLLM
/// names that deployment: `{"gw-": "team-a"}` sends gw-gpt-6-astra as gw/gpt-6-astra@team-a. Everything else (display,
/// price, context window) keeps the configured name; a model under no listed prefix goes as it is.
pub fn deployment(model: &str, accounts: Option<&serde_json::Map<String, Value>>) -> String {
    for (prefix, account) in accounts.into_iter().flatten() {
        let Some(account) = account.as_str() else { continue };
        if !prefix.is_empty() && !account.is_empty() && model.len() > prefix.len() && model.starts_with(prefix.as_str())
        {
            return format!("{}/{}@{account}", prefix.trim_end_matches('-'), &model[prefix.len()..]);
        }
    }
    model.to_string()
}

/// The bash tool, in neutral form. Its description names the account commands run as.
pub fn bash_tool(user: &str) -> Value {
    json!({
        "name": "bash",
        "description": format!(
            "Run a bash command (bash -lc) as {user} in the workdir from config.json. Returns combined stdout+stderr \
             and the exit code; the process group is killed after timeout_s seconds (default from config.json). For \
             a job that should keep running, start it detached and log to a file: nohup CMD > LOG 2>&1 &  then read \
             LOG later."
        ),
        "parameters": {
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "timeout_s": {"type": "integer", "description": "seconds before the command is killed"},
                "description": {
                    "type": "string",
                    "description": "Required: a clear, concise description of what this command does, in active \
                        voice and in the person's language. Never use words like 'complex' or 'risk'; just describe \
                        what it does. Use plain words, not internal reasoning. Do not echo the command's text, flags \
                        or file paths: the person often reads this description without seeing the command. For \
                        simple commands keep it brief (about 5-10 words): ls -> 'List files in current directory'; \
                        git status -> 'Show working tree status'. For commands harder to parse at a glance, add \
                        enough context: find . -name '*.tmp' -delete -> 'Find and delete temporary files \
                        recursively'; rohand studio run -f spawn.luau -> 'Spawn test parts in the open Studio place'."
                }
            },
            "required": ["command", "description"],
            "additionalProperties": false
        }
    })
}

// ---- helpers shared by the providers ---------------------------------------------------------------------------- //

pub(crate) fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub(crate) fn u(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)).unwrap_or(0)
}

/// Text of a content value: a string, or the text of its text parts.
pub(crate) fn plain(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| matches!(p["type"].as_str(), Some("text" | "input_text" | "output_text")))
            .map(|p| s(&p["text"]))
            .collect(),
        _ => String::new(),
    }
}

/// (media type, base64 data) from a data: URL.
pub(crate) fn data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (head, data) = rest.split_once(";base64,")?;
    Some((head.to_string(), data.to_string()))
}

pub fn data_url_of(data: &[u8]) -> Option<String> {
    let mime = util::image_mime(data)?;
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data)))
}

/// An image part may name a local file (`"path"`) instead of carrying its data; it is read only on the wire, so a bad
/// file becomes a note the model sees rather than a request every later call fails on.
pub(crate) fn read_image_path(raw: &str, workdir: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err("local image path contains a NUL byte.".into());
    }
    let mut path = Path::new(raw).to_path_buf();
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        path = home.join(rest);
    }
    if !path.is_absolute() {
        path = Path::new(workdir).join(path);
    }
    if !path.is_file() {
        return Err(format!("{raw:?} does not exist or is not a regular file."));
    }
    let data = std::fs::read(&path).map_err(|e| format!("could not read {raw:?}: {e}"))?;
    data_url_of(&data).ok_or_else(|| format!("{raw:?} is not a supported PNG, JPEG, GIF or WEBP image."))
}

fn strip_image_parts(items: &mut [Value]) -> usize {
    fn clean(content: &mut [Value]) -> usize {
        let mut removed = 0;
        for part in content.iter_mut() {
            let kind = part["type"].as_str().unwrap_or("").to_string();
            if matches!(kind.as_str(), "input_image" | "image" | "image_url") {
                removed += 1;
                let text_type = if kind == "input_image" { "input_text" } else { "text" };
                *part = json!({"type": text_type, "text": IMAGE_REMOVED});
            } else if kind == "tool_result"
                && let Some(Value::Array(inner)) = part.get_mut("content")
            {
                removed += clean(inner);
            }
        }
        removed
    }
    let mut removed = 0;
    for it in items.iter_mut() {
        if let Some(Value::Array(content)) = it.get_mut("content") {
            removed += clean(content);
        }
    }
    removed
}

/// The error code in a service's error body, if there is one.
pub fn error_code(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    let v = if let Value::Array(a) = &v { a.first()?.clone() } else { v };
    let err = &v["error"];
    for candidate in [&err["code"], &err["type"], &v["code"], &v["type"]] {
        if let Some(c) = candidate.as_str().filter(|c| !c.is_empty() && *c != "error") {
            return Some(c.to_string());
        }
    }
    None
}

/// The message inside a service's error body: `{"error": {"message"}}` (OpenAI, Anthropic, most gateways), a list of
/// those, `{"message"}` or `{"detail"}`; an HTML page by its title; anything else as it came, cut short.
pub fn error_detail(body: &str) -> String {
    let text = body.trim();
    if let Ok(mut v) = serde_json::from_str::<Value>(text) {
        if let Value::Array(a) = &v
            && let Some(first) = a.first()
        {
            v = first.clone();
        }
        let inner = if v.get("error").is_some() { &v["error"] } else { &v };
        if let Some(s) = inner.as_str() {
            return innermost(s);
        }
        for key in ["message", "detail", "error_description"] {
            if let Some(s) = inner[key].as_str().filter(|s| !s.trim().is_empty()) {
                return innermost(s);
            }
        }
        if let Some(s) = v["detail"].as_str() {
            return innermost(s);
        }
    }
    let lower = text.to_lowercase();
    if let (Some(a), Some(b)) = (lower.find("<title>"), lower.find("</title>"))
        && b > a + 7
    {
        return util::clip(text[a + 7..b].trim(), 200).to_string();
    }
    let mut out = String::new();
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() { "no details".into() } else { util::clip(&collapsed, 400).to_string() }
}

/// A gateway puts the service's whole error body inside its own message; the service's message is the useful one.
fn innermost(message: &str) -> String {
    if let Some(start) = message.find('{') {
        let mut de = serde_json::Deserializer::from_str(&message[start..]).into_iter::<Value>();
        if let Some(Ok(inner)) = de.next()
            && (inner.is_object() || inner.is_array())
        {
            let deeper = error_detail(&inner.to_string());
            if deeper != "no details" && !deeper.starts_with('{') {
                return deeper;
            }
        }
    }
    util::clip(&message.split_whitespace().collect::<Vec<_>>().join(" "), 400).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_details_dig_out_the_service_message() {
        assert_eq!(error_detail(r#"{"error": {"message": "bad key", "code": "invalid_api_key"}}"#), "bad key");
        assert_eq!(
            error_code(r#"{"error": {"message": "bad key", "code": "invalid_api_key"}}"#).as_deref(),
            Some("invalid_api_key")
        );
        assert_eq!(
            error_code(r#"{"type": "error", "error": {"type": "overloaded_error"}}"#).as_deref(),
            Some("overloaded_error")
        );
        let nested = r#"{"error": {"message": "litellm.APIError: {\"error\": {\"message\": \"quota gone\"}} failed"}}"#;
        assert_eq!(error_detail(nested), "quota gone");
        assert_eq!(error_detail("<html><title>502 Bad Gateway</title></html>"), "502 Bad Gateway");
    }

    #[test]
    fn strips_images_everywhere() {
        let mut items = vec![
            json!({"type": "message", "role": "user", "content": [{"type": "input_image", "image_url": "data:x"}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": [
                {"type": "image", "source": {}}]}]}),
        ];
        assert_eq!(strip_image_parts(&mut items), 2);
        assert_eq!(items[0]["content"][0]["type"], "input_text");
        assert_eq!(items[1]["content"][0]["content"][0]["type"], "text");
    }
}
