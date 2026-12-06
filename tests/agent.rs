//! The loop end to end against scripted model APIs. No test calls a real model API.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Scripted, chat_sse, error, fake, responses_call, responses_reply, sse};
use rohand::agent::{Agent, Cancelled, INTERRUPTED};
use rohand::session;
use serde_json::{Value, json};

/// A session directory laid out as `rohand` makes one, pointed at *base*.
fn session_dir(root: &Path, provider: &str, base: &str, model: &str, task: &str) -> PathBuf {
    let dir = root.join("sessions").join("test");
    let work = root.join("work");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(dir.join("prompt.md"), session::PROMPT).unwrap();
    let cfg = json!({"model": model, "provider": provider, "api_base": base, "auth": "none",
                     "workdir": work, "request_max_retries": 2, "stream_max_retries": 2});
    std::fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    std::fs::write(dir.join("task.md"), task).unwrap();
    dir
}

fn transcript(dir: &Path) -> Vec<Value> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("transcript.json")).unwrap()).unwrap();
    v["items"].as_array().unwrap().clone()
}

fn texts(v: &Value) -> String {
    v.to_string()
}

#[tokio::test]
async fn responses_runs_a_command_and_finishes() {
    let fake =
        fake("/responses", vec![responses_call("call_1", "echo hello from bash", None), responses_reply("All done.")])
            .await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Say hello.");
    let mut agent = Agent::open(&dir).unwrap();
    let (status, summary) = agent.run().await.unwrap();
    assert_eq!(status, "done");
    assert_eq!(summary, "All done.");

    let bodies = fake.bodies();
    assert_eq!(bodies.len(), 2);
    let first = &bodies[0];
    assert_eq!(first["tools"][0]["name"], "bash");
    assert_eq!(first["store"], false);
    assert!(first["instructions"].as_str().unwrap().contains("You are a coding agent for Roblox development"));
    assert!(
        first["instructions"].as_str().unwrap().contains(&dir.join("transcript.json").to_string_lossy().to_string())
    );
    let input = first["input"].as_array().unwrap();
    assert_eq!(input.len(), 1);
    assert_eq!(input[0]["content"][0]["text"], "Say hello.");

    let second = bodies[1]["input"].as_array().unwrap();
    let output = second.iter().find(|i| i["type"] == "function_call_output").unwrap();
    let out = output["output"].as_str().unwrap();
    assert!(out.starts_with("hello from bash\n[exit 0, "), "{out}");
    assert!(second.iter().all(|i| i.get("id").is_none()), "output item ids are not sent back");
    let status_line = second.last().unwrap();
    assert_eq!(status_line["role"], "developer");
    assert!(texts(status_line).contains("[harness] turn 1 | context 1,000"), "{status_line}");

    let items = transcript(&dir);
    assert!(texts(items.last().unwrap()).contains("[harness] turn 2"));
    assert_eq!(agent.meta.model_calls, 2);
    assert_eq!(agent.meta.input_tokens, 2200);
    assert!(agent.meta.cost_known && agent.meta.cost_usd > 0.0);
    assert!(root.path().join("trace/test/requests.jsonl").is_file(), "the trace lives outside the session");
    assert!(std::fs::read_to_string(dir.join("log/result.md")).unwrap().contains("All done."));
}

#[tokio::test]
async fn an_edit_made_through_bash_is_what_gets_sent_next() {
    let edit = format!(
        "cat > \"$ROHAND_SESSION/transcript.json\" <<'EOF'\n{}\nEOF",
        json!({"items": [{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "EDITED TASK"}]}]})
    );
    let fake = fake("/responses", vec![responses_call("call_1", &edit, None), responses_reply("ok")]).await;
    let root = tempfile::tempdir().unwrap();
    let dir =
        session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Original task with lots of noise.");
    let mut agent = Agent::open(&dir).unwrap();
    let (status, _) = agent.run().await.unwrap();
    assert_eq!(status, "done");
    let second = fake.bodies()[1]["input"].as_array().unwrap().clone();
    assert_eq!(second[0]["content"][0]["text"], "EDITED TASK");
    assert_eq!(second[1]["type"], "function_call", "this turn's items are kept after the edit");
    assert_eq!(second[2]["type"], "function_call_output");
    assert!(texts(&second[3]).contains("loaded your edited transcript.json (1 -> 1 items; the 2 items of the current turn were appended after them)"), "{}", second[3]);
    assert!(!texts(&Value::Array(second.clone())).contains("Original task"));
    assert_eq!(agent.meta.transcript_edits, 1);
}

#[tokio::test]
async fn a_rejected_edit_is_reverted_to_the_last_accepted_transcript() {
    let edit = format!(
        "cat > \"$ROHAND_SESSION/transcript.json\" <<'EOF'\n{}\nEOF",
        json!({"items": [{"type": "function_call_output", "call_id": "nope", "output": "orphan"}]})
    );
    let fake = fake(
        "/responses",
        vec![
            responses_call("call_1", &edit, None),
            error(400, json!({"error": {"message": "No tool call found for function call output with call_id nope.", "type": "invalid_request_error"}})),
            responses_reply("recovered"),
        ],
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Task.");
    let mut agent = Agent::open(&dir).unwrap();
    let (status, summary) = agent.run().await.unwrap();
    assert_eq!((status.as_str(), summary.as_str()), ("done", "recovered"));
    let bodies = fake.bodies();
    assert_eq!(bodies.len(), 3);
    let third = bodies[2]["input"].as_array().unwrap();
    assert_eq!(third[0]["content"][0]["text"], "Task.");
    assert!(texts(third.last().unwrap()).contains("the API rejected your edited transcript (HTTP 400)"));
}

#[tokio::test]
async fn server_errors_are_retried() {
    let fake =
        fake("/responses", vec![error(500, json!({"error": {"message": "overloaded"}})), responses_reply("fine")])
            .await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Task.");
    let mut agent = Agent::open(&dir).unwrap();
    let (status, summary) = agent.run().await.unwrap();
    assert_eq!((status.as_str(), summary.as_str()), ("done", "fine"));
    assert_eq!(fake.bodies().len(), 2);
}

#[tokio::test]
async fn a_bad_key_stops_with_words_the_person_can_act_on() {
    let fake = fake(
        "/responses",
        vec![error(401, json!({"error": {"message": "Incorrect API key provided.", "code": "invalid_api_key"}}))],
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Task.");
    let mut agent = Agent::open(&dir).unwrap();
    let (status, summary) = agent.run().await.unwrap();
    assert_eq!(status, "error");
    assert!(
        summary.contains("HTTP 401")
            && summary.contains("Incorrect API key provided")
            && summary.contains("rohand login"),
        "{summary}"
    );
    assert_eq!(fake.bodies().len(), 1, "a 401 is not retried");
}

#[tokio::test]
async fn the_timeout_kills_the_whole_process_group() {
    let fake =
        fake("/responses", vec![responses_call("call_1", "sleep 30 & sleep 30", Some(1)), responses_reply("done")])
            .await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Task.");
    let mut agent = Agent::open(&dir).unwrap();
    let started = Instant::now();
    let (status, _) = agent.run().await.unwrap();
    assert_eq!(status, "done");
    assert!(started.elapsed() < Duration::from_secs(10));
    let second = fake.bodies()[1]["input"].as_array().unwrap().clone();
    let output = second.iter().find(|i| i["type"] == "function_call_output").unwrap();
    assert!(output["output"].as_str().unwrap().contains("[killed after 1s timeout]"));
}

#[tokio::test]
async fn an_interrupt_closes_the_running_call() {
    let fake = fake("/responses", vec![responses_call("call_1", "sleep 30", None)]).await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "unused");
    let mut agent = Agent::open(&dir).unwrap();
    agent.start();
    let token = agent.cancel_token();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        token.cancel();
    });
    let started = Instant::now();
    let result = agent.submit("Wait a while.", Vec::new()).await;
    assert_eq!(result, Err(Cancelled));
    assert!(started.elapsed() < Duration::from_secs(10));
    agent.interrupted();
    let items = transcript(&dir);
    let closed = items.iter().find(|i| i["type"] == "function_call_output").unwrap();
    assert_eq!(closed["output"], INTERRUPTED);
    // The next turn starts with a fresh token and tells the model what happened.
    let token = agent.cancel_token();
    assert!(!token.is_cancelled());
}

// ---- Anthropic Messages ---------------------------------------------------------------------------------------- //

fn anthropic_tool_use() -> Scripted {
    sse(&[
        json!({"type": "message_start", "message": {"model": "claude-opus-5-5", "usage": {"input_tokens": 50, "cache_read_input_tokens": 900, "cache_creation_input_tokens": 100, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "I should list files."}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig123"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "bash", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"command\": \"echo hi"}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": " claude\", \"description\": \"Say hi\"}"}}),
        json!({"type": "content_block_stop", "index": 1}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 40}}),
        json!({"type": "message_stop"}),
    ])
}

fn anthropic_text(text: &str) -> Scripted {
    sse(&[
        json!({"type": "message_start", "message": {"model": "claude-opus-5-5", "usage": {"input_tokens": 60, "cache_read_input_tokens": 1000, "output_tokens": 1}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ])
}

#[tokio::test]
async fn anthropic_keeps_thinking_and_pairs_tool_results() {
    let fake = fake("/v1/messages", vec![anthropic_tool_use(), anthropic_text("Done, Claude.")]).await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "anthropic", &fake.base, "claude-opus-5-5", "List files.");
    let mut agent = Agent::open(&dir).unwrap();
    let (status, summary) = agent.run().await.unwrap();
    assert_eq!((status.as_str(), summary.as_str()), ("done", "Done, Claude."));
    let bodies = fake.bodies();
    let first = &bodies[0];
    assert_eq!(first["system"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(first["tools"][0]["input_schema"]["required"][0], "command");
    assert_eq!(first["thinking"]["type"], "adaptive");
    assert_eq!(first["output_config"]["effort"], "high");
    let messages = bodies[1]["messages"].as_array().unwrap();
    let assistant = &messages[1];
    assert_eq!(assistant["content"][0]["type"], "thinking");
    assert_eq!(assistant["content"][0]["signature"], "sig123");
    assert_eq!(assistant["content"][1]["input"]["command"], "echo hi claude");
    let result = &messages[2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "toolu_1");
    assert!(result["content"].as_str().unwrap().starts_with("hi claude\n[exit 0"));
    let last = messages.last().unwrap();
    assert!(
        last["content"].as_array().unwrap().last().unwrap().get("cache_control").is_some(),
        "the final message is a cache point"
    );
    assert_eq!(agent.meta.input_tokens, 1050 + 1060);
    assert_eq!(agent.meta.cached_tokens, 1900);
}

// ---- Chat Completions ------------------------------------------------------------------------------------------- //

#[tokio::test]
async fn chat_completions_assembles_streamed_tool_calls() {
    let call = chat_sse(&[
        json!({"choices": [{"delta": {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_a", "type": "function", "function": {"name": "bash", "arguments": "{\"command\":"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": " \"echo chat\", \"description\": \"Echo\"}"}}]}, "finish_reason": "tool_calls"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 300, "completion_tokens": 20, "prompt_tokens_details": {"cached_tokens": 100}}}),
    ]);
    let reply = chat_sse(&[
        json!({"choices": [{"delta": {"content": "Chat "}}]}),
        json!({"choices": [{"delta": {"content": "done."}, "finish_reason": "stop"}]}),
    ]);
    let fake = fake("/chat/completions", vec![call, reply]).await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-chat", &fake.base, "some-local-model", "Echo something.");
    let mut agent = Agent::open(&dir).unwrap();
    let (status, summary) = agent.run().await.unwrap();
    assert_eq!((status.as_str(), summary.as_str()), ("done", "Chat done."));
    let bodies = fake.bodies();
    assert_eq!(bodies[0]["messages"][0]["role"], "system");
    assert_eq!(bodies[0]["stream_options"]["include_usage"], true);
    let messages = bodies[1]["messages"].as_array().unwrap();
    assert_eq!(
        messages[2]["tool_calls"][0]["function"]["arguments"],
        "{\"command\": \"echo chat\", \"description\": \"Echo\"}"
    );
    assert_eq!(messages[3]["role"], "tool");
    assert!(messages[3]["content"].as_str().unwrap().starts_with("chat\n[exit 0"));
    assert!(!agent.meta.cost_known, "an unknown model shows no cost rather than a wrong one");
}

#[tokio::test]
async fn switching_apis_converts_the_transcript() {
    let fake_openai =
        fake("/responses", vec![responses_call("call|1", "echo one", None), responses_reply("first done")]).await;
    let fake_claude = fake("/v1/messages", vec![anthropic_text("second done")]).await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake_openai.base, "gpt-6.1-sol", "unused");
    let mut agent = Agent::open(&dir).unwrap();
    agent.start();
    let (status, _) = agent.submit("First task.", Vec::new()).await.unwrap();
    assert_eq!(status, "replied");
    agent.switch_model("claude-opus-5-5", Some(rohand::providers::Provider::Anthropic));
    agent.cfg.api_base = Some(fake_claude.base.clone());
    let (status, summary) = agent.submit("Second task.", Vec::new()).await.unwrap();
    assert_eq!((status.as_str(), summary.as_str()), ("replied", "second done"));
    let messages = fake_claude.bodies()[0]["messages"].as_array().unwrap().clone();
    let tool_use = messages
        .iter()
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .find(|b| b["type"] == "tool_use")
        .unwrap();
    assert!(!tool_use["id"].as_str().unwrap().contains('|'), "tool ids are made valid for Anthropic");
    assert!(texts(&Value::Array(messages)).contains("was converted to the Anthropic Messages API format"));
}

// ---- hooks, progress, compaction ---------------------------------------------------------------------------------- //

#[tokio::test]
async fn a_pre_bash_hook_refuses_and_a_post_bash_hook_sees_what_ran() {
    let fake = fake(
        "/responses",
        vec![
            responses_call("call_1", "rm -rf build", None),
            responses_call("call_2", "echo fine", None),
            responses_reply("ok"),
        ],
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Clean up.");
    let mut agent = Agent::open(&dir).unwrap();
    agent.pre_bash_hook =
        Some(std::sync::Arc::new(|cmd: &str| cmd.contains("rm -rf").then(|| "no recursive deletes".to_string())));
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, i32)>::new()));
    let log = seen.clone();
    agent.post_bash_hook = Some(std::sync::Arc::new(move |cmd: &str, code: i32, _dur: f64| {
        log.lock().unwrap().push((cmd.to_string(), code))
    }));
    let (status, _) = agent.run().await.unwrap();
    assert_eq!(status, "done");
    let second = fake.bodies()[1]["input"].as_array().unwrap().clone();
    let refused = second.iter().find(|i| i["type"] == "function_call_output").unwrap();
    assert_eq!(refused["output"], "bash: blocked by hook: no recursive deletes");
    assert_eq!(*seen.lock().unwrap(), vec![("echo fine".to_string(), 0)], "only the command that ran is reported");
}

#[tokio::test]
async fn progress_updates_add_their_section_to_the_prompt() {
    let fake = fake("/responses", vec![responses_reply("hi")]).await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Hi.");
    let mut cfg: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    cfg["progress_updates"] = json!(true);
    std::fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    let mut agent = Agent::open(&dir).unwrap();
    agent.run().await.unwrap();
    let instructions = fake.bodies()[0]["instructions"].as_str().unwrap().to_string();
    assert!(instructions.contains("## Progress updates"));
    assert_eq!(instructions.matches("## Progress updates").count(), 1);
}

#[tokio::test]
async fn compaction_summarizes_older_context_and_keeps_the_recent_items() {
    let summary = sse(&[
        json!({"type": "response.output_item.done", "output_index": 0, "item": {
            "type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "The person wants the spawner fixed."}]}}),
        json!({"type": "response.completed", "response": {"status": "completed",
            "usage": {"input_tokens": 500, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 20}}}),
    ]);
    let fake =
        fake("/responses", vec![responses_call("call_1", "echo looked", None), summary, responses_reply("Fixed.")])
            .await;
    let root = tempfile::tempdir().unwrap();
    let task = format!("Fix the spawner. {}", "Background detail. ".repeat(150));
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", &task);
    let mut cfg: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    cfg["compaction"] = json!({"enabled": true, "threshold_tokens": 50, "keep_recent_tokens": 10});
    std::fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    let mut agent = Agent::open(&dir).unwrap();
    let (status, reply) = agent.run().await.unwrap();
    assert_eq!((status.as_str(), reply.as_str()), ("done", "Fixed."));
    let bodies = fake.bodies();
    assert_eq!(bodies.len(), 3);
    let ask = &bodies[1];
    assert!(ask.get("tools").is_none(), "the summary request has no tools");
    assert!(ask["instructions"].as_str().unwrap().contains("context summarization assistant"));
    let prompt = ask["input"][0]["content"][0]["text"].as_str().unwrap();
    assert!(prompt.contains("<conversation>") && prompt.contains("Original Request"), "{prompt}");
    let after = bodies[2]["input"].as_array().unwrap();
    let first = after[0]["content"][0]["text"].as_str().unwrap();
    assert!(first.starts_with("The conversation history before this point was compacted"), "{first}");
    assert!(first.contains("The person wants the spawner fixed."));
    assert!(after.iter().any(|i| i["type"] == "function_call"), "recent items are kept as they were");
    assert!(!rohand_texts(after).contains("Background detail. Background detail."), "the old task text is gone");
    let journal = std::fs::read_to_string(dir.join("log/journal.jsonl")).unwrap();
    assert!(journal.contains("\"kind\":\"compaction\""));
    let archived = std::fs::read_dir(dir.join("log/outputs"))
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("compaction-"));
    assert!(archived, "the original context is archived");
}

#[tokio::test]
async fn compaction_that_fails_keeps_the_original_context() {
    let fake = fake(
        "/responses",
        vec![
            responses_call("call_1", "echo looked", None),
            error(400, json!({"error": {"message": "summaries are not allowed here"}})),
            responses_reply("Done anyway."),
        ],
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let task = format!("Task. {}", "Detail. ".repeat(300));
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", &task);
    let mut cfg: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    cfg["compaction"] = json!({"enabled": true, "threshold_tokens": 50, "keep_recent_tokens": 10});
    std::fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    let mut agent = Agent::open(&dir).unwrap();
    let (status, _) = agent.run().await.unwrap();
    assert_eq!(status, "done");
    let last = fake.bodies().last().unwrap()["input"].as_array().unwrap().clone();
    assert!(rohand_texts(&last).contains("Detail. Detail."), "the original task is still there");
    let journal = std::fs::read_to_string(dir.join("log/journal.jsonl")).unwrap();
    assert!(journal.contains("compaction_failed"));
}

fn rohand_texts(items: &[Value]) -> String {
    Value::Array(items.to_vec()).to_string()
}

#[tokio::test]
async fn a_retry_budget_stops_waiting_for_a_failing_service() {
    let fake = fake(
        "/responses",
        vec![
            error(500, json!({"error": {"message": "down"}})),
            error(500, json!({"error": {"message": "down"}})),
            responses_reply("too late"),
        ],
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let dir = session_dir(root.path(), "openai-responses", &fake.base, "gpt-6.1-sol", "Task.");
    let mut cfg: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    cfg["retry_budget_s"] = json!(0.05);
    std::fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    let mut agent = Agent::open(&dir).unwrap();
    let (status, summary) = agent.run().await.unwrap();
    assert_eq!(status, "error");
    assert!(summary.contains("HTTP 500"), "{summary}");
    assert_eq!(fake.bodies().len(), 1, "the first wait would pass the budget, so there is no second attempt");
}
