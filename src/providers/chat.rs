//! OpenAI-compatible Chat Completions (gateways, OpenRouter, Gemini, DeepSeek, vLLM, Ollama, ...). The transcript is
//! the `messages` list without the system message, which comes from prompt.md.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::sse::Body;
use super::{CallError, Part, Prepared, Request, Response, StreamEvent, ToolCall, Usage, plain, read_image_path, s, u};

pub const IMAGE_PART: &str = "an image_url part";

const INTERLEAVED_HOSTS: [&str; 12] = [
    "deepseek.com",
    "moonshot.ai",
    "moonshot.cn",
    "kimi.ai",
    "kimi.com",
    "bigmodel.cn",
    "z.ai",
    "minimax.io",
    "minimax.cn",
    "minimaxi.com",
    "aliyuncs.com",
    "qwencloud.com",
];
const REASONING_FIELDS: [&str; 3] = ["reasoning_content", "reasoning", "reasoning_details"];

pub fn user(parts: &[Part]) -> Value {
    if parts.iter().all(|p| matches!(p, Part::Text(_))) {
        let text: String = parts.iter().map(|p| if let Part::Text(t) = p { t.as_str() } else { "" }).collect();
        return json!({"role": "user", "content": text});
    }
    let content: Vec<Value> = parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => json!({"type": "text", "text": t}),
            Part::Image(url) => json!({"type": "image_url", "image_url": {"url": url}}),
        })
        .collect();
    json!({"role": "user", "content": content})
}

pub fn note(text: &str) -> Value {
    json!({"role": "user", "content": text})
}

pub fn tool_result(call_id: &str, output: &str) -> Value {
    json!({"role": "tool", "tool_call_id": call_id, "content": output})
}

pub fn digest(resp: &Response, keep_reasoning: bool) -> (Vec<Value>, Vec<ToolCall>, String) {
    let mut msg =
        if resp.output.is_object() { resp.output.clone() } else { json!({"role": "assistant", "content": ""}) };
    if !keep_reasoning && let Some(m) = msg.as_object_mut() {
        for k in REASONING_FIELDS {
            m.remove(k);
        }
    }
    let calls = msg["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| ToolCall {
            call_id: s(&c["id"]),
            name: s(&c["function"]["name"]),
            arguments: c["function"]["arguments"].as_str().filter(|a| !a.is_empty()).unwrap_or("{}").to_string(),
            invalid: None,
        })
        .collect();
    let text = plain(&msg["content"]);
    (vec![msg], calls, text)
}

pub fn open_calls(items: &[Value]) -> Vec<String> {
    let answered: HashSet<String> =
        items.iter().filter(|i| i["role"] == "tool").map(|i| s(&i["tool_call_id"])).collect();
    items
        .iter()
        .filter(|i| i["role"] == "assistant")
        .flat_map(|i| i["tool_calls"].as_array().into_iter().flatten())
        .map(|c| s(&c["id"]))
        .filter(|id| !answered.contains(id))
        .collect()
}

/// Missing tool messages go right after their assistant message, which must be followed by tool messages.
pub fn pair_calls(items: &mut Vec<Value>, text: &str) -> usize {
    let missing: HashSet<String> = open_calls(items).into_iter().collect();
    let mut added = 0;
    let mut i = 0;
    while i < items.len() {
        let ids: Vec<String> = if items[i]["role"] == "assistant" {
            items[i]["tool_calls"].as_array().into_iter().flatten().map(|c| s(&c["id"])).collect()
        } else {
            vec![]
        };
        let new: Vec<Value> = ids.iter().filter(|id| missing.contains(*id)).map(|id| tool_result(id, text)).collect();
        let n = new.len();
        for (j, m) in new.into_iter().enumerate() {
            items.insert(i + 1 + j, m);
        }
        added += n;
        i += 1 + n;
    }
    added
}

pub fn strip_reasoning(items: &mut [Value]) -> usize {
    let mut removed = 0;
    for it in items.iter_mut() {
        if let Some(m) = it.as_object_mut() {
            for k in REASONING_FIELDS {
                if m.remove(k).is_some() {
                    removed += 1;
                }
            }
        }
    }
    removed
}

fn target(api_base: &str, model: &str) -> (String, String) {
    let host = reqwest::Url::parse(api_base).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default();
    let slug = model.to_lowercase().rsplit('/').next().unwrap_or("").split('@').next().unwrap_or("").to_string();
    (host, slug)
}

/// (send earlier reasoning back, fill an empty one on tool-call turns). DeepSeek, Kimi, GLM, MiniMax and Qwen expect
/// `reasoning_content` back during tool-call turns; generic servers often reject unknown fields.
fn sends_reasoning(setting: &Value, host: &str, slug: &str, items: &[Value]) -> (bool, bool) {
    let interleaved = INTERLEAVED_HOSTS.iter().any(|h| host.ends_with(h))
        || ["deepseek-", "kimi-k", "glm-", "minimax-m", "qwen3", "qwq"].iter().any(|p| slug.starts_with(p))
        || items.iter().any(|i| i.get("reasoning_details").is_some_and(|v| !v.is_null()));
    let fill_empty = ["deepseek.com", "moonshot.ai", "moonshot.cn", "kimi.ai", "kimi.com", "bigmodel.cn", "z.ai"]
        .iter()
        .any(|h| host.ends_with(h))
        || ["deepseek-reasoner", "deepseek-v4", "kimi-k", "glm-"].iter().any(|p| slug.starts_with(p));
    match setting {
        Value::Bool(true) => (true, fill_empty),
        Value::Bool(false) => (false, false),
        Value::String(v) if matches!(v.as_str(), "true" | "on" | "always") => (true, fill_empty),
        Value::String(v) if matches!(v.as_str(), "false" | "off" | "never") => (false, false),
        _ => (interleaved || host.contains("openrouter.ai"), fill_empty),
    }
}

/// The provider's field names for the effort, without changing its level. `request_extra` overrides these.
fn effort_fields(effort: Option<&str>, host: &str, slug: &str) -> Vec<(&'static str, Value)> {
    let Some(eff) = effort else { return vec![] };
    let off = matches!(eff, "none" | "off");
    if host.contains("openrouter.ai") {
        return vec![("reasoning", json!({"effort": if off { "none" } else { eff }}))];
    }
    if host.ends_with("deepseek.com") || slug.starts_with("deepseek-reasoner") || slug.starts_with("deepseek-v4") {
        if off {
            return vec![("thinking", json!({"type": "disabled"}))];
        }
        let mut out = vec![("thinking", json!({"type": "enabled"}))];
        if slug.starts_with("deepseek-v4") {
            out.push(("reasoning_effort", json!(eff)));
        }
        return out;
    }
    let reasoning_models =
        ["o1", "o3", "o4", "gpt-5", "gpt-6", "gemini-2.5", "gemini-3", "gemini-4", "grok-4", "qwen3", "kimi-k3"];
    if host.contains("generativelanguage.googleapis.com") || reasoning_models.iter().any(|p| slug.starts_with(p)) {
        if off && host.contains("generativelanguage.googleapis.com") {
            return vec![];
        }
        return vec![("reasoning_effort", json!(eff))];
    }
    vec![]
}

fn normalize_images(content: &Value, workdir: &str) -> Value {
    let Value::Array(parts) = content else { return content.clone() };
    Value::Array(
        parts
            .iter()
            .map(|b| match b["type"].as_str() {
                Some("image_url") if b["image_url"]["url"].as_str().is_some_and(|u| !u.is_empty()) => b.clone(),
                Some("image_url" | "input_image" | "image") => {
                    let raw_url = b["image_url"].as_str().map(str::to_string).or_else(|| {
                        let src = &b["source"];
                        match src["type"].as_str() {
                            Some("url") => src["url"].as_str().map(str::to_string),
                            Some("base64") => {
                                Some(format!("data:{};base64,{}", s(&src["media_type"]), s(&src["data"])))
                            }
                            _ => None,
                        }
                    });
                    let url = match raw_url {
                        Some(url) => Ok(url),
                        None => read_image_path(b["path"].as_str().unwrap_or(""), workdir),
                    };
                    match url {
                        Ok(url) => json!({"type": "image_url", "image_url": {"url": url}}),
                        Err(why) => json!({"type": "text", "text": format!("[harness] image not sent: {why}")}),
                    }
                }
                _ => b.clone(),
            })
            .collect(),
    )
}

pub fn prepare(req: &Request) -> Result<Prepared, CallError> {
    let cfg = req.cfg;
    let base = cfg.api_base();
    if base.is_empty() {
        return Err(CallError::Status {
            status: 400,
            body: json!({"error": {"message": "openai-chat needs api_base, e.g. https://openrouter.ai/api/v1 or your gateway's URL"}}).to_string(),
            retry_after: None,
        });
    }
    let (host, slug) = target(&base, &cfg.model);
    let (send_reasoning, fill_empty) = sends_reasoning(&cfg.send_reasoning, &host, &slug, req.items);
    let mut messages = vec![json!({"role": "system", "content": req.prompt})];
    for it in req.items {
        match it["role"].as_str() {
            Some("assistant") => {
                let mut m = it.clone();
                if !send_reasoning && let Some(o) = m.as_object_mut() {
                    for k in REASONING_FIELDS {
                        o.remove(k);
                    }
                }
                let has_reasoning = REASONING_FIELDS.iter().any(|k| m.get(*k).is_some_and(|v| !v.is_null()));
                let has_calls = m["tool_calls"].as_array().is_some_and(|c| !c.is_empty());
                let empty = m["content"].is_null() || m["content"] == json!("");
                if empty && !has_calls && !(send_reasoning && has_reasoning) {
                    continue;
                }
                if m["content"].is_null() {
                    m["content"] = json!("");
                }
                if send_reasoning && fill_empty && has_calls && m.get("reasoning_content").is_none() {
                    m["reasoning_content"] = json!(s(&m["reasoning"]));
                }
                messages.push(m);
            }
            Some("tool") => {
                let mut m = it.clone();
                m["content"] = json!(plain(&it["content"]));
                messages.push(m);
            }
            _ => {
                let mut m = it.clone();
                if m["content"].is_array() {
                    m["content"] = normalize_images(&it["content"], &cfg.workdir);
                }
                messages.push(m);
            }
        }
    }
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|t| json!({"type": "function", "function": {"name": t["name"], "description": t["description"], "parameters": t["parameters"]}}))
        .collect();
    let model = super::deployment(&cfg.model, cfg.accounts.as_ref());
    let mut body = json!({"model": model, "messages": messages, "tools": tools, "stream": cfg.stream});
    if tools.is_empty() {
        body.as_object_mut().map(|m| m.remove("tools"));
    }
    if cfg.stream {
        body["stream_options"] = json!({"include_usage": true});
    }
    if let Some(n) = cfg.max_output_tokens {
        let key = if ["o1", "o3", "o4", "gpt-5", "gpt-6"].iter().any(|p| slug.starts_with(p)) {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body[key] = json!(n);
    }
    for (k, v) in effort_fields(cfg.request_effort().as_deref(), &host, &slug) {
        body[k] = v;
    }
    Ok(Prepared {
        url: format!("{}/chat/completions", base.trim_end_matches('/')),
        headers: Vec::new(),
        wire: body.clone(),
        body,
        key: "messages",
        cache_points: Vec::new(),
    })
}

fn usage_of(us: &Value) -> Usage {
    let details = &us["prompt_tokens_details"];
    Usage {
        input_tokens: u(&us["prompt_tokens"]),
        cached_tokens: details["cached_tokens"].as_u64().unwrap_or_else(|| u(&us["prompt_cache_hit_tokens"])),
        cache_write_tokens: u(&details["cache_write_tokens"]),
        output_tokens: u(&us["completion_tokens"]),
        reasoning_tokens: u(&us["completion_tokens_details"]["reasoning_tokens"]),
        cost_usd: us["cost"].as_f64(),
    }
}

fn response(msg: Value, usage: Usage, model: Option<String>, finish: Option<&str>, refused: bool) -> Response {
    let length = finish == Some("length");
    Response {
        output: msg,
        usage,
        incomplete: length,
        incomplete_details: length.then(|| json!({"reason": "length"})),
        refusal: (refused || finish == Some("content_filter")).then(|| json!({"type": "refusal"})),
        stop_reason: finish.map(str::to_string),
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
            if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                let code = err["code"].as_str().or(err["type"].as_str()).map(str::to_string);
                return Err(CallError::Stream { code, body: json!({"error": err}).to_string(), retry_after: None });
            }
            let choice = &v["choices"][0];
            if !choice["message"].is_object() || choice["finish_reason"].is_null() {
                return Err(CallError::Interrupted(format!(
                    "the API returned an unfinished response: {}",
                    crate::util::clip(&v.to_string(), 500)
                )));
            }
            let m = &choice["message"];
            let mut msg = json!({"role": "assistant", "content": m["content"].as_str().unwrap_or("")});
            if m["tool_calls"].is_array() {
                msg["tool_calls"] = m["tool_calls"].clone();
            }
            if let Some(r) = m["reasoning_content"].as_str().or(m["reasoning"].as_str()) {
                msg["reasoning_content"] = json!(r);
            }
            if !m["reasoning_details"].is_null() {
                msg["reasoning_details"] = m["reasoning_details"].clone();
            }
            let refused = m["refusal"].as_str().is_some_and(|r| !r.is_empty());
            return Ok(response(
                msg,
                usage_of(&v["usage"]),
                v["model"].as_str().map(str::to_string),
                choice["finish_reason"].as_str(),
                refused,
            ));
        }
        Body::Sse(sse) => sse,
    };
    let (mut content, mut reasoning) = (String::new(), String::new());
    let mut reasoning_details: Vec<Value> = Vec::new();
    let mut calls: BTreeMap<u64, Value> = BTreeMap::new();
    let mut usage = json!({});
    let mut model: Option<String> = None;
    let mut finish: Option<String> = None;
    let (mut done, mut started_reasoning, mut refused) = (false, false, false);
    while let Some((_event, data)) = sse.next(cancel).await? {
        if data.trim() == "[DONE]" {
            done = true;
            break;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(&data) else { continue };
        if let Some(err) = chunk.get("error").filter(|e| !e.is_null()) {
            let code = err["code"].as_str().or(err["type"].as_str()).map(str::to_string);
            return Err(CallError::Stream { code, body: json!({"error": err}).to_string(), retry_after: None });
        }
        if let Some(m) = chunk["model"].as_str() {
            model = Some(m.to_string());
        }
        if chunk["usage"].is_object() {
            usage = chunk["usage"].clone();
        }
        for choice in chunk["choices"].as_array().into_iter().flatten() {
            let delta = &choice["delta"];
            refused |= delta["refusal"].as_str().is_some_and(|r| !r.is_empty());
            if let Some(list) = delta["reasoning_details"].as_array() {
                reasoning_details.extend(list.iter().cloned());
            }
            if let Some(piece) = delta["reasoning_content"].as_str().or(delta["reasoning"].as_str())
                && !piece.is_empty()
            {
                started_reasoning = true;
                reasoning.push_str(piece);
                on_event(StreamEvent::Reasoning(piece.to_string()));
            }
            if let Some(piece) = delta["content"].as_str()
                && !piece.is_empty()
            {
                content.push_str(piece);
                on_event(StreamEvent::Text(piece.to_string()));
            }
            for tc in delta["tool_calls"].as_array().into_iter().flatten() {
                let index = tc["index"].as_u64().unwrap_or(calls.len() as u64);
                let slot = calls.entry(index).or_insert_with(
                    || json!({"id": null, "type": "function", "function": {"name": "", "arguments": ""}}),
                );
                if let Some(id) = tc["id"].as_str().filter(|i| !i.is_empty()) {
                    slot["id"] = json!(id);
                }
                for key in ["name", "arguments"] {
                    if let Some(piece) = tc["function"][key].as_str() {
                        let cur = s(&slot["function"][key]);
                        slot["function"][key] = json!(cur + piece);
                    }
                }
                // Vendor fields on tool calls (e.g. Gemini's thought signatures) must go back as they came.
                if let Some(m) = tc.as_object() {
                    for (k, v) in m {
                        if !matches!(k.as_str(), "index" | "id" | "type" | "function") && !v.is_null() {
                            slot[k] = v.clone();
                        }
                    }
                }
            }
            if let Some(f) = choice["finish_reason"].as_str() {
                finish = Some(f.to_string());
            }
        }
    }
    if !done && finish.is_none() {
        return Err(CallError::Interrupted("the stream ended before its final chunk".into()));
    }
    if started_reasoning {
        on_event(StreamEvent::ReasoningDone);
    }
    let mut msg = json!({"role": "assistant", "content": if content.is_empty() && calls.is_empty() { Value::Null } else { json!(content) }});
    if !calls.is_empty() {
        let list: Vec<Value> = calls
            .into_values()
            .enumerate()
            .map(|(n, mut c)| {
                if c["id"].is_null() {
                    c["id"] = json!(format!("call_{n}"));
                }
                c
            })
            .collect();
        msg["tool_calls"] = Value::Array(list);
    }
    if !reasoning.is_empty() {
        msg["reasoning_content"] = json!(reasoning);
    }
    if !reasoning_details.is_empty() {
        msg["reasoning_details"] = Value::Array(reasoning_details);
    }
    Ok(response(msg, usage_of(&usage), model, finish.as_deref(), refused))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_tool_messages_after_the_assistant_message() {
        let mut items = vec![
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "a"}, {"id": "b"}]}),
            json!({"role": "tool", "tool_call_id": "a", "content": "ok"}),
            json!({"role": "user", "content": "next"}),
        ];
        assert_eq!(pair_calls(&mut items, "lost"), 1);
        assert_eq!(items[1]["tool_call_id"], "b");
        assert!(open_calls(&items).is_empty());
    }

    #[test]
    fn effort_uses_each_vendors_field() {
        assert_eq!(effort_fields(Some("high"), "openrouter.ai", "x")[0].0, "reasoning");
        assert_eq!(effort_fields(Some("high"), "api.example.com", "gpt-6.1-sol")[0].0, "reasoning_effort");
        assert!(effort_fields(Some("high"), "localhost", "llama-3").is_empty());
    }
}
