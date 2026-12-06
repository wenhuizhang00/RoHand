//! Claude through the Messages API. The transcript is the `messages` list; assistant turns are kept exactly as
//! returned, thinking blocks and signatures included. Harness notes are user text, which the API merges into the
//! surrounding user turn.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::sse::Body;
use super::{
    CallError, Part, Prepared, Request, Response, StreamEvent, ToolCall, Usage, data_url, read_image_path, s, u,
};
use crate::trace::mark_cache_points;

pub const IMAGE_PART: &str = "an image block";
const MAX_TOKENS: u64 = 128_000;
const OLD_MAX_TOKENS: u64 = 64_000;
/// Models without adaptive thinking: they get no thinking settings at all.
const NO_ADAPTIVE_THINKING: [&str; 7] = [
    "claude-haiku-4-5",
    "claude-sonnet-4-5",
    "claude-opus-4-5",
    "claude-opus-4-1",
    "claude-opus-4-0",
    "claude-sonnet-4-0",
    "claude-3",
];
/// The API's limit per request; one goes on the system prompt.
const CACHE_BREAKPOINTS: usize = 4;

/// The Claude model name inside a gateway's (my-gateway-claude-opus-5-5 -> claude-opus-5-5).
pub fn claude_name(model: &str) -> &str {
    model.find("claude-").map(|i| &model[i..]).unwrap_or(model)
}

pub fn user(parts: &[Part]) -> Value {
    let content: Vec<Value> = parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => json!({"type": "text", "text": t}),
            Part::Image(url) => match data_url(url) {
                Some((media, data)) => {
                    json!({"type": "image", "source": {"type": "base64", "media_type": media, "data": data}})
                }
                None => json!({"type": "text", "text": "[harness] an image that was not inline data was left out"}),
            },
        })
        .collect();
    json!({"role": "user", "content": content})
}

pub fn note(text: &str) -> Value {
    json!({"role": "user", "content": [{"type": "text", "text": text}]})
}

pub fn tool_result(call_id: &str, output: &str) -> Value {
    json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": call_id, "content": output}]})
}

fn clean_block(b: &Value) -> Value {
    match b {
        Value::Object(m) => {
            Value::Object(m.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect())
        }
        other => other.clone(),
    }
}

pub fn digest(resp: &Response, keep_reasoning: bool) -> (Vec<Value>, Vec<ToolCall>, String) {
    let blocks: Vec<Value> = resp
        .output
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| keep_reasoning || !matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking")))
        .map(clean_block)
        .collect();
    let text: String = blocks.iter().filter(|b| b["type"] == "text").map(|b| s(&b["text"])).collect();
    let cut = matches!(resp.stop_reason.as_deref(), Some("max_tokens" | "refusal"));
    let calls = blocks
        .iter()
        .filter(|b| b["type"] == "tool_use")
        .map(|b| ToolCall {
            call_id: s(&b["id"]),
            name: s(&b["name"]),
            arguments: b.get("input").map(Value::to_string).unwrap_or_else(|| "{}".into()),
            invalid: cut.then(|| "the response was cut off before this call was complete; it was not run".into()),
        })
        .collect();
    let items = if blocks.is_empty() { vec![] } else { vec![json!({"role": "assistant", "content": blocks})] };
    (items, calls, text)
}

fn blocks_of<'a>(item: &'a Value, role: &str, kind: &'a str) -> impl Iterator<Item = &'a Value> + 'a {
    let ok = item["role"] == role;
    item["content"].as_array().into_iter().flatten().filter(move |b| ok && b["type"] == kind)
}

pub fn open_calls(items: &[Value]) -> Vec<String> {
    let answered: HashSet<String> =
        items.iter().flat_map(|i| blocks_of(i, "user", "tool_result")).map(|b| s(&b["tool_use_id"])).collect();
    items
        .iter()
        .flat_map(|i| blocks_of(i, "assistant", "tool_use"))
        .map(|b| s(&b["id"]))
        .filter(|id| !answered.contains(id))
        .collect()
}

/// Missing results go in a user message right after their assistant message (the API merges it with the user message
/// that follows, so the tool_result blocks come first, as they must).
pub fn pair_calls(items: &mut Vec<Value>, text: &str) -> usize {
    let missing: HashSet<String> = open_calls(items).into_iter().collect();
    let mut added = 0;
    let mut i = 0;
    while i < items.len() {
        let ids: Vec<String> = blocks_of(&items[i], "assistant", "tool_use").map(|b| s(&b["id"])).collect();
        let blocks: Vec<Value> = ids
            .iter()
            .filter(|id| missing.contains(*id))
            .map(|id| json!({"type": "tool_result", "tool_use_id": id, "content": text, "is_error": true}))
            .collect();
        if !blocks.is_empty() {
            added += blocks.len();
            items.insert(i + 1, json!({"role": "user", "content": blocks}));
            i += 1;
        }
        i += 1;
    }
    added
}

pub fn strip_reasoning(items: &mut [Value]) -> usize {
    let mut removed = 0;
    for it in items.iter_mut() {
        if it["role"] != "assistant" {
            continue;
        }
        if let Some(Value::Array(content)) = it.get_mut("content") {
            let before = content.len();
            content.retain(|b| !matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking")));
            removed += before - content.len();
        }
    }
    removed
}

/// What of the transcript can go out; the transcript itself keeps everything. The API rejects a thinking block
/// without its signature, redacted thinking without data, an empty text block, and a message left with no content.
fn sendable(items: &[Value]) -> Vec<Value> {
    let ok = |b: &Value| match b["type"].as_str() {
        Some("thinking") => b["signature"].as_str().is_some_and(|s| !s.is_empty()),
        Some("redacted_thinking") => b["data"].as_str().is_some_and(|s| !s.is_empty()),
        Some("text") => b["text"].as_str().is_some_and(|s| !s.is_empty()),
        _ => true,
    };
    let mut out = Vec::new();
    for m in items {
        match &m["content"] {
            Value::Array(c) => {
                let kept: Vec<Value> = c.iter().filter(|b| ok(b)).cloned().collect();
                if kept.is_empty() {
                    continue;
                }
                let mut m = m.clone();
                m["content"] = Value::Array(kept);
                out.push(m);
            }
            Value::String(t) if !t.is_empty() => out.push(m.clone()),
            _ => continue,
        }
    }
    out
}

/// Image blocks that name a local file are read only on the wire, so a bad attachment cannot poison later turns.
fn materialize_images(messages: Vec<Value>, workdir: &str) -> Vec<Value> {
    fn valid_source(src: &Value) -> bool {
        match src["type"].as_str() {
            Some("url") => src["url"].as_str().is_some_and(|u| !u.is_empty()),
            Some("base64") => {
                matches!(src["media_type"].as_str(), Some("image/png" | "image/jpeg" | "image/gif" | "image/webp"))
                    && src["data"].as_str().is_some_and(|d| !d.is_empty())
            }
            _ => false,
        }
    }
    fn fix(blocks: &mut [Value], workdir: &str) {
        for b in blocks.iter_mut() {
            if b["type"] == "image" && !valid_source(&b["source"]) {
                let raw = b["path"].as_str().unwrap_or("").to_string();
                let cache = b.get("cache_control").cloned();
                let mut new = match read_image_path(&raw, workdir) {
                    Ok(url) => {
                        let (media, data) = data_url(&url).unwrap_or_default();
                        json!({"type": "image", "source": {"type": "base64", "media_type": media, "data": data}})
                    }
                    Err(why) if raw.is_empty() => {
                        json!({"type": "text", "text": format!("[harness] image not sent: missing or invalid source and no local image path ({why})")})
                    }
                    Err(why) => json!({"type": "text", "text": format!("[harness] image not sent: {why}")}),
                };
                if let Some(c) = cache {
                    new["cache_control"] = c;
                }
                *b = new;
            } else if b["type"] == "tool_result"
                && let Some(Value::Array(inner)) = b.get_mut("content")
            {
                fix(inner, workdir);
            }
        }
    }
    messages
        .into_iter()
        .map(|mut m| {
            if let Some(Value::Array(c)) = m.get_mut("content") {
                fix(c, workdir);
            }
            m
        })
        .collect()
}

/// Messages that get a prompt-cache breakpoint: the final message, then where each of the last requests ended, so an
/// edit near the end of the transcript still finds an entry written before it.
pub fn cache_points(ends: &[usize], messages: &[Value]) -> Vec<usize> {
    let cacheable = |m: &Value| -> bool {
        let Some(c) = m["content"].as_array() else { return false };
        let Some(last) = c.last() else { return false };
        matches!(m["role"].as_str(), Some("user" | "assistant"))
            && !matches!(last["type"].as_str(), Some("thinking" | "redacted_thinking"))
            && !(last["type"] == "text" && last["text"].as_str().is_none_or(str::is_empty))
            && last.get("cache_control").is_none()
    };
    let used: usize = messages
        .iter()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter(|b| b.get("cache_control").is_some())
        .count();
    let budget = CACHE_BREAKPOINTS.saturating_sub(1 + used);
    let mut points: Vec<usize> = Vec::new();
    if messages.is_empty() {
        return points;
    }
    let mut candidates = vec![messages.len()];
    let mut earlier: Vec<usize> = ends.to_vec();
    earlier.sort_unstable_by(|a, b| b.cmp(a));
    earlier.dedup();
    candidates.extend(earlier.into_iter().map(|e| e.min(messages.len().saturating_sub(1))));
    for end in candidates {
        if points.len() >= budget {
            break;
        }
        let mut i = end as isize - 1;
        while i >= 0 && !cacheable(&messages[i as usize]) {
            i -= 1;
        }
        if i >= 0 && !points.contains(&(i as usize)) {
            points.push(i as usize);
        }
    }
    points.sort_unstable();
    points
}

pub fn prepare(req: &Request) -> Prepared {
    let cfg = req.cfg;
    let old = NO_ADAPTIVE_THINKING.iter().any(|p| claude_name(&cfg.model).starts_with(p));
    let max_tokens = cfg.max_output_tokens.unwrap_or(if old { OLD_MAX_TOKENS } else { MAX_TOKENS });
    let messages = materialize_images(sendable(req.items), &cfg.workdir);
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"name": t["name"], "description": t["description"], "input_schema": t["parameters"]}))
        .collect();
    let mut body = Map::new();
    body.insert("model".into(), json!(super::deployment(&cfg.model, cfg.accounts.as_ref())));
    body.insert("max_tokens".into(), json!(max_tokens));
    body.insert("system".into(), json!([{"type": "text", "text": req.prompt, "cache_control": {"type": "ephemeral"}}]));
    body.insert("messages".into(), json!(messages));
    if !tools.is_empty() {
        body.insert("tools".into(), json!(tools));
    }
    body.insert("stream".into(), json!(cfg.stream));
    let effort = cfg.effort();
    if !old && matches!(effort.as_str(), "none" | "off") {
        body.insert("thinking".into(), json!({"type": "disabled"}));
    } else if !old && cfg.request_effort().is_some() {
        let mut thinking = json!({"type": "adaptive"});
        if cfg.reasoning_summary.is_some() {
            thinking["display"] = json!("summarized");
        }
        body.insert("thinking".into(), thinking);
        body.insert("output_config".into(), json!({"effort": effort}));
    }
    if !cfg.parallel_tool_calls && !req.tools.is_empty() {
        body.insert("tool_choice".into(), json!({"type": "auto", "disable_parallel_tool_use": true}));
    }
    let body = Value::Object(body);
    let points = cache_points(req.request_ends, &messages);
    let mut wire = body.clone();
    if !points.is_empty() {
        wire["messages"] = Value::Array(mark_cache_points(&messages, &points));
    }
    let base = cfg.api_base();
    let base = base.trim_end_matches('/');
    let url = if base.ends_with("/v1") { format!("{base}/messages") } else { format!("{base}/v1/messages") };
    Prepared {
        url,
        headers: vec![("anthropic-version".into(), "2023-06-01".into())],
        body,
        wire,
        key: "messages",
        cache_points: points,
    }
}

fn finish(
    blocks: Vec<Value>,
    model: Option<String>,
    usage: &Value,
    stop: Option<String>,
    stop_details: Value,
) -> Response {
    let read = u(&usage["cache_read_input_tokens"]);
    let written = u(&usage["cache_creation_input_tokens"]);
    let stop_s = stop.clone().unwrap_or_default();
    let mut details = json!({"reason": stop_s});
    if !stop_details.is_null() {
        details["stop_details"] = stop_details.clone();
    }
    Response {
        output: Value::Array(blocks),
        usage: Usage {
            input_tokens: u(&usage["input_tokens"]) + read + written,
            cached_tokens: read,
            cache_write_tokens: written,
            output_tokens: u(&usage["output_tokens"]),
            reasoning_tokens: 0,
            cost_usd: None,
        },
        incomplete: matches!(stop_s.as_str(), "max_tokens" | "model_context_window_exceeded"),
        incomplete_details: matches!(stop_s.as_str(), "max_tokens" | "refusal" | "model_context_window_exceeded")
            .then_some(details),
        refusal: (stop_s == "refusal")
            .then(|| if stop_details.is_null() { json!({"type": "refusal"}) } else { stop_details }),
        stop_reason: stop,
        model,
        latency_s: 0.0,
    }
}

pub async fn read(
    body: Body,
    cancel: &CancellationToken,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> Result<Response, CallError> {
    let mut sse = match body {
        Body::Json(v) => {
            if v["type"] == "error" || v.get("error").is_some_and(|e| e.is_object()) {
                let code = v["error"]["type"].as_str().map(str::to_string);
                return Err(CallError::Stream { code, body: v.to_string(), retry_after: None });
            }
            let Some(stop) = v["stop_reason"].as_str().map(str::to_string) else {
                return Err(CallError::Interrupted("the API returned a message without a stop reason".into()));
            };
            let blocks = v["content"].as_array().cloned().unwrap_or_default();
            return Ok(finish(
                blocks,
                v["model"].as_str().map(str::to_string),
                &v["usage"],
                Some(stop),
                v["stop_details"].clone(),
            ));
        }
        Body::Sse(sse) => sse,
    };
    let mut blocks: Vec<Value> = Vec::new();
    let mut partial: Vec<String> = Vec::new();
    let mut usage = json!({});
    let mut model = None;
    let mut stop: Option<String> = None;
    let mut stop_details = Value::Null;
    let mut stopped = false;
    while let Some((event, data)) = sse.next(cancel).await? {
        let Ok(d) = serde_json::from_str::<Value>(&data) else { continue };
        let kind = d["type"].as_str().map(str::to_string).or(event).unwrap_or_default();
        match kind.as_str() {
            "message_start" => {
                let msg = &d["message"];
                model = msg["model"].as_str().map(str::to_string);
                if let Some(m) = msg["usage"].as_object() {
                    for (k, v) in m {
                        usage[k] = v.clone();
                    }
                }
            }
            "content_block_start" => {
                let i = d["index"].as_u64().unwrap_or(blocks.len() as u64) as usize;
                while blocks.len() <= i {
                    blocks.push(Value::Null);
                    partial.push(String::new());
                }
                blocks[i] = d["content_block"].clone();
                if blocks[i]["type"] == "tool_use"
                    && let Some(input) = blocks[i].get("input").filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
                {
                    partial[i] = input.to_string();
                }
            }
            "content_block_delta" => {
                let i = d["index"].as_u64().unwrap_or(0) as usize;
                if i >= blocks.len() {
                    continue;
                }
                let delta = &d["delta"];
                let append = |b: &mut Value, key: &str, piece: &str| {
                    let cur = b[key].as_str().unwrap_or("").to_string();
                    b[key] = Value::String(cur + piece);
                };
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        let t = s(&delta["text"]);
                        append(&mut blocks[i], "text", &t);
                        on_event(StreamEvent::Text(t));
                    }
                    Some("thinking_delta") => {
                        let t = s(&delta["thinking"]);
                        append(&mut blocks[i], "thinking", &t);
                        on_event(StreamEvent::Reasoning(t));
                    }
                    Some("signature_delta") => append(&mut blocks[i], "signature", &s(&delta["signature"])),
                    Some("input_json_delta") => partial[i].push_str(delta["partial_json"].as_str().unwrap_or("")),
                    _ => {}
                }
            }
            "content_block_stop" => {
                let i = d["index"].as_u64().unwrap_or(0) as usize;
                if i >= blocks.len() {
                    continue;
                }
                match blocks[i]["type"].as_str() {
                    Some("tool_use") => {
                        let raw = partial[i].trim();
                        blocks[i]["input"] = if raw.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_str(raw).unwrap_or_else(|_| json!({"_unparsed_input": raw}))
                        };
                    }
                    Some("thinking") => on_event(StreamEvent::ReasoningDone),
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(r) = d["delta"]["stop_reason"].as_str() {
                    stop = Some(r.to_string());
                }
                if !d["delta"]["stop_details"].is_null() {
                    stop_details = d["delta"]["stop_details"].clone();
                }
                if let Some(m) = d["usage"].as_object() {
                    for (k, v) in m {
                        if !v.is_null() {
                            usage[k] = v.clone();
                        }
                    }
                }
            }
            "message_stop" => {
                stopped = true;
                break;
            }
            "error" => {
                let code = d["error"]["type"].as_str().map(str::to_string);
                return Err(CallError::Stream { code, body: data, retry_after: None });
            }
            _ => {}
        }
    }
    if stop.is_none() {
        let why =
            if stopped { "message_stop came without a stop reason" } else { "the stream ended before message_stop" };
        return Err(CallError::Interrupted(why.into()));
    }
    let blocks = blocks.into_iter().filter(|b| !b.is_null()).collect();
    Ok(finish(blocks, model, &usage, stop, stop_details))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_points_mark_the_end_and_earlier_requests() {
        let msgs: Vec<Value> = (0..6)
            .map(|i| json!({"role": if i % 2 == 0 {"user"} else {"assistant"}, "content": [{"type": "text", "text": format!("m{i}")}]}))
            .collect();
        assert_eq!(cache_points(&[2, 4], &msgs), vec![1, 3, 5]);
        assert_eq!(cache_points(&[], &msgs), vec![5]);
    }

    #[test]
    fn sendable_drops_what_the_api_rejects() {
        let items = vec![
            json!({"role": "user", "content": [{"type": "text", "text": "hi"}]}),
            json!({"role": "assistant", "content": [{"type": "thinking", "thinking": "x"}, {"type": "text", "text": ""}]}),
            json!({"role": "assistant", "content": [{"type": "thinking", "thinking": "x", "signature": "s"}, {"type": "text", "text": "ok"}]}),
        ];
        let out = sendable(&items);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn pairs_missing_tool_results() {
        let mut items = vec![
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "bash", "input": {}}]}),
            json!({"role": "user", "content": [{"type": "text", "text": "next"}]}),
        ];
        assert_eq!(pair_calls(&mut items, "lost"), 1);
        assert_eq!(items[1]["content"][0]["tool_use_id"], "t1");
        assert!(open_calls(&items).is_empty());
    }
}
