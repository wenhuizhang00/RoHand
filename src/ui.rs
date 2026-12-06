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
use crate::snapshots::Snapshots;
use crate::{VERSION, auth, hooks, models, util};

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
                Event::Compaction { tokens_before, tokens_after, error: None } => json_line(json!({
                    "type": "compaction", "tokens_before": tokens_before, "estimated_tokens_after": tokens_after})),
                Event::Compaction { tokens_before, error: Some(e), .. } => json_line(json!({
                    "type": "compaction_failed", "tokens_before": tokens_before, "error": e})),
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
            Event::Compaction { tokens_before, tokens_after, error } => match (tokens_after, error) {
                (Some(after), _) => v.line(&s.yellow(&format!(
                    "≡ Older context was summarized: ~{} → ~{} tokens",
                    util::thousands(*tokens_before),
                    util::thousands(*after)
                ))),
                (_, Some(e)) => {
                    v.line(&s.yellow(&format!("≡ Summarizing older context failed; it was kept as it was: {e}")))
                }
                _ => {}
            },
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
  /model [NAME] [PROVIDER]  show the model and the known ones, or switch (PROVIDER: openai-responses, anthropic,
                            openai-chat)
  /effort [LEVEL]           show or set the reasoning effort (none, low, medium, high, xhigh, max, default)
  /thinking                 show or hide the model's reasoning summaries
  /context                  open the model's editable transcript in $EDITOR
  /undo                     restore the files to before your last message (one turn at a time)
  /diff [all|PATH]          what the files changed since your last message (all: the whole session)
  /status, /usage           model, meter, session, Studio; token use over the last 7 days
  /studio                   Roblox Studio bridge status
  /skills, /mcp [NAME]      the skills and MCP servers this session is told about
  /copy                     copy the model's last reply
  /export [PATH]            save the session as a web page (or Markdown, for a .md path)
  /new, /fork, /rename NAME start a fresh session, go on in a copy of this one, or name it
  /resume, /sessions        pick a session of this folder to go on with; list them
  /init, /review, /NAME     message commands: write an AGENTS.md, review your changes, or your own and skills
  /help, /quit
  !COMMAND                  run a command yourself and share its output with the model (!!COMMAND: do not share)
Image files named in a message (dragged in, quoted or typed) go to the model with it.
Keys: Enter sends · a line ending in \\ continues · Ctrl-C stops the model's turn · Ctrl-D quits";

/// RoHand's own commands: a message command of the same name does not replace them.
pub const OWN_COMMANDS: [&str; 24] = [
    "model", "effort", "thinking", "context", "undo", "diff", "status", "usage", "studio", "skills", "mcp", "copy",
    "export", "new", "clear", "fork", "rename", "sessions", "help", "quit", "exit", "login", "logout", "resume",
];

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

fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let candidates: Vec<(&str, Vec<&str>)> = if cfg!(target_os = "macos") {
        vec![("pbcopy", vec![])]
    } else {
        vec![("wl-copy", vec![]), ("xclip", vec!["-selection", "clipboard"]), ("xsel", vec!["--clipboard", "--input"])]
    };
    for (program, args) in candidates {
        if util::which(program).is_none() {
            continue;
        }
        let mut child = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        return child
            .wait()
            .map_err(|e| e.to_string())
            .and_then(|s| if s.success() { Ok(()) } else { Err(format!("{program} failed")) });
    }
    Err("no clipboard program found (pbcopy, wl-copy, xclip or xsel)".into())
}

/// The first time in a folder: whether the person trusts what is in it (its AGENTS.md, project skills and commands).
fn ask_trust(cwd: &Path, style: Style, editor: &mut DefaultEditor) -> bool {
    if let Some(t) = session::trust(cwd) {
        return t;
    }
    println!("{}", style.bold("Do you trust the files in this folder?"));
    println!("{}", style.dim(&format!(" {}", session::project_key(cwd))));
    println!(
        "{}",
        style.dim(" Either way, commands run with your permissions: RoHand has no sandbox. Use a container for code you do not trust.")
    );
    println!("  y  Yes, I trust this folder   {}", style.dim("its AGENTS.md and project skills are loaded"));
    println!("  n  No                         {}", style.dim("its AGENTS.md and project skills are left out"));
    let answer = editor.readline("Trust this folder? [y/N] ").unwrap_or_default();
    let yes = matches!(answer.trim().to_lowercase().as_str(), "y" | "yes");
    let _ = session::set_trust(cwd, yes);
    yes
}

fn ensure_key(cfg: &Config, style: Style) {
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

/// The last assistant reply in a session's journal.
fn last_reply(dir: &Path) -> Option<String> {
    crate::export::timeline(dir).into_iter().rev().find_map(|e| match e {
        crate::export::Entry::Assistant(t) => Some(t),
        _ => None,
    })
}

/// The models RoHand knows by name, as `/model` lists them.
fn known_models(style: Style) -> String {
    let mut out = String::from("\nKnown models:\n");
    for line in models::listing() {
        out.push_str(&format!("  {line}\n"));
    }
    out + &style.dim("/model NAME switches to one of these, or to any other model the service serves.")
}

/// A numbered list of sessions to pick from; None when the person picks none.
pub fn pick_session(found: &[session::SessionInfo], editor: &mut DefaultEditor, style: Style) -> Option<PathBuf> {
    if found.is_empty() {
        println!("{}", style.dim("No sessions in this folder yet."));
        return None;
    }
    for (i, s) in found.iter().enumerate() {
        let when = chrono::DateTime::from_timestamp(s.updated as i64, 0)
            .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        println!(
            "  {:>2}  {when}  {:>3} turns  {}",
            i + 1,
            s.turns,
            util::clip(s.title.as_deref().unwrap_or("(untitled)"), 70)
        );
    }
    let answer = editor.readline("Resume which? (number, Enter for none) ").unwrap_or_default();
    let n: usize = answer.trim().parse().ok()?;
    found.get(n.checked_sub(1)?).map(|s| s.path.clone())
}

struct Repl {
    rt: tokio::runtime::Runtime,
    cwd: PathBuf,
    over: Overrides,
    style: Style,
    show_reasoning: bool,
    trusted: bool,
    settings: serde_json::Map<String, serde_json::Value>,
    agent: Option<Agent>,
    snaps: Option<Arc<Mutex<Snapshots>>>,
    snap_warned: bool,
    pending_context: Vec<String>,
    port: u16,
}

impl Repl {
    fn attach(&mut self, mut agent: Agent) {
        agent.set_observer(observer(Mode::Interactive, self.show_reasoning));
        let sid = agent.dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let (pre, post) = hooks::for_session(&self.settings, &sid, &self.cwd);
        agent.pre_bash_hook = pre;
        agent.post_bash_hook = post;
        let workdir = PathBuf::from(&agent.cfg.workdir);
        self.snaps = Some(Arc::new(Mutex::new(Snapshots::new(&agent.dir, &workdir))));
        self.snap_warned = false;
        self.agent = Some(agent);
    }

    fn open(&mut self, dir: &Path) -> Result<(), String> {
        let mut agent = Agent::open(dir).map_err(|e| format!("could not open the session: {e}"))?;
        agent.start();
        self.attach(agent);
        Ok(())
    }

    fn create(&mut self) -> Result<(), String> {
        let dir =
            session::create(&self.cwd, true, &self.over).map_err(|e| format!("could not create the session: {e}"))?;
        self.open(&dir)
    }

    fn say(&self, text: &str) {
        println!("{text}");
    }

    fn send(&mut self, input: &str) {
        let (images, problems) = match &self.agent {
            Some(a) => crate::inputs::find_images(input, &self.cwd, a.cfg.image_max_bytes),
            None => crate::inputs::find_images(input, &self.cwd, Config::default().image_max_bytes),
        };
        for p in &problems {
            self.say(&self.style.yellow(p));
        }
        if !images.is_empty() {
            let names: Vec<String> =
                images.iter().map(|(p, _)| p.file_name().unwrap_or_default().to_string_lossy().to_string()).collect();
            self.say(&self.style.dim(&format!(
                "Attached {}: {}",
                if names.len() == 1 { "an image" } else { "images" },
                names.join(", ")
            )));
        }
        let mut message = input.to_string();
        if self.agent.is_none() {
            if let Err(e) = self.create() {
                self.say(&self.style.red(&e));
                return;
            }
            let Some(a) = &self.agent else { return };
            let mut prefix = session::context_block(&self.cwd, self.trusted, &a.rohand_cmd, a.cfg.studio_port);
            for shared in self.pending_context.drain(..) {
                prefix.push_str(&shared);
                prefix.push_str("\n\n");
            }
            message = prefix + &message;
        }
        // The files' snapshot is taken while the model is first called: commands wait for it, the model does not.
        let label = util::clip(input.lines().next().unwrap_or(""), 80).to_string();
        let gate = self.snaps.clone().map(|snaps| {
            let (tx, rx) = tokio::sync::watch::channel(false);
            let handle = std::thread::spawn(move || {
                snaps.lock().unwrap().checkpoint(&label);
                let _ = tx.send(true);
            });
            (rx, handle)
        });
        let Some(a) = self.agent.as_mut() else { return };
        let handle = gate.map(|(rx, handle)| {
            a.tools_gate = Some(rx);
            handle
        });
        let token = a.cancel_token();
        let parts: Vec<crate::providers::Part> = images.into_iter().map(|(_, p)| p).collect();
        let outcome = with_interrupt(&self.rt, token, a.submit(&message, parts));
        if let Some(h) = handle {
            let _ = h.join();
        }
        a.tools_gate = None;
        let (status, summary) = match outcome {
            Ok((status, summary)) => {
                match status.as_str() {
                    "replied" | "done" => {
                        if !a.cfg.stream {
                            println!("{summary}");
                        }
                    }
                    "error" => println!("\n{}", self.style.red(&summary)),
                    _ => println!("\n{}", self.style.yellow(&format!("{status}: {summary}"))),
                }
                (status, summary)
            }
            Err(Cancelled) => {
                a.interrupted();
                println!(
                    "\n{}",
                    self.style.yellow("⏹ Stopped. The model keeps what it had; your next message continues.")
                );
                ("interrupted".to_string(), String::new())
            }
        };
        println!("\n{}", footer(a, self.style));
        let sid = a.dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        hooks::post_turn(&self.settings, &sid, &self.cwd, &status, &summary);
        if let Some(snaps) = &self.snaps
            && let Some(why) = snaps.lock().unwrap().disabled.clone()
            && !self.snap_warned
        {
            self.say(&self.style.yellow(&why));
            self.snap_warned = true;
        }
    }

    fn undo(&mut self, editor: &mut DefaultEditor) {
        let (Some(snaps), Some(_)) = (self.snaps.clone(), self.agent.as_ref()) else {
            self.say(&self.style.dim("Nothing to undo: no message was sent in this session yet."));
            return;
        };
        let mut s = snaps.lock().unwrap();
        if let Some(why) = &s.disabled {
            self.say(&self.style.yellow(why));
            return;
        }
        let entries = s.entries();
        let Some(last) = entries.last().cloned() else {
            self.say(&self.style.dim("Nothing to undo in this session."));
            return;
        };
        let changes = match s.changes_since(&last.commit) {
            Ok(c) => c,
            Err(e) => {
                self.say(&self.style.red(&format!("The files could not be compared: {e}")));
                return;
            }
        };
        if changes.is_empty() {
            s.drop_last();
            self.say(
                &self
                    .style
                    .dim(&format!("No file changes since before “{}”. /undo again to go further back.", last.label)),
            );
            return;
        }
        self.say(&format!("Restore the files to how they were before “{}”:", last.label));
        for (status, path) in changes.iter().take(30) {
            let what = match status.as_str() {
                "A" => "remove (added)",
                "D" => "restore (deleted)",
                _ => "restore",
            };
            self.say(&format!("  {} {path}", self.style.dim(&format!("{what:<18}"))));
        }
        if changes.len() > 30 {
            self.say(&self.style.dim(&format!("  … {} more", changes.len() - 30)));
        }
        // No first: Enter by habit must not put files back.
        let answer = editor.readline("Undo these changes? [y/N] ").unwrap_or_default();
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            self.say(&self.style.dim("Kept."));
            return;
        }
        match s.undo() {
            Ok(Some((entry, done))) => {
                let mut names: Vec<String> = done.iter().take(20).map(|(_, p)| p.clone()).collect();
                if done.len() > 20 {
                    names.push(format!("and {} more", done.len() - 20));
                }
                if let Some(a) = self.agent.as_mut() {
                    a.add_note(&format!(
                        "[harness] the user undid the file changes made since their message “{}”; these files are back to \
                         their earlier state: {}.",
                        entry.label,
                        names.join(", ")
                    ));
                }
                self.say(&self.style.green(&format!(
                    "Undone: {} file{} restored. The model will be told with your next message.",
                    done.len(),
                    if done.len() == 1 { "" } else { "s" }
                )));
            }
            Ok(None) => self.say(&self.style.dim("Nothing to undo in this session.")),
            Err(e) => self.say(&self.style.red(&format!("The files could not be restored: {e}"))),
        }
    }

    fn diff(&mut self, args: &[&str]) {
        let Some(snaps) = self.snaps.clone() else {
            self.say(&self.style.dim("No changes yet: no message was sent in this session."));
            return;
        };
        let mut s = snaps.lock().unwrap();
        let entries = s.entries();
        let all = args.first() == Some(&"all");
        let path = args.iter().find(|a| **a != "all").copied();
        let Some(entry) = (if all { entries.first() } else { entries.last() }).cloned() else {
            self.say(&self.style.dim(s.disabled.as_deref().unwrap_or("No checkpoint yet.")));
            return;
        };
        match s.diff(&entry.commit, path, 200_000) {
            Ok(d) if d.files.is_empty() => {
                self.say(&self.style.dim(&format!("No file changes since before “{}”.", entry.label)))
            }
            Ok(d) => {
                self.say(&format!("Changed since before “{}”:", entry.label));
                for f in &d.files {
                    let counts = if f.binary { "binary".to_string() } else { format!("+{} −{}", f.added, f.deleted) };
                    self.say(&format!("  {} {}  {}", f.status, f.path, self.style.dim(&counts)));
                }
                println!();
                for line in d.patch.lines() {
                    let shown = if line.starts_with('+') && !line.starts_with("+++") {
                        self.style.green(line)
                    } else if line.starts_with('-') && !line.starts_with("---") {
                        self.style.red(line)
                    } else if line.starts_with("@@") {
                        self.style.cyan(line)
                    } else {
                        line.to_string()
                    };
                    println!("{shown}");
                }
                if d.cut {
                    self.say(&self.style.dim("… the diff was cut short"));
                }
            }
            Err(e) => self.say(&self.style.red(&format!("No diff: {e}"))),
        }
    }

    /// RoHand's own slash commands. Returns false to quit.
    fn command(&mut self, input: &str, editor: &mut DefaultEditor) -> Option<bool> {
        let mut words = input.split_whitespace();
        let name = words.next().unwrap_or("");
        let args: Vec<&str> = words.collect();
        let style = self.style;
        match name {
            "/quit" | "/exit" => return Some(false),
            "/help" => self.say(HELP),
            "/new" | "/clear" => {
                self.agent = None;
                self.snaps = None;
                self.pending_context.clear();
                self.say(&style.dim("A new session starts with your next message."));
            }
            "/model" => match (self.agent.as_mut(), args.first()) {
                (Some(a), None) => {
                    println!("{} ({}, effort {})", a.cfg.model, a.cfg.provider, a.cfg.effort());
                    self.say(&known_models(style));
                }
                (None, None) => {
                    let cfg = session::new_config(&self.cwd, &self.over);
                    println!("{} ({}, effort {})", cfg.model, cfg.provider, cfg.effort());
                    self.say(&known_models(style));
                }
                (Some(a), Some(model)) => {
                    let provider = match args.get(1).map(|p| Provider::from_name(p)) {
                        Some(Ok(p)) => Some(p),
                        Some(Err(e)) => {
                            println!("{}", style.red(&e));
                            return Some(true);
                        }
                        None => None,
                    };
                    match (provider, session::gateway(&self.settings)) {
                        // Through a gateway the name picks the API; the transcript is converted when it changes.
                        (None, Some(gw)) => {
                            let route = session::gateway_route(model, &gw);
                            let target = Provider::from_name(route.provider).ok();
                            a.switch_model(model, target);
                            route.apply(&mut a.cfg);
                            a.save_config();
                        }
                        (provider, _) => a.switch_model(model, provider),
                    }
                    println!("{}", style.dim(&format!("Model: {} ({})", a.cfg.model, a.cfg.provider)));
                }
                (None, Some(model)) => {
                    self.over.model = Some(model.to_string());
                    if let Some(p) = args.get(1) {
                        self.over.provider = Some(p.to_string());
                    }
                    println!("{}", style.dim(&format!("Model for the new session: {model}")));
                }
            },
            "/effort" => {
                let model = match &self.agent {
                    Some(a) => a.cfg.model.clone(),
                    None => session::new_config(&self.cwd, &self.over).model,
                };
                match (self.agent.as_mut(), args.first().map(|s| s.to_string()), models::effort_in_name(&model)) {
                    (_, Some(_), Some(effort)) => println!(
                        "{}",
                        style.dim(&format!(
                            "{model} is called at {effort} effort, as its name says; /model picks another."
                        ))
                    ),
                    (Some(a), Some(l), None) => {
                        a.set_effort(if l == "default" { None } else { Some(l) });
                        println!("{}", style.dim(&format!("Effort: {}", a.cfg.effort())));
                    }
                    (None, Some(l), None) => {
                        println!("{}", style.dim(&format!("Effort for the new session: {l}")));
                        self.over.effort = Some(l);
                    }
                    (Some(a), None, _) => println!("{}", a.cfg.effort()),
                    (None, None, _) => println!("{}", session::new_config(&self.cwd, &self.over).effort()),
                }
            }
            "/thinking" => {
                self.show_reasoning = !self.show_reasoning;
                if let Some(a) = self.agent.as_mut() {
                    a.set_observer(observer(Mode::Interactive, self.show_reasoning));
                }
                self.say(&style.dim(if self.show_reasoning {
                    "Reasoning summaries are shown."
                } else {
                    "Reasoning summaries are hidden."
                }));
            }
            "/context" => match &self.agent {
                Some(a) => {
                    let editor_cmd =
                        std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".into());
                    let path = a.dir.join("transcript.json");
                    let _ = std::process::Command::new("sh")
                        .arg("-c")
                        .arg(format!("{editor_cmd} {}", util::shell_quote(&path.to_string_lossy())))
                        .status();
                    self.say(&style.dim("Your edits are what the model sees next."));
                }
                None => self.say(&style.dim("No session yet: send a message first.")),
            },
            "/undo" => self.undo(editor),
            "/diff" => self.diff(&args),
            "/status" => {
                match &self.agent {
                    Some(a) => {
                        println!("session {}", a.dir.display());
                        println!("{}", a.status_line());
                        println!("{}", footer(a, style));
                    }
                    None => self.say(&style.dim("No session yet.")),
                }
                self.say(&studio_line(self.port, style));
            }
            "/usage" => {
                if let Some(a) = &self.agent {
                    println!("{}", footer(a, style));
                }
                println!("Token use in the last 7 days:");
                for line in crate::stats::report(&crate::stats::collect(7.0), false) {
                    println!("{line}");
                }
            }
            "/studio" => self.say(&studio_line(self.port, style)),
            "/skills" => {
                let found = session::skills(&self.cwd, self.trusted);
                for (n, d, p) in &found {
                    println!("{n}  {}\n    {}", util::clip(d, 100), style.dim(&p.display().to_string()));
                }
                if found.is_empty() {
                    self.say(&style.dim(
                        "No skills. A skill is a directory with a SKILL.md that opens with name: and description:.",
                    ));
                }
            }
            "/mcp" => {
                let known = crate::mcp::servers(&self.settings);
                match args.first() {
                    None => {
                        for (n, spec) in &known {
                            println!("{n}  {}", style.dim(&crate::mcp::describe(spec)));
                        }
                        if known.is_empty() {
                            self.say(&style.dim("No MCP servers (`rohand mcp add NAME -- COMMAND` adds one)."));
                        }
                    }
                    Some(server) => match crate::mcp::find(&known, server) {
                        Ok(spec) => {
                            let spec = spec.clone();
                            let tools = self.rt.block_on(async {
                                let mut c = crate::mcp::Client::connect(&spec, crate::mcp::TIMEOUT).await?;
                                let t = c.tools().await;
                                c.close().await;
                                t
                            });
                            match tools {
                                Ok(tools) => {
                                    for t in tools {
                                        let first = t["description"]
                                            .as_str()
                                            .unwrap_or("")
                                            .lines()
                                            .next()
                                            .unwrap_or("")
                                            .to_string();
                                        println!(
                                            "{}  {}",
                                            t["name"].as_str().unwrap_or(""),
                                            style.dim(util::clip(&first, 120))
                                        );
                                    }
                                }
                                Err(e) => self.say(&style.red(&format!("{server}: {e:#}"))),
                            }
                        }
                        Err(e) => self.say(&style.yellow(&e.to_string())),
                    },
                }
            }
            "/copy" => match self.agent.as_ref().and_then(|a| last_reply(&a.dir)) {
                Some(reply) => match copy_to_clipboard(&reply) {
                    Ok(()) => self.say(&style.dim("Copied the last reply.")),
                    Err(e) => self.say(&style.yellow(&e)),
                },
                None => self.say(&style.dim("No reply to copy yet.")),
            },
            "/export" => match &self.agent {
                Some(a) => {
                    let id = a.dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let path =
                        args.first().map(PathBuf::from).unwrap_or_else(|| self.cwd.join(format!("rohand-{id}.html")));
                    let markdown = path.extension().is_some_and(|e| e == "md");
                    let text = if markdown { crate::export::markdown(&a.dir) } else { crate::export::html(&a.dir) };
                    match std::fs::write(&path, text) {
                        Ok(()) => self.say(&style.dim(&format!("Exported to {}", path.display()))),
                        Err(e) => self.say(&style.red(&format!("Could not write {}: {e}", path.display()))),
                    }
                }
                None => self.say(&style.dim("No session yet.")),
            },
            "/fork" | "/branch" => {
                match &self.agent {
                    Some(a) => match session::fork(&a.dir) {
                        Ok(dir) => {
                            let id = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                            match self.open(&dir) {
                                Ok(()) => self.say(&style.dim(&format!(
                                    "Now in {id}, a copy of this session; the original stays as it was."
                                ))),
                                Err(e) => self.say(&style.red(&e)),
                            }
                        }
                        Err(e) => self.say(&style.red(&format!("Could not fork: {e}"))),
                    },
                    None => self.say(&style.dim("No session yet.")),
                }
            }
            "/rename" => match (&self.agent, args.is_empty()) {
                (Some(a), false) => {
                    let title = args.join(" ");
                    match session::rename(&a.dir, &title) {
                        Ok(()) => self.say(&style.dim(&format!("Named “{title}”."))),
                        Err(e) => self.say(&style.red(&e.to_string())),
                    }
                }
                (None, _) => self.say(&style.dim("No session yet.")),
                (_, true) => self.say(&style.dim("/rename NAME")),
            },
            "/resume" => {
                let here = self.cwd.to_string_lossy().to_string();
                let found: Vec<session::SessionInfo> =
                    session::all_sessions().into_iter().filter(|s| s.cwd == here).take(15).collect();
                match pick_session(&found, editor, style) {
                    Some(dir) => match self.open(&dir) {
                        Ok(()) => self.say(
                            &style.dim(&format!("Resumed {}.", dir.file_name().unwrap_or_default().to_string_lossy())),
                        ),
                        Err(e) => self.say(&style.red(&e)),
                    },
                    None => self.say(&style.dim("Kept the current session.")),
                }
            }
            "/sessions" => {
                let cwd = self.cwd.to_string_lossy().to_string();
                for s in session::all_sessions().into_iter().filter(|s| s.cwd == cwd).take(15) {
                    println!("{}  {:>3} turns  ${:.2}  {}", s.id, s.turns, s.cost_usd, s.title.unwrap_or_default());
                }
                self.say(&style.dim("Resume one with `rohand --resume ID`."));
            }
            _ => return None,
        }
        Some(true)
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
        let preview = match &self.resume {
            Some(dir) => util::read_json(&dir.join("config.json"))
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default(),
            None => session::new_config(&self.cwd, &self.over),
        };
        let mut repl = Repl {
            rt,
            cwd: self.cwd.clone(),
            over: self.over.clone(),
            style,
            show_reasoning: self.show_reasoning,
            trusted: false,
            settings: session::load_settings(),
            agent: None,
            snaps: None,
            snap_warned: false,
            pending_context: Vec::new(),
            port: preview.studio_port,
        };
        println!("{} {}", style.bold("RoHand"), style.dim(VERSION));
        println!("{}", style.dim(&format!("{} · {} · {}", preview.model, preview.provider, self.cwd.display())));
        println!("{}", studio_line(preview.studio_port, style));
        if let Some(dir) = &self.resume {
            if let Err(e) = repl.open(dir) {
                eprintln!("rohand: {e}");
                return 2;
            }
            if let Some(a) = &repl.agent {
                println!(
                    "{}",
                    style.dim(&format!(
                        "Resumed session {} ({} turns)",
                        a.dir.file_name().unwrap_or_default().to_string_lossy(),
                        a.meta.turn
                    ))
                );
            }
        }
        println!("{}", style.dim("/help for commands · Ctrl-C stops a turn · Ctrl-D quits"));
        if studio::plugin_installed() {
            studio::start_in_background(preview.studio_port);
        }
        if self.resume.is_none() {
            repl.trusted = ask_trust(&self.cwd, style, &mut editor);
        }
        ensure_key(&preview, style);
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
                match repl.agent.as_mut() {
                    Some(a) => a.add_user_context(&shared),
                    None => repl.pending_context.push(shared),
                }
                continue;
            }
            if input.starts_with('/') && !input.starts_with("//") && !input[1..].starts_with(char::is_whitespace) {
                match repl.command(&input, &mut editor) {
                    Some(false) => break,
                    Some(true) => continue,
                    None => {}
                }
                // A message command (the person's own, a skill, /init, /review), sent as the text it stands for.
                match crate::usercommands::expand(&self.cwd, &input, repl.trusted, &OWN_COMMANDS) {
                    Some(message) => {
                        let name = input.split_whitespace().next().unwrap_or("");
                        println!("{}", style.dim(&format!("{name} sends its text to the model")));
                        repl.send(&message);
                    }
                    None => {
                        let head = input.split_whitespace().next().unwrap_or("");
                        // A path such as /usr/local/... is a message, not a command.
                        if head[1..].contains('/') {
                            repl.send(&input);
                        } else {
                            println!("{}", style.yellow(&format!("{head} is not a command; /help lists them")));
                        }
                    }
                }
                continue;
            }
            repl.send(&input);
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
