//! A session's history from its journal, as Markdown or a self-contained web page. The journal records everything that
//! happened, including what the model later cut from its own context.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::{VERSION, session, util};

const MAX_OUTPUT_LINES: usize = 60;

/// One thing that happened, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    User(String),
    Shared(String),
    Assistant(String),
    Command { description: String, command: String, output: Option<String>, tail: Option<String> },
    Edit { when: String, before: u64, after: u64 },
    Note(String),
}

/// A message as the person wrote it, without the context block put before the first one.
pub fn user_text(text: &str) -> String {
    let text =
        if text.starts_with("<context>") { text.split_once("</context>").map(|(_, r)| r).unwrap_or("") } else { text };
    text.trim().to_string()
}

fn output_of(path: &str) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let body = raw.split_once('\n').map(|(_, rest)| rest).unwrap_or("");
    let lines: Vec<&str> = body.lines().collect();
    let mut shown = lines.iter().take(MAX_OUTPUT_LINES).copied().collect::<Vec<_>>().join("\n");
    if lines.len() > MAX_OUTPUT_LINES {
        shown.push_str(&format!("\n… {} more lines", lines.len() - MAX_OUTPUT_LINES));
    }
    Some(shown)
}

pub fn timeline(dir: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(text) = fs::read_to_string(dir.join("log").join("journal.jsonl")) else { return out };
    let mut pending: Option<Entry> = None;
    for line in text.lines() {
        let Ok(ev) = serde_json::from_str::<Value>(line) else { continue };
        let kind = ev["kind"].as_str().unwrap_or("");
        if matches!(kind, "user" | "assistant" | "interrupt" | "tool_call")
            && let Some(p) = pending.take()
        {
            out.push(p);
        }
        match kind {
            "user" if ev["context_only"] == true => {
                out.push(Entry::Shared(ev["text"].as_str().unwrap_or("").to_string()))
            }
            "user" => out.push(Entry::User(user_text(ev["text"].as_str().unwrap_or("")))),
            "assistant" => out.push(Entry::Assistant(ev["text"].as_str().unwrap_or("").to_string())),
            "tool_call" => {
                let args: Value = serde_json::from_str(ev["args"].as_str().unwrap_or("{}")).unwrap_or(Value::Null);
                pending = Some(Entry::Command {
                    description: args["description"].as_str().unwrap_or("").to_string(),
                    command: args["command"].as_str().unwrap_or("").to_string(),
                    output: None,
                    tail: None,
                });
            }
            "tool_result" => {
                if let Some(Entry::Command { description, command, .. }) = pending.take() {
                    let tail = if ev["killed"] == true {
                        "[killed at its timeout]".to_string()
                    } else {
                        format!("[exit {}, {:.1}s]", ev["exit_code"], ev["duration_s"].as_f64().unwrap_or(0.0))
                    };
                    out.push(Entry::Command {
                        description,
                        command,
                        output: ev["output"].as_str().and_then(output_of),
                        tail: Some(tail),
                    });
                }
            }
            "transcript_edit" => out.push(Entry::Edit {
                when: ev["when"].as_str().unwrap_or("").to_string(),
                before: ev["items_before"].as_u64().unwrap_or(0),
                after: ev["items_after"].as_u64().unwrap_or(0),
            }),
            "interrupt" => out.push(Entry::Note("Stopped by the person.".into())),
            "compaction" => out.push(Entry::Note(format!(
                "Older context was summarized ({} → {} items).",
                ev["old_items"], ev["new_items"]
            ))),
            "transcript_revert" => out
                .push(Entry::Note("The API rejected an edited transcript; the last accepted one was restored.".into())),
            "refusal" => out.push(Entry::Note("The model's safety classifier declined a turn.".into())),
            "api_switch" => out.push(Entry::Note(format!(
                "Switched to {} ({}).",
                ev["model"].as_str().unwrap_or("?"),
                ev["after"].as_str().unwrap_or("?")
            ))),
            _ => {}
        }
    }
    if let Some(p) = pending {
        out.push(p);
    }
    out
}

fn header(dir: &Path) -> (String, String) {
    let info = session::info(dir).unwrap_or_default();
    let cfg = util::read_json(&dir.join("config.json")).unwrap_or(Value::Null);
    let id = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let title = info.title.clone().unwrap_or_else(|| id.clone());
    let line = format!(
        "RoHand session `{id}` · {} · {} {} · started {}",
        info.cwd,
        cfg["provider"].as_str().unwrap_or("openai-responses"),
        cfg["model"].as_str().unwrap_or("?"),
        info.created
    );
    (title, line)
}

pub fn markdown(dir: &Path) -> String {
    let (title, line) = header(dir);
    let mut out = vec![format!("# {title}"), String::new(), line, String::new()];
    let fence = "````";
    for e in timeline(dir) {
        match e {
            Entry::User(t) => out.extend(["**You**".into(), String::new(), t, String::new()]),
            Entry::Shared(t) => out.extend(["**You shared**".into(), String::new(), t, String::new()]),
            Entry::Assistant(t) => out.extend(["**Assistant**".into(), String::new(), t, String::new()]),
            Entry::Command { description, command, output, tail } => {
                let title = if description.is_empty() { "Ran a command".to_string() } else { description };
                out.push(format!("> ⏺ {title}"));
                out.push(String::new());
                out.push(format!("{fence}console"));
                out.push(format!("$ {command}"));
                if let Some(o) = output.filter(|o| !o.trim().is_empty()) {
                    out.push(o.trim_end().to_string());
                }
                if let Some(t) = tail {
                    out.push(t);
                }
                out.push(fence.to_string());
                out.push(String::new());
            }
            Entry::Edit { when, before, after } => {
                out.push(format!("_✂ The model edited its context ({when}): {before} → {after} items_"));
                out.push(String::new());
            }
            Entry::Note(t) => {
                out.push(format!("_{t}_"));
                out.push(String::new());
            }
        }
    }
    out.join("\n")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn html(dir: &Path) -> String {
    let (title, line) = header(dir);
    let mut body = String::new();
    for e in timeline(dir) {
        match e {
            Entry::User(t) => body.push_str(&format!(
                "<section class=\"you\"><h3>You</h3><pre class=\"text\">{}</pre></section>\n",
                escape(&t)
            )),
            Entry::Shared(t) => body
                .push_str(&format!("<section class=\"you\"><h3>You shared</h3><pre>{}</pre></section>\n", escape(&t))),
            Entry::Assistant(t) => body.push_str(&format!(
                "<section class=\"model\"><h3>Assistant</h3><pre class=\"text\">{}</pre></section>\n",
                escape(&t)
            )),
            Entry::Command { description, command, output, tail } => {
                let title = if description.is_empty() { "Ran a command".to_string() } else { description };
                let failed = tail.as_deref().is_some_and(|t| !t.starts_with("[exit 0,"));
                body.push_str(&format!(
                    "<details class=\"cmd{}\"><summary>⏺ {}</summary><pre>$ {}\n{}{}</pre></details>\n",
                    if failed { " failed" } else { "" },
                    escape(&title),
                    escape(&command),
                    escape(output.as_deref().unwrap_or("").trim_end()),
                    tail.map(|t| format!("\n{}", escape(&t))).unwrap_or_default()
                ));
            }
            Entry::Edit { when, before, after } => body.push_str(&format!(
                "<p class=\"note\">✂ The model edited its context ({}): {before} → {after} items</p>\n",
                escape(&when)
            )),
            Entry::Note(t) => body.push_str(&format!("<p class=\"note\">{}</p>\n", escape(&t))),
        }
    }
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
<title>{t}</title><style>\
body{{font:15px/1.5 -apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;max-width:900px;margin:2rem auto;padding:0 1rem;color:#1d1d1f;background:#fff}}\
h1{{font-size:1.4rem}} .meta{{color:#6e6e73;font-size:.85rem}} h3{{margin:.2rem 0;font-size:.8rem;text-transform:uppercase;color:#6e6e73}}\
section{{margin:1.2rem 0}} .you pre.text{{background:#f2f2f7;padding:.6rem .8rem;border-radius:8px}}\
pre{{white-space:pre-wrap;word-break:break-word;font:13px/1.45 ui-monospace,SFMono-Regular,Menlo,monospace;margin:0}}\
pre.text{{font:15px/1.5 -apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif}}\
details.cmd{{margin:.4rem 0;border-left:3px solid #00a2ff;padding:.2rem .6rem;background:#f7fbff}}\
details.cmd.failed{{border-color:#e5484d;background:#fff7f7}} summary{{cursor:pointer}} .note{{color:#8e5b00;font-style:italic}}\
@media (prefers-color-scheme:dark){{body{{background:#111;color:#eee}} .you pre.text{{background:#222}} details.cmd{{background:#0d1a26}} details.cmd.failed{{background:#2a1214}}}}\
</style></head><body><h1>{t}</h1><p class=\"meta\">{m} · exported by RoHand {v}</p>\n{body}</body></html>\n",
        t = escape(&title),
        m = escape(&line.replace('`', "")),
        v = VERSION,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeline_pairs_commands_with_their_output() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::create_dir_all(d.join("log/outputs")).unwrap();
        let out = d.join("log/outputs/t001_c1.txt");
        fs::write(&out, "$ echo hi\nhi\n").unwrap();
        let journal = [
            serde_json::json!({"kind": "user", "text": "<context>\nenv\n</context>\n\nSay hi"}),
            serde_json::json!({"kind": "tool_call", "tool": "bash", "args": "{\"command\":\"echo hi\",\"description\":\"Greet\"}"}),
            serde_json::json!({"kind": "tool_result", "tool": "bash", "exit_code": 0, "killed": false, "duration_s": 0.1, "output": out}),
            serde_json::json!({"kind": "transcript_edit", "when": "mid-turn", "items_before": 9, "items_after": 3}),
            serde_json::json!({"kind": "assistant", "text": "Said <hi>."}),
        ];
        fs::write(d.join("log/journal.jsonl"), journal.iter().map(|j| j.to_string() + "\n").collect::<String>())
            .unwrap();
        let t = timeline(d);
        assert_eq!(t[0], Entry::User("Say hi".into()));
        assert_eq!(
            t[1],
            Entry::Command {
                description: "Greet".into(),
                command: "echo hi".into(),
                output: Some("hi".into()),
                tail: Some("[exit 0, 0.1s]".into())
            }
        );
        let md = markdown(d);
        assert!(md.contains("> ⏺ Greet\n\n````console\n$ echo hi\nhi\n[exit 0, 0.1s]\n````"), "{md}");
        assert!(md.contains("_✂ The model edited its context (mid-turn): 9 → 3 items_"));
        let page = html(d);
        assert!(page.contains("Said &lt;hi&gt;.") && page.starts_with("<!doctype html>"));
    }
}
