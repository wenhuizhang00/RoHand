//! RoHand runtime: one loop; the model decides everything else, including what stays in its context.
//!
//! A run lives in a session directory. Only transcript edits are adopted at run time:
//!
//! * `prompt.md`: system prompt; loaded once at startup
//! * `config.json`: runtime settings; loaded once at startup (each key documented in the file)
//! * `task.md`: the task statement of a headless run (first user message)
//! * `transcript.json`: the items sent to the model, rewritten after every turn; an edited file replaces the in-memory
//!   transcript before the next call (reverted, with the error shown, if the API rejects it)
//! * `log/`: journal.jsonl (every call, tool and note), harness.log, outputs/ (full tool outputs), result.md
//! * `.state/`: meta.json (counters, hashes), transcript.last_good.json, session.lock
//!
//! The call trace (every request as sent, every outcome, every context edit) is kept outside this tree.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::providers::{self, CallError, Part, Provider, Request, Response, StreamEvent};
use crate::trace::{Trace, trace_dir};
use crate::util::{self, now, sha_hex};
use crate::{VERSION, auth, pricing, shellenv};

pub const NO_RESULT: &str = "[harness] this tool call has no result: the agent process stopped before it returned";
pub const INTERRUPTED: &str = "[interrupted by the user before this finished]";
const RETRY_DELAY_S: f64 = 0.2;
const IMAGE_TOKENS_EST: u64 = 1500;
const LOCAL_REFUSED_TRIES: u32 = 3;
const OUTPUT_READ_CAP: u64 = 4_000_000;
/// Error codes that retrying cannot fix.
const NON_RETRYABLE_CODES: [&str; 13] = [
    "insufficient_quota",
    "quota_exceeded",
    "usage_limit_reached",
    "billing_hard_limit_reached",
    "invalid_api_key",
    "authentication_error",
    "permission_error",
    "invalid_request_error",
    "context_length_exceeded",
    "model_not_found",
    "content_policy_violation",
    "not_found_error",
    "billing_error",
];
/// The APIs' answers to a tool call without a result (Messages, Responses, Chat Completions).
const UNPAIRED: [&str; 5] = [
    "`tool_use` ids were found without `tool_result` blocks",
    "no tool output found for function call",
    "must be followed by tool messages responding to each",
    "number of function response parts",
    "not the same number of function calls and responses",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub turn: u64,
    pub t0: f64,
    pub status: String,
    pub finish_summary: Option<String>,
    pub model_calls: u64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_usd: f64,
    pub cost_known: bool,
    pub last_context_tokens: u64,
    pub model_latency_s: f64,
    pub tool_calls: u64,
    pub bash_calls: u64,
    pub transcript_edits: u64,
    pub crashes: u64,
    pub transcript_sha: String,
    pub transcript_edit_pending: bool,
    pub version: String,
    pub session_id: String,
    pub elapsed_s: f64,
    /// The last request's real input size and the transcript prefix it covered (estimates for compaction).
    pub compaction_usage: Option<Value>,
}

impl Default for Meta {
    fn default() -> Self {
        Meta {
            turn: 0,
            t0: now(),
            status: "running".into(),
            finish_summary: None,
            model_calls: 0,
            input_tokens: 0,
            cached_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            cost_usd: 0.0,
            cost_known: true,
            last_context_tokens: 0,
            model_latency_s: 0.0,
            tool_calls: 0,
            bash_calls: 0,
            transcript_edits: 0,
            crashes: 0,
            transcript_sha: String::new(),
            transcript_edit_pending: false,
            version: VERSION.into(),
            session_id: uuid::Uuid::new_v4().simple().to_string(),
            elapsed_s: 0.0,
            compaction_usage: None,
        }
    }
}

/// What a display sees of the loop.
#[derive(Debug, Clone)]
pub enum Event {
    ModelCall { turn: u64 },
    Text(String),
    Reasoning(String),
    ReasoningDone,
    ToolStart { name: String, description: String, command: String },
    ToolEnd { name: String, result: String },
    ContextEdit { when: String, before: usize, after: usize, tokens_before: Option<u64>, tokens_after: Option<u64> },
    Retry { reason: String, wait_s: f64, attempt: u32 },
    Turn { status_line: String },
    Compaction { tokens_before: u64, tokens_after: Option<u64>, error: Option<String> },
    Log(String),
}

pub type Observer = Arc<dyn Fn(&Event) + Send + Sync>;

/// The person stopped the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// An API call that failed for good. `status` 0: no answer at all (the connection, not the service).
#[derive(Debug, Clone)]
pub struct ModelError {
    pub status: u16,
    pub body: String,
    pub code: Option<String>,
    pub retried_s: f64,
}

impl ModelError {
    fn new(status: u16, body: impl Into<String>) -> ModelError {
        let body = body.into();
        ModelError { status, code: providers::error_code(&body), body, retried_s: 0.0 }
    }

    fn rejects_transcript_edit(&self) -> bool {
        let message = providers::error_detail(&self.body).to_lowercase();
        match self.status {
            400 => true,
            422 => {
                message.contains(".content")
                    && ["missing field", "invalid type", "unknown variant", "unknown field"]
                        .iter()
                        .any(|p| message.contains(p))
            }
            200 if matches!(self.code.as_deref(), Some("validation_error" | "invalid_request_error")) => {
                message.contains("no tool call found for function call output")
                    || UNPAIRED.iter().any(|p| message.contains(p))
            }
            _ => false,
        }
    }
}

enum Failure {
    Cancelled,
    Model(ModelError),
}

fn image_input_error(body: &str) -> bool {
    let b = body.to_lowercase();
    b.contains("input_image image_url normalization error")
        || b.contains("invalid_image")
        || b.contains("invalid image")
        || (b.contains("image data") && (b.contains("invalid") || b.contains("decode")))
}

/// Exponential backoff from 200 ms with ±10% jitter.
pub fn retry_delay(attempt: u32) -> f64 {
    let jitter = 0.9 + (uuid::Uuid::new_v4().as_bytes()[0] as f64 / 255.0) * 0.2;
    (RETRY_DELAY_S * 2f64.powi(attempt.min(16) as i32)).min(60.0) * jitter
}

/// Seconds between attempts while no connection can be made: 5, 10, 20, 40, then 60.
pub fn connection_wait(attempt: u32) -> f64 {
    (5.0 * 2f64.powi(attempt.min(4) as i32)).min(60.0)
}

/// (JSON characters without image data, number of images): an image is hundreds of KB of base64 but only a thousand
/// or two tokens, so a context estimate scaled by bytes must leave images out.
fn text_size(items: &[Value]) -> (usize, usize) {
    fn strip(v: &Value, images: &mut usize) -> Value {
        match v {
            Value::Object(m) => {
                if matches!(m.get("type").and_then(Value::as_str), Some("input_image" | "image" | "image_url")) {
                    *images += 1;
                    return json!({"type": m["type"]});
                }
                Value::Object(m.iter().map(|(k, x)| (k.clone(), strip(x, images))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(|x| strip(x, images)).collect()),
            other => other.clone(),
        }
    }
    let mut images = 0;
    let stripped: Vec<Value> = items.iter().map(|v| strip(v, &mut images)).collect();
    (serde_json::to_string(&stripped).map(|s| s.len()).unwrap_or(0), images)
}

/// The context after an edit, from the context before it (*t0* tokens): text scaled by its size, images counted.
fn estimate_tokens(t0: u64, before: &[Value], after: &[Value]) -> Option<u64> {
    let (b, bi) = text_size(before);
    let (a, ai) = text_size(after);
    if t0 == 0 || b == 0 {
        return None;
    }
    let text = t0.saturating_sub(bi as u64 * IMAGE_TOKENS_EST);
    Some((text as f64 * a as f64 / b as f64).round() as u64 + ai as u64 * IMAGE_TOKENS_EST)
}

/// Why a tool call cannot run as given, or None. Streamed tool inputs can arrive truncated or mistyped.
fn invalid_arguments(name: &str, args: &Value) -> Option<String> {
    let Some(obj) = args.as_object() else {
        return Some(format!("{name}: arguments must be a JSON object; nothing was run"));
    };
    if name == "bash" {
        if !obj.get("command").is_some_and(Value::is_string) {
            let received = util::clip(&args.to_string(), 500).to_string();
            return Some(format!(
                "bash: missing or invalid argument(s) command; nothing was run. Received: {received}"
            ));
        }
        if let Some(t) = obj.get("timeout_s").filter(|t| !t.is_null()) {
            let ok = t.is_number() || t.as_str().is_some_and(|s| s.trim().parse::<f64>().is_ok());
            if !ok {
                return Some("bash: timeout_s must be a number of seconds; nothing was run".into());
            }
        }
    }
    None
}

/// An advisory lock per session directory, so two processes cannot run turns in one session at once.
pub struct SessionLock {
    _file: File,
}

impl SessionLock {
    pub fn acquire(state_dir: &Path) -> Result<SessionLock, String> {
        fs::create_dir_all(state_dir).map_err(|e| e.to_string())?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(state_dir.join("session.lock"))
            .map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                return Err("this session is already running in another RoHand process".into());
            }
        }
        Ok(SessionLock { _file: file })
    }
}

#[derive(Serialize)]
struct TranscriptFile<'a> {
    items: &'a [Value],
}

pub struct Agent {
    pub dir: PathBuf,
    log_dir: PathBuf,
    state_dir: PathBuf,
    out_dir: PathBuf,
    pub cfg: Config,
    pub prompt: String,
    pub items: Vec<Value>,
    pub meta: Meta,
    pub provider: Provider,
    transcript_sha: String,
    saved_len: usize,
    saved_bytes: usize,
    edited_pending: bool,
    context_est: Option<u64>,
    notes: Vec<String>,
    client: reqwest::Client,
    trace: Trace,
    req_n: Option<u64>,
    request_ends: Vec<usize>,
    observer: Option<Observer>,
    cancel: CancellationToken,
    /// Messages typed while the model works, delivered at its next step.
    pub inbox: Arc<Mutex<Vec<String>>>,
    tools: Vec<Value>,
    retry_waited: f64,
    /// How bash reaches this binary (fills `{rohand}` in the prompt).
    pub rohand_cmd: String,
    /// The person's hooks: a pre_bash hook can refuse a command; post_bash sees each one that ran.
    pub pre_bash_hook: Option<crate::hooks::PreBash>,
    pub post_bash_hook: Option<crate::hooks::PostBash>,
    /// Set while the files' snapshot for /undo is taken: no command runs before it is done.
    pub tools_gate: Option<tokio::sync::watch::Receiver<bool>>,
    /// A compaction summary being asked for: its own prompt and items, no tools.
    summary: Option<SummaryRequest>,
}

struct SummaryRequest {
    cfg: Config,
    prompt: String,
    items: Vec<Value>,
}

impl Agent {
    pub fn open(dir: &Path) -> std::io::Result<Agent> {
        let log_dir = dir.join("log");
        let state_dir = dir.join(".state");
        let out_dir = log_dir.join("outputs");
        for d in [&log_dir, &state_dir, &out_dir] {
            fs::create_dir_all(d)?;
        }
        let user = std::env::var("USER").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| "the current user".into());
        let client = reqwest::Client::builder()
            .user_agent(format!("rohand/{VERSION}"))
            .connect_timeout(Duration::from_secs(30))
            .build()
            .map_err(std::io::Error::other)?;
        Ok(Agent {
            dir: dir.to_path_buf(),
            log_dir,
            state_dir,
            out_dir,
            cfg: Config::default(),
            prompt: String::new(),
            items: Vec::new(),
            meta: Meta::default(),
            provider: Provider::Responses,
            transcript_sha: String::new(),
            saved_len: 0,
            saved_bytes: 0,
            edited_pending: false,
            context_est: None,
            notes: Vec::new(),
            client,
            trace: Trace::new(trace_dir(dir)),
            req_n: None,
            request_ends: Vec::new(),
            observer: None,
            cancel: CancellationToken::new(),
            inbox: Arc::new(Mutex::new(Vec::new())),
            tools: vec![providers::bash_tool(&user)],
            retry_waited: 0.0,
            rohand_cmd: util::own_command(),
            pre_bash_hook: None,
            post_bash_hook: None,
            tools_gate: None,
            summary: None,
        })
    }

    pub fn set_observer(&mut self, observer: Observer) {
        self.observer = Some(observer);
    }

    fn observe(&self, event: Event) {
        if let Some(o) = &self.observer {
            o(&event);
        }
    }

    /// The token that stops the next turn; a fresh one once the previous turn was cancelled.
    pub fn cancel_token(&mut self) -> CancellationToken {
        if self.cancel.is_cancelled() {
            self.cancel = CancellationToken::new();
        }
        self.cancel.clone()
    }

    fn check_cancel(&self) -> Result<(), Cancelled> {
        if self.cancel.is_cancelled() { Err(Cancelled) } else { Ok(()) }
    }

    async fn sleep(&self, seconds: f64) -> Result<(), Cancelled> {
        tokio::select! {
            _ = self.cancel.cancelled() => Err(Cancelled),
            _ = tokio::time::sleep(Duration::from_secs_f64(seconds.max(0.0))) => Ok(()),
        }
    }

    // ---- files ------------------------------------------------------------------------------------------------- //

    pub fn log(&self, msg: &str) {
        let line = format!("{} {msg}\n", chrono::Local::now().format("%H:%M:%S"));
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(self.log_dir.join("harness.log")) {
            let _ = f.write_all(line.as_bytes());
        }
        self.observe(Event::Log(msg.to_string()));
    }

    fn journal(&self, kind: &str, fields: Value) {
        let mut rec = Map::new();
        rec.insert("ts".into(), json!((now() * 1000.0).round() / 1000.0));
        rec.insert("turn".into(), json!(self.meta.turn));
        rec.insert("kind".into(), json!(kind));
        if let Value::Object(m) = fields {
            rec.extend(m);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(self.log_dir.join("journal.jsonl")) {
            let _ = writeln!(f, "{}", Value::Object(rec));
        }
    }

    pub fn load_config(&mut self) {
        let p = self.dir.join("config.json");
        let raw = match fs::read(&p) {
            Ok(raw) => raw,
            Err(_) => {
                let _ = util::write_json(&p, &Config::default().with_doc());
                return;
            }
        };
        match serde_json::from_slice::<Config>(&raw) {
            Ok(cfg) => match cfg.compaction.as_ref().and_then(crate::compaction::validate) {
                Some(problem) => self.notes.push(format!(
                    "[harness] config.json could not be used ({problem}); the previous settings stay in effect."
                )),
                None => self.cfg = cfg,
            },
            Err(e) => self
                .notes
                .push(format!("[harness] config.json could not be read ({e}); the previous settings stay in effect.")),
        }
    }

    /// Persist the running settings (a /model or /effort pick) so a resumed session keeps them.
    pub fn save_config(&self) {
        let mut cfg = self.cfg.clone();
        if cfg.doc.is_none() {
            cfg = cfg.with_doc();
        }
        let _ = util::write_json(&self.dir.join("config.json"), &cfg);
    }

    pub fn load_prompt(&mut self) {
        let p = self.dir.join("prompt.md");
        let raw = fs::read_to_string(&p).unwrap_or_else(|_| {
            let text = crate::session::PROMPT.to_string();
            let _ = fs::write(&p, &text);
            text
        });
        // The prompt names the transcript by its real path, an image in the words of the transcript's API, and this
        // binary as bash reaches it.
        self.prompt = raw
            .replace("{transcript_path}", &self.dir.join("transcript.json").to_string_lossy())
            .replace("{image_part}", self.provider.image_part())
            .replace("{rohand}", &self.rohand_cmd);
        if self.cfg.progress_updates {
            self.prompt.push_str(crate::progress::PROMPT);
        }
    }

    /// A note for the model, delivered with the next request (e.g. that the person undid file changes).
    pub fn add_note(&mut self, text: &str) {
        self.notes.push(text.to_string());
    }

    fn append_note(&mut self, text: &str) {
        let note = self.provider.note(text);
        self.items.push(note);
    }

    fn flush_notes(&mut self) {
        if !self.notes.is_empty() {
            let text = self.notes.join("\n");
            self.notes.clear();
            self.append_note(&text);
        }
    }

    /// Give tool calls left without a result (a crash mid-turn) an error result, so the next request is valid.
    fn repair_tool_pairs(&mut self) -> usize {
        let added = self.provider.pair_calls(&mut self.items, NO_RESULT);
        if added > 0 {
            self.notes.push(format!(
                "[harness] {added} tool call(s) had no result because the agent process stopped before they \
                 returned; each got an error result. Re-run them if still needed."
            ));
            self.journal("tool_result_repair", json!({"added": added}));
            self.save_transcript(true);
            self.save_meta();
        }
        added
    }

    pub fn save_transcript(&mut self, good: bool) {
        self.meta.transcript_edit_pending = self.edited_pending;
        let path = self.dir.join("transcript.json");
        match util::write_json(&path, &TranscriptFile { items: &self.items }) {
            Ok(raw) => {
                self.saved_bytes = raw.len();
                self.transcript_sha = sha_hex(&raw);
                self.saved_len = self.items.len();
                self.meta.transcript_sha = self.transcript_sha.clone();
                // An edited transcript becomes "last good" only once the API has accepted it.
                if good && !self.edited_pending {
                    let _ = fs::copy(&path, self.state_dir.join("transcript.last_good.json"));
                }
            }
            Err(e) => self.log(&format!("could not write transcript.json: {e}")),
        }
    }

    /// Adopt an edited transcript.json. Items appended since the file was written (this turn's model output and tool
    /// results, when the edit happened mid-turn through bash) are kept after the edited items.
    fn load_transcript_if_edited(&mut self, when: &str) {
        let p = self.dir.join("transcript.json");
        let Ok(raw) = fs::read(&p) else { return };
        let digest = sha_hex(&raw);
        if digest == self.transcript_sha {
            return;
        }
        let saved = self.saved_len.min(self.items.len());
        let tail: Vec<Value> = self.items[saved..].to_vec();
        let parsed = serde_json::from_slice::<Value>(&raw).map_err(|e| e.to_string()).and_then(|v| {
            let items = if v.is_object() { v.get("items").cloned().unwrap_or(Value::Null) } else { v };
            match items {
                Value::Array(a) if a.iter().all(Value::is_object) => Ok(a),
                _ => Err("expected {\"items\": [ {...}, ... ]}".to_string()),
            }
        });
        let edited = match parsed {
            Ok(items) => items,
            Err(e) => {
                self.notes.push(format!(
                    "[harness] transcript.json was edited but could not be loaded ({e}); the previous transcript is used."
                ));
                self.transcript_sha = digest;
                return;
            }
        };
        let old: Vec<Value> = self.items[..saved].to_vec();
        self.trace.edit(self.meta.turn, when, &old, &edited);
        let n = edited.len();
        let t0 = self.context_est.unwrap_or(self.meta.last_context_tokens);
        let t1 = estimate_tokens(t0, &old, &edited);
        self.items = edited;
        self.items.extend(tail.iter().cloned());
        self.transcript_sha = digest;
        self.edited_pending = true;
        self.meta.transcript_edits += 1;
        self.context_est = t1;
        let kept = if tail.is_empty() {
            String::new()
        } else {
            format!("; the {} items of the current turn were appended after them", tail.len())
        };
        self.notes.push(format!("[harness] loaded your edited transcript.json ({saved} -> {n} items{kept})."));
        self.journal(
            "transcript_edit",
            json!({"when": when, "items_before": saved, "items_after": n, "tail": tail.len(),
                   "bytes_before": self.saved_bytes, "bytes_after": raw.len(),
                   "tokens_before": (t0 > 0).then_some(t0), "tokens_after_est": t1}),
        );
        self.observe(Event::ContextEdit {
            when: when.into(),
            before: saved,
            after: n,
            tokens_before: (t0 > 0).then_some(t0),
            tokens_after: t1,
        });
    }

    pub fn save_meta(&mut self) {
        self.meta.elapsed_s = ((now() - self.meta.t0) * 10.0).round() / 10.0;
        let _ = util::write_json(&self.state_dir.join("meta.json"), &self.meta);
    }

    /// Resume after a restart. Returns true when a previous state existed.
    fn load_state(&mut self) -> bool {
        let Some(meta) = util::read_json(&self.state_dir.join("meta.json")) else { return false };
        let Ok(meta) = serde_json::from_value::<Meta>(meta) else { return false };
        self.meta = meta;
        self.edited_pending = self.meta.transcript_edit_pending;
        let p = self.dir.join("transcript.json");
        if let Ok(raw) = fs::read(&p) {
            let items = serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v["items"].as_array().cloned());
            match items {
                Some(items) => {
                    self.items = items;
                    self.transcript_sha = sha_hex(&raw);
                }
                None => {
                    let good = util::read_json(&self.state_dir.join("transcript.last_good.json"));
                    self.items = good.and_then(|v| v["items"].as_array().cloned()).unwrap_or_default();
                    self.transcript_sha = String::new();
                }
            }
            self.saved_len = self.items.len();
        }
        true
    }

    /// Load state, config and prompt. Returns whether an earlier run of this session was resumed.
    pub fn start(&mut self) -> bool {
        let resumed = self.load_state();
        self.load_config();
        self.provider = Provider::from_name(&self.cfg.provider).unwrap_or_else(|e| {
            self.notes.push(format!("[harness] {e}; using {}", Provider::Responses.name()));
            Provider::Responses
        });
        self.load_prompt();
        if resumed {
            self.repair_tool_pairs();
        }
        resumed
    }

    // ---- model ------------------------------------------------------------------------------------------------- //

    fn credentials(&self) -> Option<String> {
        if self.cfg.auth == "none" {
            return None;
        }
        auth::api_key(&self.cfg.api_key_env())
    }

    /// Wait before another attempt. Ok(false): the optional `retry_budget_s` would be exceeded, so give up instead.
    async fn backoff(&mut self, wait: f64, reason: &str, attempt: u32) -> Result<bool, Cancelled> {
        if self.cfg.retry_budget_s.is_some_and(|budget| self.retry_waited + wait > budget) {
            return Ok(false);
        }
        self.log(&format!("model call failed ({reason}); retrying in {wait:.1}s (retry {})", attempt + 1));
        self.observe(Event::Retry { reason: reason.into(), wait_s: wait, attempt: attempt + 1 });
        self.sleep(wait).await?;
        self.retry_waited += wait;
        Ok(true)
    }

    async fn send_once(&mut self, token: Option<&str>) -> Result<Response, CallError> {
        let no_tools: Vec<Value> = Vec::new();
        let req = match &self.summary {
            Some(s) => Request {
                cfg: &s.cfg,
                prompt: &s.prompt,
                items: &s.items,
                tools: &no_tools,
                session_id: &self.meta.session_id,
                request_ends: &[],
            },
            None => Request {
                cfg: &self.cfg,
                prompt: &self.prompt,
                items: &self.items,
                tools: &self.tools,
                session_id: &self.meta.session_id,
                request_ends: &self.request_ends,
            },
        };
        let prepared = self.provider.prepare(&req)?;
        let n = self.trace.request(&prepared.body, prepared.key, self.meta.turn, &prepared.cache_points);
        self.req_n = Some(n);
        let observer = self.observer.clone();
        let summary = Arc::new(Mutex::new(String::new()));
        let summaries = Arc::new(Mutex::new(Vec::<String>::new()));
        let (sum, sums) = (summary.clone(), summaries.clone());
        let mut on_event = move |ev: StreamEvent| {
            let event = match ev {
                StreamEvent::Text(t) => Event::Text(t),
                StreamEvent::Reasoning(t) => {
                    sum.lock().unwrap().push_str(&t);
                    Event::Reasoning(t)
                }
                StreamEvent::ReasoningDone => {
                    let text = std::mem::take(&mut *sum.lock().unwrap());
                    if !text.is_empty() {
                        sums.lock().unwrap().push(text);
                    }
                    Event::ReasoningDone
                }
            };
            if let Some(o) = &observer {
                o(&event);
            }
        };
        let idle = Duration::from_millis(self.cfg.stream_idle_timeout_ms.max(1));
        let started = Instant::now();
        let result = self.provider.send(&self.client, &prepared, token, idle, &self.cancel, &mut on_event).await;
        let latency = started.elapsed().as_secs_f64();
        match &result {
            Ok(resp) => {
                let mut fields = Map::new();
                fields.insert("latency_s".into(), json!((latency * 1000.0).round() / 1000.0));
                fields.insert("output".into(), resp.output.clone());
                fields.insert(
                    "usage".into(),
                    json!({
                    "input_tokens": resp.usage.input_tokens, "cached_tokens": resp.usage.cached_tokens,
                    "cache_write_tokens": resp.usage.cache_write_tokens, "output_tokens": resp.usage.output_tokens}),
                );
                self.trace.response(n, true, fields);
                for text in summaries.lock().unwrap().drain(..) {
                    self.trace.note(Some(n), "summary", Map::from_iter([("text".to_string(), json!(text))]));
                    self.journal("reasoning", json!({"text": util::clip(&text, 20000)}));
                }
                if self.provider == Provider::Anthropic && self.summary.is_none() {
                    let len = prepared.body["messages"].as_array().map(Vec::len).unwrap_or(0);
                    self.request_ends.push(len);
                    let excess = self.request_ends.len().saturating_sub(3);
                    self.request_ends.drain(..excess);
                }
            }
            Err(e) => {
                let mut fields = Map::new();
                fields.insert("latency_s".into(), json!((latency * 1000.0).round() / 1000.0));
                let (kind, status, error) = match e {
                    CallError::Status { status, body, .. } => ("status", Some(*status), body.clone()),
                    CallError::Stream { body, .. } => ("stream", Some(200), body.clone()),
                    CallError::Interrupted(m) => ("interrupted", None, m.clone()),
                    CallError::Network { message, .. } => ("network", None, message.clone()),
                    CallError::Cancelled => ("cancelled", None, String::new()),
                };
                fields.insert("error_type".into(), json!(kind));
                fields.insert("status".into(), json!(status));
                fields.insert("error".into(), json!(error));
                self.trace.response(n, false, fields);
            }
        }
        result.map(|mut r| {
            r.latency_s = latency;
            r
        })
    }

    async fn call_model(&mut self) -> Result<Response, Failure> {
        let req_limit = self.cfg.request_max_retries.min(100);
        let stream_limit = self.cfg.stream_max_retries.min(100);
        let (mut req_tries, mut stream_tries, mut conn_tries, mut refused) = (0u32, 0u32, 0u32, 0u32);
        self.retry_waited = 0.0;
        loop {
            self.check_cancel().map_err(|_| Failure::Cancelled)?;
            let token = self.credentials();
            let err = match self.send_once(token.as_deref()).await {
                Ok(resp) => return Ok(resp),
                Err(CallError::Cancelled) => return Err(Failure::Cancelled),
                Err(e) => e,
            };
            self.check_cancel().map_err(|_| Failure::Cancelled)?;
            let give_up = |mut e: ModelError, waited: f64| {
                e.retried_s = waited;
                Failure::Model(e)
            };
            let (wait, reason, attempt, last) = match err {
                CallError::Status { status, body, retry_after } => {
                    let e = ModelError::new(status, body);
                    let fatal = e.code.as_deref().is_some_and(|c| NON_RETRYABLE_CODES.contains(&c));
                    let retryable = matches!(status, 408 | 409 | 429) || status >= 500;
                    if fatal || !retryable || req_tries >= req_limit {
                        return Err(give_up(e, self.retry_waited));
                    }
                    req_tries += 1;
                    let wait = retry_after.unwrap_or_else(|| retry_delay(req_tries - 1));
                    (wait, format!("HTTP {status}"), req_tries - 1, e)
                }
                CallError::Stream { code, body, retry_after } => {
                    let e = ModelError::new(200, body);
                    let code_s = code.clone().unwrap_or_default();
                    let fatal = NON_RETRYABLE_CODES.contains(&code_s.as_str())
                        || image_input_error(&e.body)
                        || (self.edited_pending && e.rejects_transcript_edit())
                        || (matches!(code_s.as_str(), "server_overloaded" | "policy_capacity_unavailable")
                            && retry_after.is_none());
                    if fatal || stream_tries >= stream_limit {
                        return Err(give_up(e, self.retry_waited));
                    }
                    stream_tries += 1;
                    let reason = format!("the stream failed ({})", code.unwrap_or_else(|| "error".into()));
                    (retry_after.unwrap_or_else(|| retry_delay(stream_tries - 1)), reason, stream_tries - 1, e)
                }
                CallError::Interrupted(message) => {
                    let e = ModelError::new(0, message.clone());
                    if stream_tries >= stream_limit {
                        return Err(give_up(e, self.retry_waited));
                    }
                    stream_tries += 1;
                    (retry_delay(stream_tries - 1), message, stream_tries - 1, e)
                }
                CallError::Network { message, refused_local, connect } => {
                    let e = ModelError::new(0, message.clone());
                    if refused_local {
                        refused += 1;
                        if refused >= LOCAL_REFUSED_TRIES {
                            let base = self.cfg.api_base();
                            let text = format!(
                                "nothing is listening at {base} (the connection was refused). That address is on this \
                                 machine: start the server there (a gateway such as LiteLLM, or Ollama), or point \
                                 api_base at the right port. Not retried for longer, because waiting does not start a \
                                 server"
                            );
                            return Err(give_up(ModelError::new(0, text), self.retry_waited));
                        }
                    }
                    if req_tries < req_limit {
                        req_tries += 1;
                        (retry_delay(req_tries - 1), message, req_tries - 1, e)
                    } else if connect && !refused_local && self.cfg.unbounded_connection_retries {
                        // A lost network can come back without a new message from the person: wait until stopped.
                        conn_tries += 1;
                        let reason = format!("{message}; waiting for the network");
                        (connection_wait(conn_tries - 1), reason, conn_tries - 1, e)
                    } else {
                        return Err(give_up(e, self.retry_waited));
                    }
                }
                CallError::Cancelled => return Err(Failure::Cancelled),
            };
            match self.backoff(wait, &reason, attempt).await {
                Err(Cancelled) => return Err(Failure::Cancelled),
                Ok(false) => return Err(give_up(last, self.retry_waited)),
                Ok(true) => {}
            }
        }
    }

    /// A failed model call in words the person can act on: who answered, what it means, the service's own message.
    pub fn failure_text(&self, e: &ModelError) -> String {
        let base = self.cfg.api_base();
        let host = reqwest::Url::parse(&base).ok().and_then(|u| u.host_str().map(str::to_string));
        let host = host.unwrap_or_else(|| "the service".into());
        let mut detail = if e.status == 0 { e.body.clone() } else { providers::error_detail(&e.body) };
        if !detail.ends_with(['.', '!', '?']) && !detail.contains("http") {
            detail.push('.');
        }
        let retried =
            if e.retried_s > 0.0 { format!(", still after retrying for {:.0}s", e.retried_s) } else { String::new() };
        let env = self.cfg.api_key_env();
        match e.status {
            0 => format!("No answer from {host}{retried}: {detail}"),
            401 => format!(
                "{host} did not accept the API key (HTTP 401): {detail} Check the key in ${env}, or save a new one \
                 with `rohand login`."
            ),
            402 => format!("{host} says the account has no credit or quota left (HTTP 402): {detail}"),
            403 => format!("{host} refused the request (HTTP 403): {detail}"),
            404 => format!(
                "{host} does not know the model {} or the address (HTTP 404): {detail} Pick another model with \
                 /model, or check api_base.",
                self.cfg.model
            ),
            413 => format!("The request is too large for {host} (HTTP 413): {detail}"),
            429 => format!("{host} is limiting requests from this account (HTTP 429){retried}: {detail}"),
            s if s >= 500 => format!("{host} is failing (HTTP {s}){retried}: {detail}"),
            200 => format!("{host} sent a reply that could not be used{retried}: {detail}"),
            s => format!("{host} answered HTTP {s}: {detail}"),
        }
    }

    fn account(&mut self, resp: &Response) {
        let us = &resp.usage;
        let tokens = pricing::Tokens {
            input: us.input_tokens,
            cached: us.cached_tokens,
            cache_write: us.cache_write_tokens,
            output: us.output_tokens,
        };
        let cost = pricing::cost(&self.cfg.model, self.cfg.pricing_per_token.as_ref(), tokens).or(us.cost_usd);
        if cost.is_none() {
            self.meta.cost_known = false;
        }
        let m = &mut self.meta;
        m.model_calls += 1;
        m.input_tokens += us.input_tokens;
        m.cached_tokens += us.cached_tokens;
        m.cache_write_tokens += us.cache_write_tokens;
        m.output_tokens += us.output_tokens;
        m.reasoning_tokens += us.reasoning_tokens;
        m.cost_usd = ((m.cost_usd + cost.unwrap_or(0.0)) * 1e6).round() / 1e6;
        m.last_context_tokens = us.input_tokens;
        m.model_latency_s = ((m.model_latency_s + resp.latency_s) * 10.0).round() / 10.0;
        self.context_est = None;
        self.journal(
            "model_call",
            json!({"request": self.req_n, "model": resp.model, "request_model": self.cfg.model,
                   "input_tokens": us.input_tokens, "cached_tokens": us.cached_tokens,
                   "cache_write_tokens": us.cache_write_tokens, "output_tokens": us.output_tokens,
                   "reasoning_tokens": us.reasoning_tokens, "cost_usd": cost,
                   "latency_s": (resp.latency_s * 10.0).round() / 10.0, "incomplete": resp.incomplete_details}),
        );
    }

    // ---- tools ------------------------------------------------------------------------------------------------- //

    fn out_path(&self, k: usize) -> PathBuf {
        self.out_dir.join(format!("t{:03}_c{k}.txt", self.meta.turn))
    }

    fn bash_env(&self) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        env = shellenv::filter_env(env, self.cfg.shell_environment_policy.as_ref());
        env.insert("ROHAND_SESSION".into(), self.dir.to_string_lossy().into());
        // `rohand` on PATH is this binary, so the subcommands the prompt names are the ones that run.
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
            let path = env.get("PATH").cloned().unwrap_or_default();
            env.insert("PATH".into(), format!("{}:{path}", dir.to_string_lossy()));
        }
        env
    }

    async fn tool_bash(&mut self, args: &Value, k: usize) -> Result<String, Cancelled> {
        let cmd = args["command"].as_str().unwrap_or("").to_string();
        let raw_timeout =
            args.get("timeout_s").filter(|v| !v.is_null()).cloned().unwrap_or(json!(self.cfg.bash_timeout_s));
        let timeout = match &raw_timeout {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        let Some(timeout) = timeout else {
            return Ok(format!(
                "bash: timeout_s must be a number of seconds, got {}; the command was not run",
                util::clip(&raw_timeout.to_string(), 200)
            ));
        };
        let timeout = timeout as i64;
        if !(1..=86400).contains(&timeout) {
            return Ok(format!(
                "bash: timeout_s must be between 1 and 86400 seconds, got {timeout}; the command was not run"
            ));
        }
        // No command before the snapshot it could be undone to.
        if let Some(mut gate) = self.tools_gate.clone() {
            let cancel = self.cancel.clone();
            tokio::select! {
                _ = gate.wait_for(|ready| *ready) => {}
                _ = cancel.cancelled() => return Err(Cancelled),
            }
        }
        if let Some(hook) = self.pre_bash_hook.clone() {
            let c = cmd.clone();
            if let Ok(Some(reason)) = tokio::task::spawn_blocking(move || hook(&c)).await {
                self.journal("tool_blocked", json!({"tool": "bash", "reason": reason}));
                return Ok(format!("bash: blocked by hook: {reason}"));
            }
        }
        let cwd = PathBuf::from(&self.cfg.workdir);
        let _ = fs::create_dir_all(&cwd);
        let outfile = self.out_path(k);
        let (out, err) = match File::create(&outfile).and_then(|mut f| {
            writeln!(f, "$ {cmd}")?;
            let e = f.try_clone()?;
            Ok((f, e))
        }) {
            Ok(pair) => pair,
            Err(e) => return Ok(format!("bash: could not open the output file {}: {e}", outfile.display())),
        };
        let shell = util::which("bash").or_else(|| util::which("sh")).unwrap_or_else(|| PathBuf::from("bash"));
        let mut command = tokio::process::Command::new(&shell);
        command
            .arg("-lc")
            .arg(&cmd)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .env_clear()
            .envs(self.bash_env())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let t1 = Instant::now();
        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(e) => return Ok(format!("bash: could not start {}: {e}", shell.display())),
        };
        let pid = child.id().map(|p| p as i32);
        let kill_group = |pid: Option<i32>| {
            #[cfg(unix)]
            if let Some(p) = pid {
                unsafe {
                    libc::killpg(p, libc::SIGKILL);
                }
            }
        };
        enum Outcome {
            Exited(std::io::Result<std::process::ExitStatus>),
            TimedOut,
            Cancelled,
        }
        let cancel = self.cancel.clone();
        let outcome = tokio::select! {
            s = child.wait() => Outcome::Exited(s),
            _ = tokio::time::sleep(Duration::from_secs(timeout as u64)) => Outcome::TimedOut,
            _ = cancel.cancelled() => Outcome::Cancelled,
        };
        let (status, killed) = match outcome {
            Outcome::Exited(s) => (s, false),
            Outcome::TimedOut => {
                kill_group(pid);
                (child.wait().await, true)
            }
            Outcome::Cancelled => {
                kill_group(pid);
                let _ = child.wait().await;
                return Err(Cancelled);
            }
        };
        let dur = t1.elapsed().as_secs_f64();
        let rc: i32 = match &status {
            Ok(s) => s.code().unwrap_or_else(|| {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    -(s.signal().unwrap_or(0))
                }
                #[cfg(not(unix))]
                {
                    -1
                }
            }),
            Err(_) => -1,
        };
        if let Some(hook) = self.post_bash_hook.clone() {
            let c = cmd.clone();
            let _ = tokio::task::spawn_blocking(move || hook(&c, rc, dur)).await;
        }
        let text = read_output(&outfile, &cmd);
        self.meta.bash_calls += 1;
        self.journal(
            "tool_result",
            json!({"tool": "bash", "exit_code": rc, "killed": killed, "duration_s": (dur * 10.0).round() / 10.0,
                   "chars": text.chars().count(), "output": outfile.to_string_lossy()}),
        );
        let shown = util::truncate_middle(&text, self.cfg.tool_output_max_chars, Some(&outfile.to_string_lossy()));
        let tail =
            if killed { format!("[killed after {timeout}s timeout]") } else { format!("[exit {rc}, {dur:.1}s]") };
        let body = if shown.trim().is_empty() { String::new() } else { format!("{}\n", shown.trim_end_matches('\n')) };
        Ok(body + &tail)
    }

    // ---- loop -------------------------------------------------------------------------------------------------- //

    pub fn status_line(&self) -> String {
        let m = &self.meta;
        let cost = if m.cost_known { format!(" | ${:.2}", m.cost_usd) } else { String::new() };
        let window = self.cfg.context_window.map(|w| format!(" / {}", util::thousands(w))).unwrap_or_default();
        format!(
            "[harness] turn {} | context {}{window} tokens | total in {} (cached {}) out {}{cost} | {:.1} min elapsed",
            m.turn,
            util::thousands(m.last_context_tokens),
            util::thousands(m.input_tokens),
            util::thousands(m.cached_tokens),
            util::thousands(m.output_tokens),
            (now() - m.t0) / 60.0
        )
    }

    fn finish(&mut self, status: &str, summary: &str) {
        self.meta.status = status.into();
        self.meta.finish_summary = Some(summary.into());
        let _ = fs::write(self.log_dir.join("result.md"), format!("# {status}\n\n{summary}\n"));
        self.journal("finish", json!({"status": status, "summary": util::clip(summary, 2000)}));
        self.save_transcript(true);
        self.save_meta();
        let cost = if self.meta.cost_known { format!("${:.2}", self.meta.cost_usd) } else { "cost unknown".into() };
        self.log(&format!("finished: {status} after {} turns, {cost}", self.meta.turn));
    }

    /// Headless: work on task.md until the model replies without a tool call or a stop condition is reached.
    pub async fn run(&mut self) -> Result<(String, String), String> {
        let _lock = SessionLock::acquire(&self.state_dir)?;
        let resumed = self.start();
        if !resumed || self.items.is_empty() {
            let task = fs::read_to_string(self.dir.join("task.md")).unwrap_or_else(|_| "No task given.".into());
            self.journal("user", json!({"text": task}));
            self.items = vec![self.provider.user(&[Part::Text(task)])];
            self.save_transcript(true);
            self.log(&format!(
                "start: model={} provider={} api={}",
                self.cfg.model,
                self.provider.name(),
                self.cfg.api_base()
            ));
        } else {
            self.log(&format!("resumed at turn {} ({} items)", self.meta.turn, self.items.len()));
        }
        let (status, summary) = match self.run_turn(false).await {
            Ok(r) => r,
            Err(Cancelled) => {
                self.interrupted();
                ("interrupted".to_string(), "the run was interrupted".to_string())
            }
        };
        self.finish(&status, &summary);
        Ok((status, summary))
    }

    /// Interactive, between turns: something the person shares without asking for a turn (`!command`).
    pub fn add_user_context(&mut self, text: &str) {
        self.load_transcript_if_edited("between turns");
        self.items.push(self.provider.user(&[Part::Text(text.into())]));
        self.journal("user", json!({"text": text, "context_only": true}));
        self.save_transcript(true);
    }

    /// Interactive: add the person's message (and any images) and run one turn. Returns (status, reply or summary).
    pub async fn submit(&mut self, text: &str, images: Vec<Part>) -> Result<(String, String), Cancelled> {
        let _lock = match SessionLock::acquire(&self.state_dir) {
            Ok(l) => l,
            Err(e) => return Ok(("error".into(), e)),
        };
        self.check_cancel()?;
        self.load_transcript_if_edited("between turns");
        self.flush_notes();
        let mut parts = vec![Part::Text(text.into())];
        let n_images = images.len();
        parts.extend(images);
        self.items.push(self.provider.user(&parts));
        self.journal("user", json!({"text": text, "images": n_images}));
        self.meta.status = "running".into();
        self.save_transcript(true);
        let (status, summary) = self.run_turn(true).await?;
        let ok = status == "replied" || status == "done";
        self.meta.status = if ok { "idle".into() } else { status.clone() };
        self.meta.finish_summary = if ok { None } else { Some(summary.clone()) };
        if status == "error" {
            self.journal("turn_end", json!({"status": status, "summary": summary}));
        }
        self.save_meta();
        Ok((status, summary))
    }

    /// The person stopped the turn. Close tool calls left without a result so the transcript stays valid.
    pub fn interrupted(&mut self) {
        for call_id in self.provider.open_calls(&self.items) {
            self.items.push(self.provider.tool_result(&call_id, INTERRUPTED));
        }
        self.notes.push("[harness] the user interrupted your previous turn.".into());
        self.journal("interrupt", json!({}));
        self.meta.status = "idle".into();
        self.save_transcript(true);
        self.save_meta();
    }

    /// Between turns: move to another model, converting the transcript when another API serves it.
    pub fn switch_model(&mut self, model: &str, provider: Option<Provider>) {
        self.load_transcript_if_edited("between turns");
        let target = provider.unwrap_or(self.provider);
        let previous = self.cfg.model.clone();
        if target != self.provider {
            let before = self.items.len();
            self.items = providers::convert::convert(&self.items, self.provider, target);
            self.request_ends.clear();
            self.edited_pending = false;
            let from = self.provider;
            self.provider = target;
            self.cfg.provider = target.name().into();
            self.cfg.api_base = None;
            self.cfg.api_key_env = None;
            if before > 0 {
                self.notes.push(format!(
                    "[harness] the person switched the model from {previous} to {model}. {} was converted to the {} \
                     API format; earlier reasoning could not be carried over.",
                    self.dir.join("transcript.json").display(),
                    target.format_name()
                ));
                self.journal("api_switch", json!({"model": model, "before": from.name(), "after": target.name()}));
            }
        }
        self.cfg.model = model.into();
        self.cfg.context_window = pricing::context_window(model);
        self.load_prompt();
        self.save_config();
        self.save_transcript(true);
        self.save_meta();
    }

    pub fn set_effort(&mut self, effort: Option<String>) {
        self.cfg.reasoning_effort = effort;
        self.save_config();
    }

    /// Call the model and run its tools until the turn ends; returns (status, summary). A turn ends when the model
    /// replies without a tool call (summary = the reply; status "done" headless, "replied" interactive) or a stop
    /// condition is reached.
    async fn run_turn(&mut self, interactive: bool) -> Result<(String, String), Cancelled> {
        let start_turn = self.meta.turn;
        let mut empty_replies = 0;
        let mut progress = self.cfg.progress_updates.then(crate::progress::Reminder::default);
        let mut overflow_compacted = false;
        loop {
            if let Some(max) = self.cfg.max_turns
                && self.meta.turn - start_turn >= max
            {
                return Ok(("stopped_max_turns".into(), format!("max_turns={max} reached")));
            }
            if let Some(max) = self.cfg.max_cost_usd
                && self.meta.cost_usd >= max
            {
                return Ok(("stopped_max_cost".into(), format!("max_cost_usd={max} reached")));
            }
            self.check_cancel()?;
            self.load_transcript_if_edited("before the call");
            self.flush_notes();
            let queued: Vec<String> = std::mem::take(&mut *self.inbox.lock().unwrap());
            for text in queued {
                self.items.push(self.provider.user(&[Part::Text(text.clone())]));
                self.journal("user", json!({"text": text, "queued": true}));
            }
            self.meta.turn += 1;
            if !overflow_compacted {
                self.compact_context(false).await?;
            }
            if let Some(max) = self.cfg.max_cost_usd
                && self.meta.cost_usd >= max
            {
                return Ok(("stopped_max_cost".into(), format!("max_cost_usd={max} reached")));
            }
            if let Some(note) = progress.as_mut().and_then(|p| p.note()) {
                self.append_note(note);
                self.journal("progress_reminder", json!({}));
                self.save_transcript(true);
            }
            self.observe(Event::ModelCall { turn: self.meta.turn });
            let compacting = crate::compaction::settings(&self.cfg).enabled;
            let checkpoint = compacting.then(|| {
                crate::compaction::usage_checkpoint(&self.items, &self.cfg, self.provider, &self.prompt, &self.tools)
            });
            let resp = match self.call_model().await {
                Ok(r) => r,
                Err(Failure::Cancelled) => return Err(Cancelled),
                Err(Failure::Model(e)) => {
                    if compacting && crate::compaction::overflow(e.status, e.code.as_deref(), &e.body) {
                        if !overflow_compacted && self.compact_context(true).await? {
                            overflow_compacted = true;
                            continue;
                        }
                        let window =
                            self.cfg.context_window.map(|w| format!(" of {}", util::thousands(w))).unwrap_or_default();
                        return Ok((
                            "context_full".into(),
                            format!(
                                "the context no longer fits the model's window{window} tokens, even after summarizing \
                                 (last request: {} tokens before this turn)",
                                util::thousands(self.meta.last_context_tokens)
                            ),
                        ));
                    }
                    match self.recover(&e) {
                        Some(true) => continue,
                        Some(false) | None => return Ok(self.stop_for(&e)),
                    }
                }
            };
            self.edited_pending = false; // the API accepted what was sent
            self.account(&resp);
            overflow_compacted = false;
            if let Some(mut c) = checkpoint {
                c["tokens"] = json!(self.meta.last_context_tokens);
                self.meta.compaction_usage = Some(c);
            }
            if let Some(refusal) = &resp.refusal {
                let category = refusal["category"].as_str().map(|c| format!(" ({c})")).unwrap_or_default();
                self.journal("refusal", json!({"details": refusal}));
                self.save_transcript(true);
                self.save_meta();
                return Ok((
                    "stopped_refusal".into(),
                    format!(
                        "the model's safety classifier declined this turn{category}; nothing from that response was kept or run"
                    ),
                ));
            }
            let (new_items, calls, reply) = self.provider.digest(&resp, self.cfg.keep_reasoning_items);
            if calls.is_empty() && reply.trim().is_empty() && !resp.incomplete {
                // A completed request can still contain no answer: retry without adding empty assistant turns.
                empty_replies += 1;
                self.save_meta();
                if empty_replies >= 3 {
                    return Ok((
                        "error".into(),
                        "the model returned no assistant text or tool calls in 3 consecutive responses".into(),
                    ));
                }
                self.observe(Event::Retry {
                    reason: "the model sent an empty reply".into(),
                    wait_s: RETRY_DELAY_S,
                    attempt: empty_replies,
                });
                self.sleep(RETRY_DELAY_S).await?;
                continue;
            }
            empty_replies = 0;
            if let Some(p) = progress.as_mut() {
                p.observe(&reply);
            }
            self.items.extend(new_items);
            if resp.incomplete {
                let details = resp.incomplete_details.clone().unwrap_or(Value::Null);
                self.notes.push(format!("[harness] the model response was cut off: {details}"));
            }
            if !reply.is_empty() {
                self.journal("assistant", json!({"text": reply}));
            }
            for (k, call) in calls.iter().enumerate() {
                self.check_cancel()?;
                let args: Result<Value, _> = serde_json::from_str(&call.arguments);
                let (args, mut result) = match args {
                    Ok(a) => {
                        let invalid = call.invalid.clone().or_else(|| invalid_arguments(&call.name, &a));
                        (a, invalid)
                    }
                    Err(e) => (json!({}), Some(format!("{}: arguments are not valid JSON ({e})", call.name))),
                };
                self.meta.tool_calls += 1;
                self.journal("tool_call", json!({"tool": call.name, "args": args.to_string()}));
                self.observe(Event::ToolStart {
                    name: call.name.clone(),
                    description: args["description"].as_str().unwrap_or("").to_string(),
                    command: args["command"].as_str().unwrap_or("").to_string(),
                });
                if result.is_none() {
                    result = Some(if call.name == "bash" {
                        self.tool_bash(&args, k + 1).await?
                    } else {
                        format!("unknown tool {}; the only tool is bash", call.name)
                    });
                }
                let result = result.unwrap_or_default();
                self.items.push(self.provider.tool_result(&call.call_id, &result));
                self.observe(Event::ToolEnd { name: call.name.clone(), result });
            }
            self.load_transcript_if_edited("mid-turn"); // edited through bash during this turn: keep the edit
            self.flush_notes(); // so transcript.json is exactly what the next call sends
            let line = self.status_line();
            if self.cfg.status_line {
                self.append_note(&line);
            }
            self.save_transcript(true);
            self.save_meta();
            self.log(&format!("{} | {} tool calls | {} items", &line[10..], calls.len(), self.items.len()));
            self.observe(Event::Turn { status_line: line });
            // A reply cut off by the output limit is not the model's decision to stop: it gets another call.
            if calls.is_empty() && !resp.incomplete {
                return Ok((if interactive { "replied" } else { "done" }.into(), reply));
            }
        }
    }

    /// Summarize older context when compaction is on and the context passed its threshold (or, *force*, after the API
    /// said it no longer fits). Returns whether the transcript was replaced. A failed summary keeps the original.
    async fn compact_context(&mut self, force: bool) -> Result<bool, Cancelled> {
        use crate::compaction as c;
        let opts = c::settings(&self.cfg);
        if !opts.enabled {
            return Ok(false);
        }
        let before = c::context_tokens(
            self.meta.compaction_usage.as_ref(),
            &self.items,
            &self.cfg,
            self.provider,
            &self.prompt,
            &self.tools,
        );
        let limit = c::threshold(&self.cfg, &opts);
        if !force && limit.is_none_or(|l| before <= l) {
            return Ok(false);
        }
        let Some(plan) = c::prepare(&self.items, opts.keep_recent_tokens) else { return Ok(false) };
        let original_sha = self.transcript_sha.clone();
        let (last_context, context_est) = (self.meta.last_context_tokens, self.context_est);
        self.observe(Event::Log(format!("summarizing older context ({} tokens)", util::thousands(before))));
        let mut tasks = vec![(plan.history.clone(), plan.previous.clone(), false)];
        if !plan.prefix.is_empty() {
            tasks.push((plan.prefix.clone(), String::new(), true));
        }
        let mut parts: Vec<String> = Vec::new();
        let mut failure: Option<String> = None;
        for (messages, previous, split) in tasks {
            if messages.is_empty() && previous.is_empty() {
                continue;
            }
            let content = c::prompt(&messages, self.provider, &previous, split);
            let items = vec![self.provider.user(&[Part::Text(content)])];
            let mut cfg = self.cfg.clone();
            let mut cap = self.cfg.max_output_tokens.unwrap_or(16384);
            if let Some(window) = self.cfg.context_window {
                let room = window
                    .saturating_sub(c::estimate(&Value::Array(items.clone())) + c::estimate(&json!(c::SYSTEM)) + 1024);
                cap = cap.min(room);
            }
            if cap < 256 {
                failure = Some("not enough context space to generate a summary".into());
                break;
            }
            cfg.max_output_tokens = Some(cap);
            cfg.parallel_tool_calls = true;
            self.summary = Some(SummaryRequest { cfg, prompt: c::SYSTEM.to_string(), items });
            let result = self.call_model().await;
            self.summary = None;
            match result {
                Err(Failure::Cancelled) => {
                    self.meta.last_context_tokens = last_context;
                    self.context_est = context_est;
                    return Err(Cancelled);
                }
                Err(Failure::Model(e)) => {
                    failure = Some(self.failure_text(&e));
                    break;
                }
                Ok(resp) => {
                    self.account(&resp);
                    let (_, calls, reply) = self.provider.digest(&resp, false);
                    if resp.incomplete || !calls.is_empty() || reply.trim().is_empty() || resp.refusal.is_some() {
                        failure = Some("the summary was empty, incomplete, refused, or contained tool calls".into());
                        break;
                    }
                    parts.push(format!(
                        "{}{}",
                        if split { "## Current Task (Early Messages)\n" } else { "" },
                        reply.trim()
                    ));
                }
            }
        }
        self.meta.last_context_tokens = last_context;
        self.context_est = context_est;
        let summary = parts.join("\n\n");
        let mut replacement = vec![self.provider.user(&[Part::Text(format!("{}{summary}{}", c::PREFIX, c::SUFFIX))])];
        replacement.extend(plan.kept.iter().cloned());
        if failure.is_none()
            && (summary.is_empty()
                || c::estimate(&Value::Array(replacement.clone())) >= c::estimate(&Value::Array(self.items.clone())))
        {
            failure = Some("the summary would not reduce the context".into());
        }
        // A transcript edit made meanwhile wins over a summary of the old version.
        self.load_transcript_if_edited("before the call");
        if failure.is_none() && self.transcript_sha != original_sha {
            failure = Some("the transcript changed while summarizing; kept the edit".into());
        }
        if let Some(error) = failure {
            self.journal("compaction_failed", json!({"error": error}));
            self.observe(Event::Compaction { tokens_before: before, tokens_after: None, error: Some(error) });
            self.save_meta();
            return Ok(false);
        }
        let archive = self.out_dir.join(format!(
            "compaction-{:04}-{}.json",
            self.meta.turn,
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let _ = util::write_json(&archive, &TranscriptFile { items: &self.items });
        self.trace.edit(self.meta.turn, "compaction", &self.items.clone(), &replacement);
        let old_items = self.items.len();
        self.items = replacement;
        self.request_ends.clear();
        self.meta.compaction_usage = None;
        let after = c::context_tokens(None, &self.items, &self.cfg, self.provider, &self.prompt, &self.tools);
        self.context_est = Some(after);
        self.edited_pending = true;
        self.save_transcript(true);
        self.save_meta();
        self.journal("compaction", json!({"tokens_before": before, "estimated_tokens_after": after, "old_items": old_items,
                                          "new_items": self.items.len(), "archive": archive, "reason": if force { "overflow" } else { "threshold" }}));
        self.observe(Event::Compaction { tokens_before: before, tokens_after: Some(after), error: None });
        Ok(true)
    }

    /// Repair what a rejected request says is wrong with the transcript. Some(true): try again; None: not repairable.
    fn recover(&mut self, e: &ModelError) -> Option<bool> {
        let body = e.body.to_lowercase();
        if e.status == 400 && body.contains("effort") {
            return None; // an effort the model does not take cannot be repaired by rewriting the conversation
        }
        let last_good = self.state_dir.join("transcript.last_good.json");
        if self.edited_pending
            && e.rejects_transcript_edit()
            && last_good.is_file()
            && let Some(items) = util::read_json(&last_good).and_then(|v| v["items"].as_array().cloned())
        {
            self.items = items;
            let reason =
                if matches!(e.status, 400 | 422) { format!("HTTP {}", e.status) } else { "stream validation".into() };
            let text = format!(
                "[harness] the API rejected your edited transcript ({reason}); the last accepted transcript was \
                     restored. Error: {}",
                util::clip(&e.body, 1500)
            );
            self.append_note(&text);
            self.journal("transcript_revert", json!({"error": util::clip(&e.body, 1500)}));
            self.edited_pending = false;
            self.save_transcript(true);
            self.save_meta();
            return Some(true);
        }
        if e.status == 400 && UNPAIRED.iter().any(|p| body.contains(p)) && self.repair_tool_pairs() > 0 {
            return Some(true);
        }
        let image_rejected = (matches!(e.status, 400 | 422)
            && (body.contains("image") || body.contains("vision") || body.contains("multimodal")))
            || (e.status == 200 && image_input_error(&e.body));
        if image_rejected && self.provider.strip_images(&mut self.items) > 0 {
            if matches!(e.status, 400 | 422) {
                let text = format!(
                    "[harness] the API rejected an attached image (HTTP {}), so every image attached so far was \
                     removed from your transcript. Inspect such files with bash before viewing them. Error: {}",
                    e.status,
                    util::clip(&e.body, 1000)
                );
                self.append_note(&text);
            }
            self.journal("image_strip", json!({"error": util::clip(&e.body, 1000)}));
            self.save_transcript(true);
            self.save_meta();
            return Some(true);
        }
        let reasoning_rejected = e.status == 400
            && ["reasoning", "encrypted", "thinking", "signature", "thought"].iter().any(|w| body.contains(w));
        if reasoning_rejected && self.provider.strip_reasoning(&mut self.items) > 0 {
            // Encrypted reasoning only verifies for the model that produced it, e.g. after /model.
            let text = format!(
                "[harness] the API rejected earlier reasoning items (HTTP 400), so they were removed from your \
                 transcript. Error: {}",
                util::clip(&e.body, 1000)
            );
            self.append_note(&text);
            self.journal("reasoning_strip", json!({"error": util::clip(&e.body, 1000)}));
            self.save_transcript(true);
            self.save_meta();
            return Some(true);
        }
        Some(false)
    }

    fn stop_for(&self, e: &ModelError) -> (String, String) {
        let body = e.body.to_lowercase();
        let full = e.code.as_deref() == Some("context_length_exceeded")
            || ["context length", "context window", "maximum context", "prompt is too long"]
                .iter()
                .any(|p| body.contains(p))
            || (body.contains("input token count") && body.contains("exceeds"));
        if full {
            let window = self.cfg.context_window.map(|w| format!(" of {}", util::thousands(w))).unwrap_or_default();
            return (
                "context_full".into(),
                format!(
                    "the context no longer fits the model's window{window} tokens (last request: {} tokens before this turn)",
                    util::thousands(self.meta.last_context_tokens)
                ),
            );
        }
        ("error".into(), self.failure_text(e))
    }
}

/// A command's output from its file, without the `$ command` line it starts with; a huge file by its head and tail.
fn read_output(path: &Path, cmd: &str) -> String {
    let Ok(mut f) = File::open(path) else { return String::new() };
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut raw = Vec::new();
    if size <= OUTPUT_READ_CAP {
        let _ = f.read_to_end(&mut raw);
    } else {
        let half = OUTPUT_READ_CAP / 2;
        let mut head = vec![0u8; half as usize];
        let _ = f.read_exact(&mut head);
        raw.extend(head);
        raw.extend(
            format!("\n…[{} bytes omitted here; full output: {}]…\n", size - OUTPUT_READ_CAP, path.display())
                .into_bytes(),
        );
        let _ = f.seek(SeekFrom::Start(size - half));
        let _ = f.read_to_end(&mut raw);
    }
    let text = String::from_utf8_lossy(&raw).into_owned();
    let prefix = format!("$ {cmd}\n");
    text.strip_prefix(&prefix).map(str::to_string).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_follows_freehands_schedule() {
        for attempt in 0..4 {
            let d = retry_delay(attempt);
            let base = 0.2 * 2f64.powi(attempt as i32);
            assert!(d >= base * 0.9 - 1e-9 && d <= base * 1.1 + 1e-9, "{attempt}: {d}");
        }
        let waits: Vec<f64> = (0..7).map(connection_wait).collect();
        assert_eq!(waits, vec![5.0, 10.0, 20.0, 40.0, 60.0, 60.0, 60.0]);
    }

    #[test]
    fn invalid_arguments_explain_themselves() {
        assert!(invalid_arguments("bash", &json!({"command": "ls"})).is_none());
        assert!(invalid_arguments("bash", &json!({})).unwrap().contains("missing"));
        assert!(
            invalid_arguments("bash", &json!({"command": "ls", "timeout_s": "soon"})).unwrap().contains("timeout_s")
        );
        assert!(invalid_arguments("bash", &json!("ls")).unwrap().contains("JSON object"));
    }

    #[test]
    fn estimates_leave_images_out() {
        let before =
            vec![json!({"text": "x".repeat(1000)}), json!({"type": "input_image", "image_url": "y".repeat(5000)})];
        let after = vec![json!({"text": "x".repeat(1000)})];
        let est = estimate_tokens(2000, &before, &after).unwrap();
        assert!(est < 600, "{est}");
    }

    #[test]
    fn rejected_edits_are_recognized() {
        assert!(ModelError::new(400, "{}").rejects_transcript_edit());
        assert!(!ModelError::new(500, "{}").rejects_transcript_edit());
        let unpaired =
            r#"{"error": {"code": "invalid_request_error", "message": "No tool output found for function call abc"}}"#;
        assert!(ModelError::new(200, unpaired).rejects_transcript_edit());
    }
}
