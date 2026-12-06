//! Token use over a period: RoHand sessions, and for comparison Codex and Claude Code from their local logs.
//!
//! Codex: `~/.codex/sessions/**/rollout-*.jsonl`, the last `token_count` event of each rollout (cumulative; input
//! includes cached). Claude Code: `~/.claude/projects/*/*.jsonl`, assistant entries' `message.usage`, deduplicated by
//! message and request ID. Costs are estimates at list prices; models without a price are counted but not priced.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{pricing, session, util};

#[derive(Debug, Clone, Default)]
pub struct Totals {
    pub sessions: HashSet<String>,
    pub calls: u64,
    pub input: u64,
    pub cached: u64,
    pub written: u64,
    pub output: u64,
    pub cost: f64,
    /// Input tokens of models without a price.
    pub unpriced: u64,
}

impl Totals {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        sid: &str,
        model: &str,
        calls: u64,
        input: u64,
        cached: u64,
        written: u64,
        output: u64,
        cost: Option<f64>,
    ) {
        self.sessions.insert(sid.to_string());
        self.calls += calls;
        self.input += input;
        self.cached += cached;
        self.written += written;
        self.output += output;
        let tokens = pricing::Tokens { input, cached, cache_write: written, output };
        match cost.or_else(|| pricing::cost(model, None, tokens)) {
            Some(c) => self.cost += c,
            None => self.unpriced += input,
        }
    }
}

fn mtime(p: &Path) -> f64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn lines(path: &Path) -> impl Iterator<Item = Value> {
    let reader = fs::File::open(path).ok().map(BufReader::new);
    reader.into_iter().flat_map(|r| r.lines().map_while(Result::ok)).filter_map(|l| serde_json::from_str(&l).ok())
}

fn rohand(since: f64, by: &mut BTreeMap<String, Totals>) {
    for s in session::all_sessions().into_iter().filter(|s| s.updated >= since) {
        let meta = util::read_json(&s.path.join(".state").join("meta.json")).unwrap_or(Value::Null);
        let model = util::read_json(&s.path.join("config.json"))
            .and_then(|c| c["model"].as_str().map(str::to_string))
            .unwrap_or_default();
        let u = |k: &str| meta[k].as_u64().unwrap_or(0);
        let cost = if meta["cost_known"] == false { None } else { meta["cost_usd"].as_f64() };
        by.entry(format!("RoHand|{model}")).or_default().add(
            &s.id,
            &model,
            u("model_calls"),
            u("input_tokens"),
            u("cached_tokens"),
            u("cache_write_tokens"),
            u("output_tokens"),
            cost,
        );
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

pub fn codex(root: &Path, since: f64, by: &mut BTreeMap<String, Totals>) {
    let mut files = Vec::new();
    walk(root, &mut files);
    for path in files.into_iter().filter(|p| {
        p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with("rollout-") && n.ends_with(".jsonl")
        })
    }) {
        if mtime(&path) < since {
            continue;
        }
        let (mut model, mut total, mut calls) = (String::new(), Value::Null, 0u64);
        for ev in lines(&path) {
            let payload = &ev["payload"];
            if ev["type"] == "turn_context" && payload["model"].is_string() {
                model = payload["model"].as_str().unwrap_or("").to_string();
            } else if ev["type"] == "event_msg" && payload["type"] == "token_count" && payload["info"].is_object() {
                calls += 1;
                if payload["info"]["total_token_usage"].is_object() {
                    total = payload["info"]["total_token_usage"].clone();
                }
            }
        }
        if total.is_object() {
            let u = |k: &str| total[k].as_u64().unwrap_or(0);
            let sid = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
            by.entry(format!("Codex|{model}")).or_default().add(
                &sid,
                &model,
                calls,
                u("input_tokens"),
                u("cached_input_tokens"),
                u("cache_write_input_tokens"),
                u("output_tokens"),
                None,
            );
        }
    }
}

pub fn claude_code(root: &Path, since: f64, by: &mut BTreeMap<String, Totals>) {
    let Ok(projects) = fs::read_dir(root) else { return };
    for project in projects.flatten() {
        let Ok(files) = fs::read_dir(project.path()) else { continue };
        for path in files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")) {
            if mtime(&path) < since {
                continue;
            }
            let mut seen = HashSet::new();
            let sid = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
            for ev in lines(&path) {
                let msg = &ev["message"];
                let us = &msg["usage"];
                if ev["type"] != "assistant" || !us.is_object() {
                    continue;
                }
                if !seen.insert((msg["id"].to_string(), ev["requestId"].to_string())) {
                    continue;
                }
                let u = |k: &str| us[k].as_u64().unwrap_or(0);
                let (read, written) = (u("cache_read_input_tokens"), u("cache_creation_input_tokens"));
                let model = msg["model"].as_str().unwrap_or("").to_string();
                by.entry(format!("Claude Code|{model}")).or_default().add(
                    &sid,
                    &model,
                    1,
                    u("input_tokens") + read + written,
                    read,
                    written,
                    u("output_tokens"),
                    None,
                );
            }
        }
    }
}

pub fn collect(days: f64) -> BTreeMap<String, Totals> {
    let since = util::now() - days * 86400.0;
    let mut by = BTreeMap::new();
    rohand(since, &mut by);
    if let Some(home) = dirs::home_dir() {
        codex(&home.join(".codex").join("sessions"), since, &mut by);
        claude_code(&home.join(".claude").join("projects"), since, &mut by);
    }
    by
}

pub fn report(by: &BTreeMap<String, Totals>, by_model: bool) -> Vec<String> {
    let mut groups: BTreeMap<String, Totals> = BTreeMap::new();
    for (key, t) in by {
        let (tool, model) = key.split_once('|').unwrap_or((key, ""));
        let name = if by_model { format!("{tool} · {model}") } else { tool.to_string() };
        let g = groups.entry(name).or_default();
        g.sessions.extend(t.sessions.iter().cloned());
        g.calls += t.calls;
        g.input += t.input;
        g.cached += t.cached;
        g.written += t.written;
        g.output += t.output;
        g.cost += t.cost;
        g.unpriced += t.unpriced;
    }
    let width = groups.keys().map(|n| n.chars().count()).max().unwrap_or(0).max(8);
    let mut rows =
        vec![format!("{:width$}  sessions   calls     input  cached    output  est. cost at list prices", "")];
    let mut sorted: Vec<(&String, &Totals)> = groups.iter().collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.1.input));
    for (name, g) in sorted {
        let cached = if g.input > 0 { format!("{:.0}%", 100.0 * g.cached as f64 / g.input as f64) } else { "-".into() };
        let cost = format!("${:.2}{}", g.cost, if g.unpriced > 0 { " + unpriced" } else { "" });
        rows.push(format!(
            "{name:width$}  {:>8}  {:>6}  {:>7.2}M  {cached:>6}  {:>7.3}M  {cost}",
            g.sessions.len(),
            g.calls,
            g.input as f64 / 1e6,
            g.output as f64 / 1e6
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_codex_and_claude_code_logs() {
        let dir = tempfile::tempdir().unwrap();
        let codex_dir = dir.path().join("codex/2026/12");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(
            codex_dir.join("rollout-1.jsonl"),
            "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-6.1-sol\"}}\n\
             {\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":1000,\"cached_input_tokens\":500,\"output_tokens\":10}}}}\n",
        )
        .unwrap();
        let claude_dir = dir.path().join("claude/proj");
        fs::create_dir_all(&claude_dir).unwrap();
        let entry = "{\"type\":\"assistant\",\"requestId\":\"r1\",\"message\":{\"id\":\"m1\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":90,\"output_tokens\":5}}}\n";
        fs::write(claude_dir.join("s.jsonl"), format!("{entry}{entry}")).unwrap();
        let mut by = BTreeMap::new();
        codex(&dir.path().join("codex"), 0.0, &mut by);
        claude_code(&dir.path().join("claude"), 0.0, &mut by);
        assert_eq!(by["Codex|gpt-6.1-sol"].input, 1000);
        let c = &by["Claude Code|claude-opus-5-5"];
        assert_eq!((c.calls, c.input, c.cached), (1, 100, 90), "duplicates count once");
        let rows = report(&by, false);
        assert!(rows.iter().any(|r| r.starts_with("Codex")) && rows.iter().any(|r| r.starts_with("Claude Code")));
    }
}
