//! Moving a session between APIs (a `/model` pick that another API serves): the transcript is converted through the
//! Responses format. Earlier reasoning only verifies for the model that wrote it, so it is left out.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::{Provider, chat, data_url, plain, s};
use crate::util::sha_hex;

const OTHER_URL_IMAGE: &str =
    "[harness] an image that was not inline data was left out when the transcript changed format";

/// Anthropic rejects tool_use IDs outside `^[a-zA-Z0-9_-]{1,64}$`.
fn anthropic_id(raw: &str, map: &mut HashMap<String, String>) -> String {
    if let Some(id) = map.get(raw) {
        return id.clone();
    }
    let valid =
        !raw.is_empty() && raw.len() <= 64 && raw.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let id = if valid && !map.values().any(|v| v == raw) {
        raw.to_string()
    } else {
        let stem: String = raw
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .take(48)
            .collect();
        let stem = stem.trim_matches('_');
        let stem = if stem.is_empty() { "call" } else { stem };
        format!("{stem}_{}", &sha_hex(raw.as_bytes())[..12]).chars().take(64).collect()
    };
    map.insert(raw.to_string(), id.clone());
    id
}

fn anthropic_parts(content: &Value) -> Vec<Value> {
    match content {
        Value::String(t) if !t.is_empty() => vec![json!({"type": "text", "text": t})],
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p["type"].as_str() {
                Some("input_text" | "output_text" | "text") if p["text"].as_str().is_some_and(|t| !t.is_empty()) => {
                    Some(json!({"type": "text", "text": p["text"]}))
                }
                Some("refusal") if p["refusal"].is_string() => Some(json!({"type": "text", "text": p["refusal"]})),
                Some("input_image" | "image_url") => {
                    let url = p["image_url"].as_str().map(str::to_string).unwrap_or_else(|| s(&p["image_url"]["url"]));
                    Some(match data_url(&url) {
                        Some((media, data)) => {
                            json!({"type": "image", "source": {"type": "base64", "media_type": media, "data": data}})
                        }
                        None => json!({"type": "text", "text": OTHER_URL_IMAGE}),
                    })
                }
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

pub fn to_anthropic(items: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut ids = HashMap::new();
    let push = |out: &mut Vec<Value>, role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        if role == "assistant" && out.last().is_some_and(|m| m["role"] == "assistant") {
            if let Some(Value::Array(c)) = out.last_mut().and_then(|m| m.get_mut("content")) {
                c.extend(blocks);
            }
        } else {
            out.push(json!({"role": role, "content": blocks}));
        }
    };
    for it in items {
        match (it["type"].as_str(), it["role"].as_str()) {
            (Some("function_call"), _) => {
                let input: Value = serde_json::from_str(it["arguments"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
                let input = if input.is_object() { input } else { json!({}) };
                let id = anthropic_id(&s(&it["call_id"]), &mut ids);
                push(
                    &mut out,
                    "assistant",
                    vec![json!({"type": "tool_use", "id": id, "name": it["name"], "input": input})],
                );
            }
            (Some("function_call_output"), _) => {
                let id = anthropic_id(&s(&it["call_id"]), &mut ids);
                let content = match &it["output"] {
                    Value::String(t) => json!(t),
                    other => json!(anthropic_parts(other)),
                };
                push(&mut out, "user", vec![json!({"type": "tool_result", "tool_use_id": id, "content": content})]);
            }
            (Some("reasoning"), _) => {}
            (_, Some("developer" | "system")) => {
                push(&mut out, "user", vec![json!({"type": "text", "text": plain(&it["content"])})]);
            }
            (_, Some(role @ ("user" | "assistant"))) => push(&mut out, role, anthropic_parts(&it["content"])),
            _ => {}
        }
    }
    out
}

fn responses_parts(blocks: &[Value]) -> Vec<Value> {
    blocks
        .iter()
        .filter_map(|b| match b["type"].as_str() {
            Some("text" | "input_text" | "output_text") if b["text"].as_str().is_some_and(|t| !t.is_empty()) => {
                Some(json!({"type": "input_text", "text": b["text"]}))
            }
            Some("image") => {
                let src = &b["source"];
                Some(if src["type"] == "base64" {
                    json!({"type": "input_image", "image_url": format!("data:{};base64,{}", s(&src["media_type"]), s(&src["data"]))})
                } else {
                    json!({"type": "input_text", "text": OTHER_URL_IMAGE})
                })
            }
            Some("image_url") => {
                let url = b["image_url"]["url"].as_str().or(b["image_url"].as_str()).unwrap_or("");
                (!url.is_empty()).then(|| json!({"type": "input_image", "image_url": url}))
            }
            Some("input_image") if b["image_url"].is_string() => Some(json!({"type": "input_image", "image_url": b["image_url"]})),
            _ => None,
        })
        .collect()
}

pub fn anthropic_to_responses(items: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for it in items {
        let blocks: Vec<Value> = match &it["content"] {
            Value::String(t) => vec![json!({"type": "text", "text": t})],
            Value::Array(c) => c.clone(),
            _ => vec![],
        };
        match it["role"].as_str() {
            Some("system") => out.push(json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": plain(&it["content"])}]})),
            Some("assistant") => {
                let mut texts = Vec::new();
                for b in &blocks {
                    if b["type"] == "text" && b["text"].as_str().is_some_and(|t| !t.is_empty()) {
                        texts.push(json!({"type": "output_text", "text": b["text"]}));
                    } else if b["type"] == "tool_use" {
                        if !texts.is_empty() {
                            out.push(json!({"type": "message", "role": "assistant", "content": std::mem::take(&mut texts)}));
                        }
                        out.push(json!({"type": "function_call", "call_id": b["id"], "name": b["name"],
                                        "arguments": b.get("input").cloned().unwrap_or(json!({})).to_string()}));
                    }
                }
                if !texts.is_empty() {
                    out.push(json!({"type": "message", "role": "assistant", "content": texts}));
                }
            }
            Some("user") => {
                let mut parts = Vec::new();
                for b in &blocks {
                    if b["type"] == "tool_result" {
                        let rc = &b["content"];
                        let text = if rc.is_array() { plain(rc) } else { s(rc) };
                        out.push(json!({"type": "function_call_output", "call_id": b["tool_use_id"], "output": text}));
                        if let Value::Array(sub) = rc {
                            let images: Vec<Value> = responses_parts(sub).into_iter().filter(|p| p["type"] == "input_image").collect();
                            if !images.is_empty() {
                                out.push(json!({"type": "message", "role": "user", "content": images}));
                            }
                        }
                    } else {
                        parts.extend(responses_parts(std::slice::from_ref(b)));
                    }
                }
                if !parts.is_empty() {
                    out.push(json!({"type": "message", "role": "user", "content": parts}));
                }
            }
            _ => {}
        }
    }
    out
}

pub fn responses_to_chat(items: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for it in items {
        match (it["type"].as_str(), it["role"].as_str()) {
            (Some("reasoning"), _) => {}
            (Some("function_call"), _) => {
                let call = json!({"id": it["call_id"], "type": "function",
                                  "function": {"name": s(&it["name"]), "arguments": it["arguments"].as_str().unwrap_or("{}")}});
                match out.last_mut() {
                    Some(last) if last["role"] == "assistant" => {
                        if !last["tool_calls"].is_array() {
                            last["tool_calls"] = json!([]);
                        }
                        if let Some(a) = last["tool_calls"].as_array_mut() {
                            a.push(call)
                        }
                    }
                    _ => out.push(json!({"role": "assistant", "content": "", "tool_calls": [call]})),
                }
            }
            (Some("function_call_output"), _) => {
                let content = it["output"].as_str().map(str::to_string).unwrap_or_else(|| plain(&it["output"]));
                out.push(json!({"role": "tool", "tool_call_id": it["call_id"], "content": content}));
            }
            (_, Some("developer" | "system")) => out.push(chat::note(&plain(&it["content"]))),
            (_, Some("user")) => match &it["content"] {
                Value::String(t) => out.push(json!({"role": "user", "content": t})),
                Value::Array(parts) => {
                    let parts: Vec<super::Part> = responses_parts(parts)
                        .into_iter()
                        .map(|p| {
                            if p["type"] == "input_image" {
                                super::Part::Image(s(&p["image_url"]))
                            } else {
                                super::Part::Text(s(&p["text"]))
                            }
                        })
                        .collect();
                    out.push(chat::user(&parts));
                }
                _ => {}
            },
            (_, Some("assistant")) => {
                let text = plain(&it["content"]);
                if text.is_empty() {
                    continue;
                }
                match out.last_mut() {
                    Some(last) if last["role"] == "assistant" && last.get("tool_calls").is_none() => {
                        last["content"] = json!(s(&last["content"]) + &text);
                    }
                    _ => out.push(json!({"role": "assistant", "content": text})),
                }
            }
            _ => {}
        }
    }
    out
}

pub fn chat_to_responses(items: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for it in items {
        let c = &it["content"];
        match it["role"].as_str() {
            Some("system" | "developer") => out.push(
                json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": plain(c)}]}),
            ),
            Some("user") => {
                let parts = match c {
                    Value::String(t) => vec![json!({"type": "input_text", "text": t})],
                    Value::Array(p) => responses_parts(p),
                    _ => vec![],
                };
                if !parts.is_empty() {
                    out.push(json!({"type": "message", "role": "user", "content": parts}));
                }
            }
            Some("assistant") => {
                let text = plain(c);
                if !text.is_empty() {
                    out.push(json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}));
                }
                for tc in it["tool_calls"].as_array().into_iter().flatten() {
                    out.push(json!({"type": "function_call", "call_id": tc["id"], "name": tc["function"]["name"],
                                    "arguments": tc["function"]["arguments"].as_str().unwrap_or("{}")}));
                }
            }
            Some("tool") => {
                let output = c.as_str().map(str::to_string).unwrap_or_else(|| plain(c));
                out.push(json!({"type": "function_call_output", "call_id": it["tool_call_id"], "output": output}));
            }
            _ => {}
        }
    }
    out
}

/// *items* in the transcript format of *dst*.
pub fn convert(items: &[Value], src: Provider, dst: Provider) -> Vec<Value> {
    if src == dst {
        return items.to_vec();
    }
    let pivot = match src {
        Provider::Responses => items.to_vec(),
        Provider::Anthropic => anthropic_to_responses(items),
        Provider::Chat => chat_to_responses(items),
    };
    match dst {
        Provider::Responses => pivot,
        Provider::Anthropic => to_anthropic(&pivot),
        Provider::Chat => responses_to_chat(&pivot),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_round_trip_through_anthropic_and_chat() {
        let items = vec![
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "list files"}]}),
            json!({"type": "reasoning", "encrypted_content": "x"}),
            json!({"type": "function_call", "call_id": "call|1", "name": "bash", "arguments": "{\"command\":\"ls\"}"}),
            json!({"type": "function_call_output", "call_id": "call|1", "output": "a.txt"}),
            json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "[harness] turn 1"}]}),
            json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "done"}]}),
        ];
        let claude = convert(&items, Provider::Responses, Provider::Anthropic);
        let tool_id = claude[1]["content"][0]["id"].as_str().unwrap().to_string();
        assert!(!tool_id.contains('|'));
        assert_eq!(claude[2]["content"][0]["tool_use_id"], tool_id);
        let back = convert(&claude, Provider::Anthropic, Provider::Responses);
        assert_eq!(back.iter().filter(|i| i["type"] == "function_call").count(), 1);
        let chat = convert(&items, Provider::Responses, Provider::Chat);
        assert_eq!(chat[1]["tool_calls"][0]["function"]["name"], "bash");
        assert_eq!(chat[2]["role"], "tool");
        assert_eq!(chat.last().unwrap()["content"], "done");
    }
}
