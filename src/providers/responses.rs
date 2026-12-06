//! OpenAI Responses API. The transcript is the `input` item list.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::sse::Body;
use super::{CallError, Part, Prepared, Request, Response, StreamEvent, ToolCall, Usage, plain, read_image_path, s, u};

pub const IMAGE_PART: &str = "an input_image part";

pub fn user(parts: &[Part]) -> Value {
    let content: Vec<Value> = parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => json!({"type": "input_text", "text": t}),
            Part::Image(url) => json!({"type": "input_image", "image_url": url, "detail": "auto"}),
        })
        .collect();
    json!({"type": "message", "role": "user", "content": content})
}

pub fn note(text: &str) -> Value {
    json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": text}]})
}

pub fn tool_result(call_id: &str, output: &str) -> Value {
    json!({"type": "function_call_output", "call_id": call_id, "output": output})
}

fn pick(it: &Value, keys: &[&str]) -> Value {
    let mut m = Map::new();
    for k in keys {
        if let Some(v) = it.get(*k).filter(|v| !v.is_null()) {
            m.insert((*k).to_string(), v.clone());
        }
    }
    Value::Object(m)
}

pub fn digest(resp: &Response, keep_reasoning: bool) -> (Vec<Value>, Vec<ToolCall>, String) {
    let mut kept = Vec::new();
    let mut calls = Vec::new();
    let mut text = String::new();
    for it in resp.output.as_array().into_iter().flatten() {
        match it["type"].as_str() {
            Some("reasoning") => {
                if keep_reasoning && it.get("encrypted_content").is_some_and(|v| !v.is_null()) {
                    kept.push(pick(it, &["type", "id", "summary", "encrypted_content", "content"]));
                }
            }
            Some("message") if it["role"] == "user" => kept.push(it.clone()),
            Some("message") => {
                let mut m = Map::new();
                m.insert("type".into(), json!("message"));
                m.insert("role".into(), it.get("role").cloned().unwrap_or(json!("assistant")));
                if let Some(id) = it.get("id").filter(|v| !v.is_null()) {
                    m.insert("id".into(), id.clone());
                }
                m.insert("content".into(), it.get("content").cloned().unwrap_or(json!([])));
                kept.push(Value::Object(m));
                text += &plain(&it["content"]);
            }
            Some("function_call") => {
                kept.push(pick(it, &["type", "id", "call_id", "name", "arguments"]));
                calls.push(ToolCall {
                    call_id: s(&it["call_id"]),
                    name: s(&it["name"]),
                    arguments: it["arguments"].as_str().unwrap_or("{}").to_string(),
                    invalid: None,
                });
            }
            _ => kept.push(it.clone()),
        }
    }
    (kept, calls, text)
}

pub fn open_calls(items: &[Value]) -> Vec<String> {
    let answered: HashSet<String> =
        items.iter().filter(|i| i["type"] == "function_call_output").map(|i| s(&i["call_id"])).collect();
    items
        .iter()
        .filter(|i| i["type"] == "function_call")
        .map(|i| s(&i["call_id"]))
        .filter(|c| !answered.contains(c))
        .collect()
}

/// Each missing output goes after the run of calls and outputs its call belongs to.
pub fn pair_calls(items: &mut Vec<Value>, text: &str) -> usize {
    let have: HashSet<String> =
        items.iter().filter(|i| i["type"] == "function_call_output").map(|i| s(&i["call_id"])).collect();
    let mut out = Vec::with_capacity(items.len());
    let mut pending: Vec<String> = Vec::new();
    let mut added = 0;
    let sentinel = Value::Null;
    for it in items.iter().chain(std::iter::once(&sentinel)) {
        let kind = it["type"].as_str().unwrap_or("");
        if !pending.is_empty() && kind != "function_call" && kind != "function_call_output" {
            for c in pending.drain(..) {
                out.push(tool_result(&c, text));
                added += 1;
            }
        }
        if it.is_null() {
            break;
        }
        out.push(it.clone());
        if kind == "function_call" && !have.contains(&s(&it["call_id"])) {
            pending.push(s(&it["call_id"]));
        }
    }
    *items = out;
    added
}

pub fn strip_reasoning(items: &mut Vec<Value>) -> usize {
    let before = items.len();
    items.retain(|it| it["type"] != "reasoning");
    before - items.len()
}

const UNSENT_ID: [&str; 3] = ["message", "reasoning", "function_call"];

/// What of the transcript goes out. With store=false a reasoning item verifies only by its encrypted content, so one
/// without it would fail every later request; it stays in the transcript. Output item IDs are not sent: nothing refers
/// to them, and a pooled upstream rejects an ID minted on another connection.
fn sendable(items: &[Value], workdir: &str) -> Vec<Value> {
    items
        .iter()
        .filter(|it| !(it["type"] == "reasoning" && it.get("encrypted_content").is_none_or(Value::is_null)))
        .map(|it| {
            let mut it = it.clone();
            if UNSENT_ID.contains(&it["type"].as_str().unwrap_or(""))
                && let Some(m) = it.as_object_mut()
            {
                m.remove("id");
            }
            if let Some(Value::Array(content)) = it.get_mut("content") {
                for part in content.iter_mut() {
                    if part["type"] == "input_image" && part.get("image_url").is_none_or(|v| !v.is_string()) {
                        let raw = part["path"].as_str().unwrap_or("").to_string();
                        *part = match read_image_path(&raw, workdir) {
                            Ok(url) => json!({"type": "input_image", "image_url": url, "detail": "auto"}),
                            Err(why) => {
                                json!({"type": "input_text", "text": format!("[harness] image not sent: {why}")})
                            }
                        };
                    }
                }
            }
            it
        })
        .collect()
}

pub fn prepare(req: &Request) -> Prepared {
    let cfg = req.cfg;
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"type": "function", "name": t["name"], "description": t["description"], "parameters": t["parameters"]}))
        .collect();
    let mut body = json!({
        "model": super::deployment(&cfg.model, cfg.accounts.as_ref()),
        "instructions": req.prompt,
        "input": sendable(req.items, &cfg.workdir),
        "tools": tools,
        "parallel_tool_calls": cfg.parallel_tool_calls,
        "store": false,
        "stream": cfg.stream,
    });
    if req.tools.is_empty()
        && let Some(m) = body.as_object_mut()
    {
        m.remove("tools");
        m.remove("parallel_tool_calls");
    }
    if let Some(effort) = &cfg.reasoning_effort {
        body["reasoning"] = json!({"effort": effort});
        body["include"] = json!(["reasoning.encrypted_content"]);
        if let Some(summary) = &cfg.reasoning_summary {
            body["reasoning"]["summary"] = json!(summary);
        }
    }
    if let Some(tier) = &cfg.service_tier {
        body["service_tier"] = json!(tier);
    }
    if cfg.prompt_cache_key {
        body["prompt_cache_key"] = json!(req.session_id);
    }
    if let Some(n) = cfg.max_output_tokens {
        body["max_output_tokens"] = json!(n);
    }
    Prepared {
        url: format!("{}/responses", cfg.api_base().trim_end_matches('/')),
        headers: Vec::new(),
        wire: body.clone(),
        body,
        key: "input",
        cache_points: Vec::new(),
    }
}

fn normalize(fin: Value) -> Response {
    let us = &fin["usage"];
    let usage = Usage {
        input_tokens: u(&us["input_tokens"]),
        cached_tokens: u(&us["input_tokens_details"]["cached_tokens"]),
        cache_write_tokens: u(&us["input_tokens_details"]["cache_write_tokens"]),
        output_tokens: u(&us["output_tokens"]),
        reasoning_tokens: u(&us["output_tokens_details"]["reasoning_tokens"]),
        cost_usd: us["cost_usd"].as_f64(),
    };
    let output = fin.get("output").filter(|o| o.is_array()).cloned().unwrap_or(json!([]));
    let refused = output.as_array().into_iter().flatten().any(|it| {
        it["type"] == "message" && it["content"].as_array().is_some_and(|c| c.iter().any(|p| p["type"] == "refusal"))
    });
    Response {
        usage,
        incomplete: fin["status"] == "incomplete",
        incomplete_details: fin.get("incomplete_details").filter(|v| !v.is_null()).cloned(),
        refusal: refused.then(|| json!({"type": "refusal"})),
        stop_reason: None,
        model: fin["model"].as_str().map(str::to_string),
        output,
        latency_s: 0.0,
    }
}

fn stream_failure(err: &Value, body: String) -> CallError {
    let retry_after = err["retry_after_ms"].as_f64().map(|ms| ms / 1000.0);
    let code = err["code"].as_str().or(err["type"].as_str()).map(str::to_string);
    CallError::Stream { code, body, retry_after }
}

pub async fn read(
    body: Body,
    cancel: &CancellationToken,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> Result<Response, CallError> {
    let mut sse = match body {
        Body::Json(v) => {
            if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                return Err(stream_failure(err, json!({"error": err}).to_string()));
            }
            let finished = matches!(v["status"].as_str(), Some("completed" | "incomplete"));
            if !finished || !v.get("output").is_none_or(Value::is_array) {
                return Err(CallError::Interrupted(format!(
                    "the API returned an unfinished response: {}",
                    crate::util::clip(&v.to_string(), 500)
                )));
            }
            return Ok(normalize(v));
        }
        Body::Sse(sse) => sse,
    };
    let mut items: Vec<(i64, Value)> = Vec::new();
    while let Some((event, data)) = sse.next(cancel).await? {
        if data.trim() == "[DONE]" {
            break;
        }
        let Ok(d) = serde_json::from_str::<Value>(&data) else { continue };
        let kind = d["type"].as_str().map(str::to_string).or(event).unwrap_or_default();
        match kind.as_str() {
            "response.output_text.delta" => on_event(StreamEvent::Text(s(&d["delta"]))),
            "response.reasoning_summary_text.delta" => on_event(StreamEvent::Reasoning(s(&d["delta"]))),
            "response.reasoning_summary_part.done" => on_event(StreamEvent::ReasoningDone),
            "response.output_item.done" if d["item"].is_object() => {
                let index = d["output_index"].as_i64().unwrap_or(items.len() as i64);
                items.push((index, d["item"].clone()));
            }
            "response.completed" | "response.incomplete" => {
                let mut fin = d["response"].clone();
                if !fin.is_object() {
                    fin = json!({});
                }
                if fin.get("status").is_none_or(Value::is_null) {
                    fin["status"] = json!(if kind == "response.completed" { "completed" } else { "incomplete" });
                }
                if !items.is_empty() {
                    items.sort_by_key(|p| p.0);
                    fin["output"] = Value::Array(items.into_iter().map(|p| p.1).collect());
                }
                return Ok(normalize(fin));
            }
            "response.failed" => {
                let err = d["response"]["error"].clone();
                return Err(stream_failure(&err, json!({"error": err}).to_string()));
            }
            "error" => {
                let err = if d["error"].is_object() { d["error"].clone() } else { d.clone() };
                return Err(stream_failure(&err, data));
            }
            _ => {}
        }
    }
    Err(CallError::Interrupted("the stream ended before response.completed".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_missing_outputs_after_their_run() {
        let mut items = vec![
            json!({"type": "function_call", "call_id": "a", "name": "bash", "arguments": "{}"}),
            json!({"type": "function_call", "call_id": "b", "name": "bash", "arguments": "{}"}),
            json!({"type": "function_call_output", "call_id": "a", "output": "ok"}),
            json!({"type": "message", "role": "developer", "content": []}),
        ];
        assert_eq!(open_calls(&items), vec!["b".to_string()]);
        assert_eq!(pair_calls(&mut items, "lost"), 1);
        assert_eq!(items[3]["call_id"], "b");
        assert_eq!(items[4]["role"], "developer");
        assert!(open_calls(&items).is_empty());
    }

    #[test]
    fn digest_keeps_encrypted_reasoning_and_calls() {
        let resp = Response {
            output: json!([
                {"type": "reasoning", "id": "r1", "summary": [], "encrypted_content": "xyz"},
                {"type": "reasoning", "id": "r2", "summary": []},
                {"type": "message", "role": "assistant", "id": "m1", "content": [{"type": "output_text", "text": "hi"}]},
                {"type": "function_call", "id": "f1", "call_id": "c1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}
            ]),
            ..Default::default()
        };
        let (items, calls, text) = digest(&resp, true);
        assert_eq!(items.len(), 3);
        assert_eq!(text, "hi");
        assert_eq!(calls[0].call_id, "c1");
        let sent = sendable(&items, ".");
        assert!(sent.iter().all(|i| i.get("id").is_none()));
    }
}
