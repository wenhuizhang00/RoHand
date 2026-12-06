//! The human side: how a running loop is shown in the terminal, headless output, and the interactive session.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rustyline::DefaultEditor;
use rustyline::error::ReadlineError;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::agent::{Agent, Cancelled, Event, Observer};
use crate::config::Config;
use crate::providers::Provider;
use crate::roblox::studio;
use crate::session::{self, Overrides};
use crate::{VERSION, auth, util};

// ---- styling ---------------------------------------------------------------------------------------------------- //

#[derive(Clone, Copy)]
pub struct Style {
    pub color: bool,
}

impl Style {
    pub fn detect(stream_is_tty: bool) -> Style {
        Style { color: stream_is_tty && std::env::var_os("NO_COLOR").is_none() }
    }
    fn paint(&self, code: &str, text: &str) -> String {
        if self.color { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_string() }
    }
    pub fn dim(&self, t: &str) -> String {
        self.paint("2", t)
    }
    pub fn bold(&self, t: &str) -> String {
        self.paint("1", t)
    }
    pub fn cyan(&self, t: &str) -> String {
        self.paint("36", t)
    }
    pub fn green(&self, t: &str) -> String {
        self.paint("32", t)
    }
    pub fn red(&self, t: &str) -> String {
        self.paint("31", t)
    }
    pub fn yellow(&self, t: &str) -> String {
        self.paint("33", t)
    }
    pub fn italic_dim(&self, t: &str) -> String {
        self.paint("2;3", t)
    }
}

// ---- showing the loop ------------------------------------------------------------------------------------------- //

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Everything on stdout, as a conversation.
    Interactive,
    /// Activity on stderr; the final summary goes to stdout from the caller.
    Headless,
    /// One JSON object per line on stdout.
    Json,
}

struct View {
    style: Style,
    mode: Mode,
    at_line_start: bool,
    streamed: bool,
    reasoning: bool,
    show_reasoning: bool,
}

impl View {
    fn out(&self) -> Box<dyn Write> {
        match self.mode {
            Mode::Interactive | Mode::Json => Box::new(std::io::stdout()),
            Mode::Headless => Box::new(std::io::stderr()),
        }
    }

    fn line(&mut self, text: &str) {
        let mut out = self.out();
        if !self.at_line_start {
            let _ = writeln!(out);
        }
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
        self.at_line_start = true;
    }

    fn raw(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut out = self.out();
        let _ = write!(out, "{text}");
        let _ = out.flush();
        self.at_line_start = text.ends_with('\n');
    }
}

/// (exit code, seconds, killed) from the tail line a bash result ends with.
fn result_tail(result: &str) -> (Option<i32>, Option<f64>, bool) {
    let last = result.lines().last().unwrap_or("");
    if last.starts_with("[killed after") {
        return (None, None, true);
    }
    if let Some(inner) = last.strip_prefix("[exit ").and_then(|s| s.strip_suffix("s]")) {
        let (code, secs) = inner.split_once(", ").unwrap_or((inner, ""));
        return (code.parse().ok(), secs.parse().ok(), false);
    }
    (None, None, false)
}

fn json_line(v: serde_json::Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

pub fn observer(mode: Mode, show_reasoning: bool) -> Observer {
    let tty = match mode {
        Mode::Headless => std::io::stderr().is_terminal(),
        _ => std::io::stdout().is_terminal(),
    };
    let view = Arc::new(Mutex::new(View {
        style: Style::detect(tty),
        mode,
        at_line_start: true,
        streamed: false,
        reasoning: false,
        show_reasoning,
    }));
    Arc::new(move |event: &Event| {
        let mut v = view.lock().unwrap();
        if v.mode == Mode::Json {
            match event {
                Event::ModelCall { turn } => json_line(json!({"type": "model_call", "turn": turn})),
                Event::Text(d) => json_line(json!({"type": "text", "delta": d})),
                Event::Reasoning(d) => json_line(json!({"type": "reasoning", "delta": d})),
                Event::ToolStart { name, description, command } => json_line(
                    json!({"type": "tool_start", "name": name, "args": {"command": command, "description": description}}),
                ),
                Event::ToolEnd { name, result } => {
                    json_line(json!({"type": "tool_end", "name": name, "result": result}))
                }
                Event::ContextEdit { when, before, after, tokens_before, tokens_after } => json_line(json!({
                    "type": "context_edit", "when": when, "items_before": before, "items_after": after,
                    "tokens_before": tokens_before, "tokens_after_est": tokens_after})),
                Event::Retry { reason, wait_s, attempt } => {
                    json_line(json!({"type": "retry", "reason": reason, "wait_s": wait_s, "attempt": attempt}))
                }
                Event::Turn { .. } | Event::ReasoningDone | Event::Log(_) => {}
            }
            return;
        }
        let s = v.style;
        match event {
            Event::ModelCall { .. } => {
                v.reasoning = false;
            }
            Event::Text(d) => {
                if v.reasoning {
                    v.reasoning = false;
                    v.line("");
                }
                v.streamed = true;
                v.raw(d);
            }
            Event::Reasoning(d) => {
                if v.show_reasoning {
                    if !v.reasoning {
                        v.reasoning = true;
                        if !v.at_line_start {
                            v.raw("\n");
                        }
                    }
                    let text = s.italic_dim(d);
                    v.raw(&text);
                }
            }
            Event::ReasoningDone => {
                if v.reasoning {
                    v.reasoning = false;
                    v.line("");
                }
            }
            Event::ToolStart { description, command, name } => {
                let title = if description.is_empty() { name.clone() } else { description.clone() };
                v.line(&format!("{} {}", s.cyan("⏺"), title));
                let first = command.lines().next().unwrap_or("");
                let more = if command.lines().count() > 1 { " …" } else { "" };
                if !first.is_empty() {
                    v.line(&s.dim(&format!("  $ {}{more}", util::clip(first, 160))));
                }
            }
            Event::ToolEnd { result, .. } => {
                let (code, secs, killed) = result_tail(result);
                let failed = killed || code.is_some_and(|c| c != 0) || code.is_none();
                let summary = match (killed, code, secs) {
                    (true, _, _) => result.lines().last().unwrap_or("").trim_matches(['[', ']']).to_string(),
                    (_, Some(c), Some(t)) => format!("exit {c} · {t:.1}s"),
                    _ => util::clip(result.lines().next().unwrap_or(""), 160).to_string(),
                };
                if failed {
                    v.line(&format!("  {}", s.red(&format!("⎿ {summary}"))));
                    let body: Vec<&str> = result.lines().collect();
                    let body = &body[..body.len().saturating_sub(1)];
                    for l in body.iter().rev().take(4).rev() {
                        v.line(&s.dim(&format!("    {}", util::clip(l, 200))));
                    }
                } else {
                    v.line(&s.dim(&format!("  ⎿ {summary}")));
                }
            }
            Event::ContextEdit { before, after, tokens_before, tokens_after, .. } => {
                let tokens = match (tokens_before, tokens_after) {
                    (Some(a), Some(b)) => format!(" (~{} → ~{} tokens)", util::thousands(*a), util::thousands(*b)),
                    _ => String::new(),
                };
                v.line(&s.yellow(&format!("✂ The model edited its context: {before} → {after} items{tokens}")));
            }
            Event::Retry { reason, wait_s, attempt } => {
                v.line(&s.yellow(&format!("↻ retry {attempt} in {wait_s:.1}s: {}", util::clip(reason, 200))));
            }
            Event::Turn { .. } | Event::Log(_) => {}
        }
    })
}

/// The meter as the person sees it after a turn.
pub fn footer(agent: &Agent, style: Style) -> String {
    let m = &agent.meta;
    let window = agent.cfg.context_window.map(|w| format!(" / {}", util::thousands(w))).unwrap_or_default();
    let cost = if m.cost_known { format!(" · ${:.2}", m.cost_usd) } else { String::new() };
    style.dim(&format!(
        "─ {} · turn {} · context {}{window} · in {} (cached {}) out {}{cost} · {:.1} min",
        agent.cfg.model,
        m.turn,
        util::thousands(m.last_context_tokens),
        util::thousands(m.input_tokens),
        util::thousands(m.cached_tokens),
        util::thousands(m.output_tokens),
        (util::now() - m.t0) / 60.0
    ))
}

/// Run *fut* until it finishes, cancelling *token* on Ctrl-C (the future then winds down and returns).
pub fn with_interrupt<F: std::future::Future>(
    rt: &tokio::runtime::Runtime,
    token: CancellationToken,
    fut: F,
) -> F::Output {
    rt.block_on(async move {
        let watch = async {
            let _ = tokio::signal::ctrl_c().await;
            token.cancel();
            std::future::pending::<()>().await;
        };
        tokio::select! {
            out = fut => out,
            _ = watch => unreachable!(),
        }
    })
}

// ---- interactive session ---------------------------------------------------------------------------------------- //

const HELP: &str = "\
Commands:
  /model [NAME] [PROVIDER]  show or switch the model (PROVIDER: openai-responses, anthropic, openai-chat)
  /effort [LEVEL]           show or set the reasoning effort (none, low, medium, high, xhigh, max, default)
  /context                  open the model's editable transcript in $EDITOR
  /status                   model, meter, session and Studio connection
  /studio                   Roblox Studio bridge status
  /new                      start a fresh session
  /sessions                 sessions in this folder
  /help, /quit
  !COMMAND                  run a command yourself and share its output with the model (!!COMMAND: do not share)
Keys: Enter sends · a line ending in \\ continues · Ctrl-C stops the model's turn · Ctrl-D quits";

pub struct Interactive {
    pub cwd: PathBuf,
    pub over: Overrides,
    pub resume: Option<PathBuf>,
    pub show_reasoning: bool,
}

fn studio_line(port: u16, style: Style) -> String {
    if !studio::plugin_installed() {
        return style.dim("Studio: plugin not installed (`rohand studio install` connects Roblox Studio)");
    }
    match studio::status_blocking(port, std::time::Duration::from_millis(300)) {
        Some(st) if !studio::connected(&st).is_empty() => {
            let names: Vec<String> = studio::connected(&st)
                .iter()
                .map(|s| format!("{} ({})", s["place"].as_str().unwrap_or("?"), s["context"].as_str().unwrap_or("?")))
                .collect();
            format!("Studio: {} {}", style.green("connected"), names.join(", "))
        }
        _ => style.dim("Studio: plugin installed, not connected right now"),
    }
}

fn run_shell(command: &str, cwd: &Path) -> String {
    match std::process::Command::new("bash").arg("-lc").arg(command).current_dir(cwd).output() {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            let code = out.status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into());
            format!("{}\n[exit {code}]", text.trim_end())
        }
        Err(e) => format!("could not run it: {e}"),
    }
}

fn ask_trust(cwd: &Path, style: Style, editor: &mut DefaultEditor) -> bool {
    if let Some(t) = session::trust(cwd) {
        return t;
    }
    let has_files = !session::project_files(cwd).is_empty();
    if !has_files {
        return false;
    }
    println!(
        "{}",
        style.yellow(&format!(
            "This folder has instructions for agents (AGENTS.md or CLAUDE.md). Trust {}? Trusted folders' instructions and skills go into the model's first message.",
            cwd.display()
        ))
    );
    let answer = editor.readline("Trust this folder? [y/N] ").unwrap_or_default();
    let yes = matches!(answer.trim().to_lowercase().as_str(), "y" | "yes");
    let _ = session::set_trust(cwd, yes);
    yes
}

fn ensure_key(cfg: &Config, style: Style, editor: &mut DefaultEditor) {
    if cfg.auth == "none" || auth::api_key(&cfg.api_key_env()).is_some() {
        return;
    }
    let env = cfg.api_key_env();
    println!(
        "{}",
        style.yellow(&format!(
            "No API key for {} (${env}). Paste one to save it in ~/.rohand/auth.json, or press Enter to skip.",
            cfg.provider
        ))
    );
    let _ = editor;
    match auth::read_secret("API key (typed unseen): ") {
        Ok(key) if !key.is_empty() => {
            let mut store = auth::Store::load();
            store.api_keys.insert(env.clone(), key);
            match store.save() {
                Ok(()) => println!("{}", style.green(&format!("Saved ${env}."))),
                Err(e) => println!("{}", style.red(&format!("Could not save it: {e}"))),
            }
        }
        _ => println!("{}", style.dim("Skipped; model calls will fail until a key is set (`rohand login`).")),
    }
}

impl Interactive {
    pub fn run(self) -> i32 {
        let style = Style::detect(std::io::stdout().is_terminal());
        let rt = match tokio::runtime::Runtime::new() {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("rohand: could not start: {e}");
                return 2;
            }
        };
        let mut editor = match DefaultEditor::new() {
            Ok(e) => e,
            Err(e) => {
                eprintln!("rohand: could not open the terminal: {e}");
                return 2;
            }
        };
        let history = util::home().join("history");
        let _ = editor.load_history(&history);

        let mut agent: Option<Agent> = None;
        if let Some(dir) = &self.resume {
            match Agent::open(dir) {
                Ok(mut a) => {
                    a.start();
                    a.set_observer(observer(Mode::Interactive, self.show_reasoning));
                    agent = Some(a);
                }
                Err(e) => {
                    eprintln!("rohand: could not open the session: {e}");
                    return 2;
                }
            }
        }
        let preview =
            agent.as_ref().map(|a| a.cfg.clone()).unwrap_or_else(|| session::new_config(&self.cwd, &self.over));
        println!("{} {}", style.bold("RoHand"), style.dim(&format!("{VERSION} · Freehand for Roblox")));
        println!("{}", style.dim(&format!("{} · {} · {}", preview.model, preview.provider, self.cwd.display())));
        println!("{}", studio_line(preview.studio_port, style));
        if let Some(a) = &agent {
            println!(
                "{}",
                style.dim(&format!(
                    "Resumed session {} ({} turns)",
                    a.dir.file_name().unwrap_or_default().to_string_lossy(),
                    a.meta.turn
                ))
            );
        }
        println!("{}", style.dim("/help for commands · Ctrl-C stops a turn · Ctrl-D quits"));
        if studio::plugin_installed() {
            studio::start_in_background(preview.studio_port);
        }
        let trusted = if agent.is_some() { false } else { ask_trust(&self.cwd, style, &mut editor) };
        ensure_key(&preview, style, &mut editor);

        let mut pending_context: Vec<String> = Vec::new();
        let mut over = self.over.clone();
        loop {
            let mut text = match editor.readline("› ") {
                Ok(line) => line,
                Err(ReadlineError::Interrupted) => {
                    println!("{}", style.dim("(Ctrl-D quits)"));
                    continue;
                }
                Err(ReadlineError::Eof) => break,
                Err(e) => {
                    eprintln!("rohand: {e}");
                    break;
                }
            };
            while text.ends_with('\\') {
                text.pop();
                text.push('\n');
                match editor.readline("… ") {
                    Ok(more) => text.push_str(&more),
                    Err(_) => break,
                }
            }
            let input = text.trim().to_string();
            if input.is_empty() {
                continue;
            }
            let _ = editor.add_history_entry(input.as_str());
            let _ = editor.save_history(&history);

            if let Some(cmd) = input.strip_prefix("!!") {
                println!("{}", run_shell(cmd, &self.cwd));
                continue;
            }
            if let Some(cmd) = input.strip_prefix('!') {
                let out = run_shell(cmd, &self.cwd);
                println!("{out}");
                let shared = format!("I ran `{cmd}` myself:\n```\n{}\n```", util::truncate_middle(&out, 40000, None));
                match &mut agent {
                    Some(a) => a.add_user_context(&shared),
                    None => pending_context.push(shared),
                }
                continue;
            }
            if input.starts_with('/') {
                let mut words = input.split_whitespace();
                let name = words.next().unwrap_or("");
                let args: Vec<&str> = words.collect();
                match name {
                    "/quit" | "/exit" => break,
                    "/help" => println!("{HELP}"),
                    "/new" | "/clear" => {
                        agent = None;
                        pending_context.clear();
                        println!("{}", style.dim("A new session starts with your next message."));
                    }
                    "/model" => match (&mut agent, args.first()) {
                        (_, None) => {
                            let cfg = agent
                                .as_ref()
                                .map(|a| a.cfg.clone())
                                .unwrap_or_else(|| session::new_config(&self.cwd, &over));
                            println!("{} ({}, effort {})", cfg.model, cfg.provider, cfg.effort());
                        }
                        (Some(a), Some(model)) => {
                            let provider = match args.get(1).map(|p| Provider::from_name(p)) {
                                Some(Ok(p)) => Some(p),
                                Some(Err(e)) => {
                                    println!("{}", style.red(&e));
                                    continue;
                                }
                                None => None,
                            };
                            a.switch_model(model, provider);
                            println!("{}", style.dim(&format!("Model: {} ({})", a.cfg.model, a.cfg.provider)));
                        }
                        (None, Some(model)) => {
                            over.model = Some(model.to_string());
                            if let Some(p) = args.get(1) {
                                over.provider = Some(p.to_string());
                            }
                            println!("{}", style.dim(&format!("Model for the new session: {model}")));
                        }
                    },
                    "/effort" => {
                        let level = args.first().map(|s| s.to_string());
                        match (&mut agent, level) {
                            (Some(a), Some(l)) => {
                                a.set_effort(if l == "default" { None } else { Some(l) });
                                println!("{}", style.dim(&format!("Effort: {}", a.cfg.effort())));
                            }
                            (None, Some(l)) => {
                                over.effort = Some(l.clone());
                                println!("{}", style.dim(&format!("Effort for the new session: {l}")));
                            }
                            (Some(a), None) => println!("{}", a.cfg.effort()),
                            (None, None) => println!("{}", session::new_config(&self.cwd, &over).effort()),
                        }
                    }
                    "/context" => match &agent {
                        Some(a) => {
                            let editor_cmd = std::env::var("VISUAL")
                                .or_else(|_| std::env::var("EDITOR"))
                                .unwrap_or_else(|_| "vi".into());
                            let path = a.dir.join("transcript.json");
                            let _ = std::process::Command::new("sh")
                                .arg("-c")
                                .arg(format!("{editor_cmd} {}", util::shell_quote(&path.to_string_lossy())))
                                .status();
                            println!("{}", style.dim("Your edits are what the model sees next."));
                        }
                        None => println!("{}", style.dim("No session yet: send a message first.")),
                    },
                    "/status" => {
                        match &agent {
                            Some(a) => {
                                println!("session {}", a.dir.display());
                                println!("{}", a.status_line());
                                println!("{}", footer(a, style));
                            }
                            None => println!("{}", style.dim("No session yet.")),
                        }
                        println!("{}", studio_line(preview.studio_port, style));
                    }
                    "/studio" => println!("{}", studio_line(preview.studio_port, style)),
                    "/sessions" => {
                        let cwd = self.cwd.to_string_lossy().to_string();
                        for s in session::all_sessions().into_iter().filter(|s| s.cwd == cwd).take(15) {
                            println!(
                                "{}  {:>3} turns  ${:.2}  {}",
                                s.id,
                                s.turns,
                                s.cost_usd,
                                s.title.unwrap_or_default()
                            );
                        }
                        println!("{}", style.dim("Resume one with `rohand --resume ID`."));
                    }
                    other => println!("{}", style.yellow(&format!("{other} is not a command; /help lists them"))),
                }
                continue;
            }

            // A message for the model. The first one of a session carries the context block.
            let mut message = input.clone();
            if agent.is_none() {
                let dir = match session::create(&self.cwd, true, &over) {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("{}", style.red(&format!("could not create the session: {e}")));
                        continue;
                    }
                };
                let mut a = match Agent::open(&dir) {
                    Ok(a) => a,
                    Err(e) => {
                        eprintln!("{}", style.red(&format!("could not open the session: {e}")));
                        continue;
                    }
                };
                a.start();
                a.set_observer(observer(Mode::Interactive, self.show_reasoning));
                let mut prefix = session::context_block(&self.cwd, trusted, &a.rohand_cmd, a.cfg.studio_port);
                for shared in pending_context.drain(..) {
                    prefix.push_str(&shared);
                    prefix.push_str("\n\n");
                }
                message = prefix + &message;
                agent = Some(a);
            }
            let Some(a) = agent.as_mut() else { continue };
            let token = a.cancel_token();
            let outcome = with_interrupt(&rt, token, a.submit(&message, Vec::new()));
            match outcome {
                Ok((status, summary)) => {
                    let streamed = summary.is_empty() || a.cfg.stream;
                    match status.as_str() {
                        "replied" | "done" => {
                            if !streamed {
                                println!("{summary}");
                            }
                        }
                        "error" => println!("\n{}", style.red(&summary)),
                        _ => println!("\n{}", style.yellow(&format!("{status}: {summary}"))),
                    }
                }
                Err(Cancelled) => {
                    a.interrupted();
                    println!(
                        "\n{}",
                        style.yellow("⏹ Stopped. The model keeps what it had; your next message continues.")
                    );
                }
            }
            println!("\n{}", footer(a, style));
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_result_tails() {
        assert_eq!(result_tail("hello\n[exit 0, 0.1s]"), (Some(0), Some(0.1), false));
        assert_eq!(result_tail("[exit 2, 3.0s]"), (Some(2), Some(3.0), false));
        assert_eq!(result_tail("x\n[killed after 5s timeout]"), (None, None, true));
    }
}
