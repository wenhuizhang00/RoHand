//! The person's commands beside sessions: listing, exporting and deleting sessions, the call trace, models, a live
//! check, skills, MCP servers, token use and disk clean-up.

use std::fs;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use serde_json::{Value, json};

use crate::agent::Agent;
use crate::config::{ANTHROPIC, CHAT, Config, RESPONSES};
use crate::session::{self, Overrides};
use crate::ui::Style;
use crate::{VERSION, auth, export, mcp, stats, trace, util};

/// A service `rohand login` and `rohand check` know: where it is, its API, and the variable its key is saved under.
pub struct Service {
    pub name: &'static str,
    pub label: &'static str,
    pub provider: &'static str,
    pub key_env: &'static str,
    pub api_base: Option<&'static str>,
    pub model: Option<&'static str>,
}

const fn service(
    name: &'static str,
    label: &'static str,
    provider: &'static str,
    key_env: &'static str,
    api_base: Option<&'static str>,
    model: Option<&'static str>,
) -> Service {
    Service { name, label, provider, key_env, api_base, model }
}

pub const SERVICES: &[Service] = &[
    service("openai", "OpenAI", RESPONSES, "OPENAI_API_KEY", None, None),
    service("anthropic", "Anthropic", ANTHROPIC, "ANTHROPIC_API_KEY", None, None),
    service(
        "openrouter",
        "OpenRouter",
        CHAT,
        "OPENROUTER_API_KEY",
        Some("https://openrouter.ai/api/v1"),
        Some("anthropic/claude-opus-5.5"),
    ),
    service(
        "gemini",
        "Google Gemini",
        CHAT,
        "GEMINI_API_KEY",
        Some("https://generativelanguage.googleapis.com/v1beta/openai"),
        Some("gemini-4-neon"),
    ),
    service(
        "deepseek",
        "DeepSeek",
        CHAT,
        "DEEPSEEK_API_KEY",
        Some("https://api.deepseek.com/v1"),
        Some("deepseek-v4-pro"),
    ),
    service(
        "kimi",
        "Moonshot Kimi",
        CHAT,
        "MOONSHOT_API_KEY",
        Some("https://api.moonshot.ai/v1"),
        Some("kimi-k3.1-pro"),
    ),
    service(
        "qwen",
        "Alibaba Qwen",
        CHAT,
        "DASHSCOPE_API_KEY",
        Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
        Some("qwen3.8-max"),
    ),
    service("zai", "Z.ai GLM", CHAT, "ZAI_API_KEY", Some("https://api.z.ai/api/paas/v4"), Some("glm-5.3")),
    service("minimax", "MiniMax", CHAT, "MINIMAX_API_KEY", Some("https://api.minimax.io/v1"), Some("MiniMax-M3")),
    service("xai", "xAI", CHAT, "XAI_API_KEY", Some("https://api.x.ai/v1"), Some("grok-4.7")),
    service("groq", "Groq", CHAT, "GROQ_API_KEY", Some("https://api.groq.com/openai/v1"), Some("openai/gpt-oss-120b")),
    service("mistral", "Mistral", CHAT, "MISTRAL_API_KEY", Some("https://api.mistral.ai/v1"), Some("mistral-large-4")),
];

pub fn find_service(name: &str) -> Option<&'static Service> {
    let name = match name {
        "claude" => "anthropic",
        other => other,
    };
    SERVICES.iter().find(|s| s.name == name)
}

pub const CHECK_TASK: &str = "This is a connectivity check of the RoHand harness. Call the bash tool with command \
'echo rohand-check && cat check_token.txt' right now, then reply with its output.";

fn confirm(question: &str) -> bool {
    eprint!("{question} [y/N] ");
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}

pub fn fmt_bytes(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if v < 1024.0 || unit == "GB" {
            return if unit == "B" { format!("{n} B") } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.0;
    }
    format!("{n} B")
}

pub fn dir_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path).map(|entries| entries.flatten().map(|e| dir_bytes(&e.path())).sum()).unwrap_or(0)
}

// ---- sessions --------------------------------------------------------------------------------------------------- //

pub struct SessionsArgs {
    pub action: String,
    pub id: Option<String>,
    pub all: bool,
    pub limit: usize,
    pub output: Option<PathBuf>,
    pub html: bool,
    pub yes: bool,
}

pub fn sessions(cwd: &Path, a: SessionsArgs) -> i32 {
    if a.action == "export" || a.action == "rm" {
        let Some(dir) = a.id.as_deref().and_then(session::find) else {
            eprintln!("No single session matches {:?} (see `rohand sessions --all`).", a.id.unwrap_or_default());
            return 1;
        };
        if a.action == "export" {
            let html = a.html
                || a.output
                    .as_ref()
                    .is_some_and(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("html" | "htm")));
            let text = if html { export::html(&dir) } else { export::markdown(&dir) };
            return match &a.output {
                Some(path) => match fs::write(path, text) {
                    Ok(()) => {
                        println!("Exported to {}", path.display());
                        0
                    }
                    Err(e) => {
                        eprintln!("rohand: {}: {e}", path.display());
                        1
                    }
                },
                None => {
                    println!("{text}");
                    0
                }
            };
        }
        let title = session::info(&dir).and_then(|i| i.title).unwrap_or_else(|| "untitled".into());
        let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
        if !a.yes && !confirm(&format!("Delete session {name} ({title})?")) {
            return 1;
        }
        return match session::remove(&dir) {
            Ok(()) => {
                println!("Deleted {name}");
                0
            }
            Err(e) => {
                eprintln!("rohand: {e}");
                1
            }
        };
    }
    let here = cwd.to_string_lossy().to_string();
    let rows: Vec<session::SessionInfo> =
        session::all_sessions().into_iter().filter(|s| a.all || s.cwd == here).take(a.limit).collect();
    if rows.is_empty() {
        println!("{}", if a.all { "No sessions yet." } else { "No sessions here yet (--all lists every one)." });
        return 0;
    }
    for s in rows {
        let when = chrono::DateTime::from_timestamp(s.updated as i64, 0)
            .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let place = if a.all { format!("  {}", s.cwd) } else { String::new() };
        let title = s.title.unwrap_or_else(|| "(untitled)".into());
        println!(
            "{}  {when}  {:>4} calls  {:>6.2}M in  {}{place}",
            s.id,
            s.model_calls,
            s.input_tokens as f64 / 1e6,
            util::clip(&title, 60)
        );
    }
    0
}

// ---- the call trace --------------------------------------------------------------------------------------------- //

pub fn trace_cmd(cwd: &Path, id: Option<&str>, request: Option<u64>, verify: bool, output: Option<&Path>) -> i32 {
    let dir = match id {
        Some(id) => session::find(id),
        None => session::latest_for(cwd).map(|s| s.path),
    };
    let Some(dir) = dir else {
        eprintln!(
            "{}",
            if id.is_some() {
                "No single session matches that ID (see `rohand sessions --all`)."
            } else {
                "No session here yet (pass a session ID)."
            }
        );
        return 1;
    };
    let tdir = trace::trace_dir(&dir);
    let r = trace::Reader::open(&tdir);
    let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
    if r.requests.is_empty() {
        eprintln!("{name} has no call trace.");
        return 1;
    }
    if let Some(n) = request {
        let Some(body) = r.body(n) else {
            eprintln!("No request {n}; this session has 1 to {}.", r.requests.keys().max().unwrap_or(&0));
            return 1;
        };
        let text = serde_json::to_string_pretty(&body).unwrap_or_default() + "\n";
        match output {
            Some(path) => {
                if let Err(e) = fs::write(path, text) {
                    eprintln!("rohand: {e}");
                    return 1;
                }
                println!(
                    "Request {n} written to {}{}",
                    path.display(),
                    if r.check(n) { "" } else { " (it does NOT match the recorded hash)" }
                );
            }
            None => print!("{text}"),
        }
        return 0;
    }
    if verify {
        let bad: Vec<String> = r.requests.keys().filter(|n| !r.check(**n)).map(|n| n.to_string()).collect();
        println!(
            "{} of {} requests rebuild exactly as sent{}",
            r.requests.len() - bad.len(),
            r.requests.len(),
            if bad.is_empty() { String::new() } else { format!("; these do not: {}", bad.join(", ")) }
        );
        return if bad.is_empty() { 0 } else { 1 };
    }
    let failed = r.responses.values().flatten().filter(|x| x["ok"] != true).count();
    println!(
        "{name} · {} requests ({failed} failed) · {} context edits · trace {}",
        r.requests.len(),
        r.edits.len(),
        fmt_bytes(dir_bytes(&tdir))
    );
    println!("{:>4}  {:>4}  {:>5}  {:>4}  outcome", "#", "turn", "items", "new");
    for (n, rec) in &r.requests {
        let turn = rec["turn"].as_u64().unwrap_or(0);
        for ev in r.edits.iter().filter(|e| e["turn"].as_u64() == Some(turn.saturating_sub(1))) {
            println!(
                "      edit ({}): {} items removed, {} written, {} in the transcript after it",
                ev["when"].as_str().unwrap_or("?"),
                ev["removed"].as_array().map(Vec::len).unwrap_or(0),
                ev["added"].as_array().map(Vec::len).unwrap_or(0),
                ev["after"].as_array().map(Vec::len).unwrap_or(0)
            );
        }
        let outcome = match r.responses.get(n).and_then(|v| v.last()) {
            Some(o) if o["ok"] == true => format!(
                "ok · {} in, {} out",
                util::thousands(o["usage"]["input_tokens"].as_u64().unwrap_or(0)),
                util::thousands(o["usage"]["output_tokens"].as_u64().unwrap_or(0))
            ),
            Some(o) => format!(
                "failed: {}",
                o["status"]
                    .as_u64()
                    .map(|s| s.to_string())
                    .or_else(|| o["error_type"].as_str().map(str::to_string))
                    .unwrap_or_else(|| "no answer".into())
            ),
            None => "no outcome (cut short)".into(),
        };
        println!(
            "{n:>4}  {turn:>4}  {:>5}  {:>4}  {outcome}",
            rec["items"].as_u64().unwrap_or(0),
            rec["add"].as_array().map(Vec::len).unwrap_or(0)
        );
    }
    println!("`rohand trace ID --request N` prints a request exactly as sent; --verify checks them all.");
    0
}

// ---- models and the live check ---------------------------------------------------------------------------------- //

/// The models the service at the config's address lists: (id, display name).
pub async fn list_models(cfg: &Config) -> anyhow::Result<Vec<(String, String)>> {
    let base = cfg.api_base();
    if base.is_empty() {
        bail!("this provider has no address of its own: set api_base");
    }
    let key = if cfg.auth == "none" { None } else { auth::api_key(&cfg.api_key_env()) };
    let client = reqwest::Client::builder().user_agent(format!("rohand/{VERSION}")).build()?;
    let base = base.trim_end_matches('/');
    let req = if cfg.provider == ANTHROPIC {
        let url = if base.ends_with("/v1") {
            format!("{base}/models?limit=1000")
        } else {
            format!("{base}/v1/models?limit=1000")
        };
        let mut r = client.get(url).header("anthropic-version", "2023-06-01");
        if let Some(k) = &key {
            r = r.header("x-api-key", k);
        }
        r
    } else {
        let mut r = client.get(format!("{base}/models"));
        if let Some(k) = &key {
            r = r.bearer_auth(k);
        }
        r
    };
    let resp = req
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| anyhow!("could not reach {base}: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("{base} answered HTTP {}: {}", status.as_u16(), crate::providers::error_detail(&body));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| anyhow!("{base} sent an unreadable model list ({e})"))?;
    let list = v["data"].as_array().or_else(|| v["models"].as_array()).cloned().unwrap_or_default();
    Ok(list
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str().or_else(|| m["name"].as_str())?.to_string();
            let name = m["display_name"].as_str().unwrap_or(&id).to_string();
            Some((id, name))
        })
        .collect())
}

fn config_for(cwd: &Path, service: Option<&Service>, over: &Overrides) -> Config {
    let mut o = over.clone();
    if let Some(s) = service {
        o.provider = o.provider.or(Some(s.provider.to_string()));
        o.api_base = o.api_base.or(s.api_base.map(str::to_string));
        o.api_key_env = o.api_key_env.or(Some(s.key_env.to_string()));
        o.model = o.model.or(s.model.map(str::to_string));
    }
    session::new_config(cwd, &o)
}

pub fn models(cwd: &Path, service: Option<&str>, over: &Overrides) -> i32 {
    let svc = service.and_then(find_service);
    if service.is_some() && svc.is_none() {
        eprintln!("rohand: unknown service {:?}", service.unwrap_or_default());
        return 2;
    }
    let cfg = config_for(cwd, svc, over);
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("rohand: {e}");
            return 2;
        }
    };
    match rt.block_on(list_models(&cfg)) {
        Ok(models) => {
            for (id, name) in &models {
                if id == name { println!("{id}") } else { println!("{id}  ({name})") }
            }
            if models.is_empty() {
                println!("{} lists no models.", cfg.api_base());
            }
            0
        }
        Err(e) => {
            eprintln!("rohand: {e:#}");
            1
        }
    }
}

/// A live check: the model list, then a tiny agent run that streams, calls bash and finishes. Sends a few small
/// requests to the service.
pub fn check(cwd: &Path, service: Option<&str>, over: &Overrides) -> i32 {
    let svc = service.and_then(find_service);
    if service.is_some() && svc.is_none() {
        eprintln!("rohand: unknown service {:?}", service.unwrap_or_default());
        return 2;
    }
    let mut over = over.clone();
    over.effort = over.effort.or(Some("low".into()));
    let mut cfg = config_for(cwd, svc, &over);
    if cfg.auth != "none" && auth::api_key(&cfg.api_key_env()).is_none() {
        eprintln!(
            "rohand: no API key for {} (${}): set it, or save one with `rohand login`",
            cfg.provider,
            cfg.api_key_env()
        );
        return 1;
    }
    let style = Style::detect(std::io::stdout().is_terminal());
    let mut ok = true;
    let mut report = |passed: bool, text: String| {
        ok &= passed;
        println!("  {} {text}", if passed { style.green("✓") } else { style.red("✗") });
    };
    println!("RoHand {VERSION} check: {} at {}", cfg.provider, cfg.api_base());
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("rohand: {e}");
            return 2;
        }
    };
    match rt.block_on(list_models(&cfg)) {
        Ok(models) => {
            let sample: Vec<&str> = models.iter().take(6).map(|(id, _)| id.as_str()).collect();
            report(!models.is_empty(), format!("{} models listed (sample: {})", models.len(), sample.join(", ")));
            if cfg.model.is_empty() {
                cfg.model = models.first().map(|(id, _)| id.clone()).unwrap_or_default();
            }
        }
        Err(e) => println!("  · model list skipped ({e})"),
    }
    if cfg.model.is_empty() {
        eprintln!("Pass --model MODEL (none configured and the model list returned none).");
        return 1;
    }
    println!("  model for the run: {} (reasoning effort {})", cfg.model, cfg.effort());
    let Ok(tmp) = tempfile::Builder::new().prefix("rohand-check-").tempdir() else {
        eprintln!("rohand: could not make a temporary directory");
        return 1;
    };
    let (sdir, work) = (tmp.path().join("session"), tmp.path().join("work"));
    let setup = (|| -> std::io::Result<()> {
        fs::create_dir_all(&sdir)?;
        fs::create_dir_all(&work)?;
        fs::write(work.join("check_token.txt"), "ok\n")?;
        fs::write(sdir.join("prompt.md"), session::PROMPT)?;
        fs::write(
            sdir.join("task.md"),
            session::context_block(&work, false, &util::own_command(), cfg.studio_port) + CHECK_TASK + "\n",
        )?;
        let mut run_cfg = cfg.clone();
        run_cfg.workdir = work.to_string_lossy().into();
        run_cfg.max_turns = Some(6);
        util::write_json(&sdir.join("config.json"), &run_cfg).map(|_| ())
    })();
    if let Err(e) = setup {
        eprintln!("rohand: {e}");
        return 1;
    }
    let texts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut agent = match Agent::open(&sdir) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("rohand: {e}");
            return 1;
        }
    };
    let counter = texts.clone();
    agent.set_observer(std::sync::Arc::new(move |e: &crate::agent::Event| {
        if matches!(e, crate::agent::Event::Text(_)) {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }));
    let (status, summary) = rt.block_on(agent.run()).unwrap_or_else(|e| ("error".into(), e));
    let done = status == "done";
    report(
        done,
        format!(
            "agent run: status {status} after {} model calls{}",
            agent.meta.model_calls,
            if done { String::new() } else { format!(" — {}", util::clip(&summary, 600)) }
        ),
    );
    report(
        texts.load(std::sync::atomic::Ordering::Relaxed) > 0 || !cfg.stream,
        "streaming: text arrived as it was written".into(),
    );
    let ran = agent.items.iter().any(|i| i.to_string().contains("rohand-check\\nok"));
    report(ran, "function tool call (bash) accepted and executed".into());
    report(agent.meta.model_calls >= 2 && done, "tool results and harness notes carried into the next request".into());
    if ok { 0 } else { 1 }
}

// ---- skills, MCP, stats, gc ------------------------------------------------------------------------------------- //

pub fn skills(cwd: &Path) -> i32 {
    let trusted = session::trust(cwd) == Some(true);
    let found = session::skills(cwd, trusted);
    for (name, description, path) in &found {
        println!("{name}  {}\n    {}", util::clip(description, 100), path.display());
    }
    if found.is_empty() {
        println!("No skills. A skill is a directory with a SKILL.md that opens with `name:` and `description:`, in:");
        println!("  {}", util::home().join("skills").display());
        println!("  and, in a folder you trust, .agents/skills/ and .rohand/skills/ of the repository");
    }
    if !trusted {
        println!("This folder is not trusted, so its own skills are left out (`rohand trust`).");
    }
    0
}

pub fn mcp_list() -> i32 {
    let known = mcp::servers(&session::load_settings());
    for (name, spec) in &known {
        println!("{name}  {}", mcp::describe(spec));
    }
    if known.is_empty() {
        println!(
            "No MCP servers. Add one with `rohand mcp add NAME -- COMMAND [ARGS...]` or `rohand mcp add NAME --url URL`."
        );
    }
    0
}

fn pairs(items: &[String]) -> Result<serde_json::Map<String, Value>, String> {
    let mut out = serde_json::Map::new();
    for i in items {
        let (k, v) = i.split_once('=').ok_or_else(|| format!("{i:?} is not NAME=VALUE."))?;
        out.insert(k.to_string(), json!(v));
    }
    Ok(out)
}

pub fn mcp_add(name: &str, url: Option<String>, headers: &[String], env: &[String], argv: &[String]) -> i32 {
    let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if !valid {
        eprintln!("A server's name is letters, digits, `_`, `.` and `-`.");
        return 2;
    }
    if url.is_some() != argv.is_empty() {
        eprintln!("Give either --url URL or, after `--`, the command that starts the server.");
        return 2;
    }
    let (headers, env) = match (pairs(headers), pairs(env)) {
        (Ok(h), Ok(e)) => (h, e),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let spec = match url {
        Some(u) => {
            let mut s = json!({"url": u});
            if !headers.is_empty() {
                s["headers"] = Value::Object(headers);
            }
            s
        }
        None => {
            let mut s = json!({"command": argv[0], "args": argv[1..]});
            if !env.is_empty() {
                s["env"] = Value::Object(env);
            }
            s
        }
    };
    let mut settings = session::load_settings();
    let servers = settings.entry("mcp_servers").or_insert_with(|| json!({}));
    if !servers.is_object() {
        *servers = json!({});
    }
    servers[name] = spec.clone();
    if let Err(e) = session::save_settings(&settings) {
        eprintln!("rohand: {e}");
        return 1;
    }
    println!(
        "Added {name}: {}\nNew sessions are told about it; `rohand mcp tools {name}` checks that it answers.",
        mcp::describe(&spec)
    );
    0
}

pub fn mcp_remove(name: &str) -> i32 {
    let mut settings = session::load_settings();
    let removed = settings.get_mut("mcp_servers").and_then(Value::as_object_mut).and_then(|m| m.remove(name));
    if removed.is_none() {
        eprintln!("No MCP server is called {name:?}.");
        return 1;
    }
    if let Err(e) = session::save_settings(&settings) {
        eprintln!("rohand: {e}");
        return 1;
    }
    println!("Removed {name}.");
    0
}

/// `tools` (a server's tools, or one with its schema) and `call`: what the model runs from bash.
pub fn mcp_use(server: &str, tool: Option<&str>, call_args: Option<&str>, json_out: bool, timeout: f64) -> i32 {
    let known = mcp::servers(&session::load_settings());
    let spec = match mcp::find(&known, server) {
        Ok(s) => s.clone(),
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let arguments = match call_args {
        Some(raw) => {
            let text = if raw == "-" {
                let mut buf = String::new();
                let _ = std::io::stdin().read_to_string(&mut buf);
                buf
            } else {
                raw.to_string()
            };
            match serde_json::from_str::<Value>(if text.trim().is_empty() { "{}" } else { &text }) {
                Ok(v) if v.is_object() => Some(v),
                Ok(_) => {
                    eprintln!("The arguments must be a JSON object, e.g. '{{\"path\": \"README.md\"}}'.");
                    return 2;
                }
                Err(e) => {
                    eprintln!("The arguments are not valid JSON ({e}).");
                    return 2;
                }
            }
        }
        None => None,
    };
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("rohand: {e}");
            return 2;
        }
    };
    let timeout = std::time::Duration::from_secs_f64(timeout.max(1.0));
    let result: anyhow::Result<i32> = rt.block_on(async {
        let mut client = mcp::Client::connect(&spec, timeout).await?;
        let out = async {
            if let (Some(t), Some(args)) = (tool, arguments) {
                let result = client.call(t, args).await?;
                println!("{}", mcp::result_text(&result, None));
                return Ok(if result["isError"] == true { 1 } else { 0 });
            }
            let tools = client.tools().await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&tools).unwrap_or_default());
            } else if let Some(t) = tool {
                let Some(found) = tools.iter().find(|x| x["name"] == t) else {
                    let names: Vec<&str> = tools.iter().filter_map(|x| x["name"].as_str()).collect();
                    bail!("{server} has no tool {t:?}; it has: {}.", names.join(", "));
                };
                println!(
                    "{}\n{}\n\nInput schema:\n{}",
                    t,
                    found["description"].as_str().unwrap_or("").trim(),
                    serde_json::to_string_pretty(&found["inputSchema"]).unwrap_or_default()
                );
            } else {
                for t in &tools {
                    let first = t["description"].as_str().unwrap_or("").trim().lines().next().unwrap_or("").to_string();
                    println!("{}  {}", t["name"].as_str().unwrap_or(""), util::clip(&first, 160));
                }
                if tools.is_empty() {
                    println!("{server} offers no tools.");
                }
            }
            Ok(0)
        }
        .await;
        client.close().await;
        out
    });
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{server}: {e:#}");
            1
        }
    }
}

pub fn stats_cmd(days: f64, by_model: bool) -> i32 {
    let by = stats::collect(days);
    println!("Token use in the last {days} days (RoHand sessions; Codex and Claude Code from their local logs)");
    for line in stats::report(&by, by_model) {
        println!("{line}");
    }
    if by.is_empty() {
        println!("Nothing recorded in this period.");
    }
    0
}

/// Reclaim disk space under the RoHand home: orphaned traces, old tool outputs, snapshot repositories of folders
/// that are gone (and `git gc --auto` on the others).
pub fn gc(days: f64, dry_run: bool) -> i32 {
    let home = util::home();
    let cutoff = util::now() - days.max(0.0) * 86400.0;
    let mut freed = 0u64;
    let mut actions: Vec<String> = Vec::new();
    let mut remove = |path: &Path, label: String| {
        let size = dir_bytes(path);
        freed += size;
        actions.push(format!("  {} {label} ({})", if dry_run { "would remove" } else { "removed" }, fmt_bytes(size)));
        if !dry_run {
            if path.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else {
                let _ = fs::remove_file(path);
            }
        }
    };
    let mtime = |p: &Path| {
        fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    };
    let sessions = session::sessions_dir();
    let known: std::collections::HashSet<String> = fs::read_dir(&sessions)
        .map(|e| e.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    if let Ok(traces) = fs::read_dir(home.join("trace")) {
        for t in traces.flatten() {
            let name = t.file_name().to_string_lossy().to_string();
            if !known.contains(&name) {
                remove(&t.path(), format!("trace/{name} (its session is gone)"));
            }
        }
    }
    for id in &known {
        let dir = sessions.join(id);
        let outputs = dir.join("log").join("outputs");
        let stamp = mtime(&dir.join(".state").join("meta.json")).max(mtime(&dir.join("session.json")));
        if stamp < cutoff && fs::read_dir(&outputs).map(|mut d| d.next().is_some()).unwrap_or(false) {
            remove(&outputs, format!("sessions/{id}/log/outputs"));
        }
    }
    if let Ok(repos) = fs::read_dir(home.join("snapshots")) {
        for repo in repos.flatten().map(|r| r.path()).filter(|p| p.is_dir()) {
            let target = fs::read_to_string(repo.join("workdir")).ok().map(|t| PathBuf::from(t.trim()));
            // An unmounted drive looks like a deleted project, so the repository also has to be old.
            if target.as_ref().is_some_and(|t| !t.exists()) && mtime(&repo) < cutoff {
                let name = repo.file_name().unwrap_or_default().to_string_lossy().to_string();
                remove(&repo, format!("snapshots/{name} (its folder is gone)"));
            } else if !dry_run && repo.join("HEAD").exists() {
                let _ = std::process::Command::new("git")
                    .arg(format!("--git-dir={}", repo.display()))
                    .args(["gc", "--auto", "--quiet"])
                    .output();
            }
        }
    }
    let log = home.join("studio").join("bridge.log");
    if dir_bytes(&log) > 10 * 1024 * 1024 {
        remove(&log, "studio/bridge.log".into());
    }
    if actions.is_empty() {
        println!("Nothing to clean (threshold: {days} days).");
    } else {
        println!("{}", actions.join("\n"));
        println!("{} {}.", if dry_run { "Would free" } else { "Freed" }, fmt_bytes(freed));
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_have_what_login_needs() {
        for s in SERVICES {
            assert!(!s.key_env.is_empty() && !s.label.is_empty());
            if s.provider == CHAT {
                assert!(s.api_base.is_some_and(|b| b.starts_with("https://")), "{}", s.name);
            }
        }
        assert_eq!(find_service("claude").unwrap().name, "anthropic");
        assert!(find_service("nope").is_none());
    }

    #[test]
    fn bytes_read_like_a_person_says_them() {
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(2048), "2.0 KB");
        assert_eq!(fmt_bytes(5 * 1024 * 1024), "5.0 MB");
    }
}
