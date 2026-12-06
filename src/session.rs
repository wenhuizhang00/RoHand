//! Sessions on disk, the person's settings, and the context the first message carries (environment, AGENTS.md,
//! skills, the Roblox project).
//!
//! A session is a runtime directory under `$ROHAND_HOME/sessions/<id>/` with the runtime's layout (prompt.md,
//! config.json, transcript.json, log/, .state/) plus session.json (cwd, created, interactive).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::config::{self, ANTHROPIC, CHAT, Config, RESPONSES};
use crate::{auth, pricing, roblox, util};

pub const PROMPT: &str = include_str!("prompt.md");
/// Appended to the system prompt in interactive sessions only; headless runs use prompt.md unchanged.
pub const INTERACTIVE_NOTE: &str = "\nThis is an interactive session with a person. A reply without a tool call ends \
your turn and is shown to them; their next message continues the session.\n";
const PROJECT_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// Settings a person keeps in `~/.rohand/config.json` for every new session.
const USER_SETTINGS: [&str; 18] = [
    "reasoning_effort",
    "auth",
    "bash_timeout_s",
    "request_extra",
    "shell_environment_policy",
    "context_window",
    "max_output_tokens",
    "service_tier",
    "studio_port",
    "request_max_retries",
    "stream_max_retries",
    "stream_idle_timeout_ms",
    "tool_output_max_chars",
    "progress_updates",
    "compaction",
    "image_max_bytes",
    "unbounded_connection_retries",
    "retry_budget_s",
];

pub fn sessions_dir() -> PathBuf {
    util::home().join("sessions")
}

pub fn settings_path() -> PathBuf {
    util::home().join("config.json")
}

pub fn load_settings() -> Map<String, Value> {
    read_settings().unwrap_or_default()
}

/// The person's settings, or why they cannot be read (with the line and column of the mistake). A file that cannot be
/// read is never replaced by defaults and never written over.
pub fn read_settings() -> Result<Map<String, Value>, String> {
    let path = settings_path();
    let raw = match fs::read_to_string(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(format!("{} could not be read: {e}", path.display())),
    };
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(format!("{} must hold one JSON object", path.display())),
        Err(e) => Err(format!("{} is not valid JSON ({e}); fix it, it is not written over", path.display())),
    }
}

pub fn save_settings(settings: &Map<String, Value>) -> io::Result<()> {
    if let Err(problem) = read_settings() {
        return Err(io::Error::other(problem));
    }
    fs::create_dir_all(util::home())?;
    util::write_json(&settings_path(), &Value::Object(settings.clone())).map(|_| ())
}

/// Choices made on the command line for a new session.
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub api_base: Option<String>,
    pub api_key_env: Option<String>,
    pub effort: Option<String>,
}

/// The `gateway` setting: one service that serves GPT through the Responses API and Claude through the Messages API
/// with one key (such as LiteLLM), e.g. `{"api_base": "http://127.0.0.1:4000/v1", "api_key_env": "..."}`. With it,
/// the model's name picks the API, for new sessions and for /model.
pub fn gateway(settings: &Map<String, Value>) -> Option<Value> {
    settings.get("gateway").filter(|g| g["api_base"].as_str().is_some_and(|b| !b.trim().is_empty())).cloned()
}

/// Where a model goes through the gateway.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub provider: &'static str,
    pub api_base: String,
    pub api_key_env: Option<String>,
    pub accounts: Option<Map<String, Value>>,
}

impl Route {
    pub fn apply(&self, cfg: &mut Config) {
        cfg.provider = self.provider.to_string();
        cfg.api_base = Some(self.api_base.clone());
        cfg.api_key_env = self.api_key_env.clone();
        cfg.auth = if self.api_key_env.is_some() { "api_key".into() } else { "none".into() };
        cfg.accounts = self.accounts.clone();
    }
}

/// Claude models (a name containing "claude-") take the Messages API at the base without /v1, or at
/// `anthropic_api_base`; Gemini models (a name containing "gemini-") Chat Completions at the base, since some gateways
/// serve them only there; the rest the Responses API. `accounts` goes along: those models are pinned to one account.
pub fn gateway_route(model: &str, gw: &Value) -> Route {
    let base = gw["api_base"].as_str().unwrap_or("").trim().trim_end_matches('/').to_string();
    let api_key_env = gw["api_key_env"].as_str().filter(|k| !k.is_empty()).map(str::to_string);
    let accounts = gw["accounts"].as_object().cloned();
    let (provider, api_base) = if model.contains("claude-") {
        let anthropic = gw["anthropic_api_base"].as_str().filter(|b| !b.is_empty()).map(str::to_string);
        (ANTHROPIC, anthropic.unwrap_or_else(|| base.strip_suffix("/v1").unwrap_or(&base).to_string()))
    } else if model.contains("gemini-") {
        (CHAT, base)
    } else {
        (RESPONSES, base)
    };
    Route { provider, api_base, api_key_env, accounts }
}

/// The provider when nothing names one: the first API whose key is there.
pub fn detect_provider() -> &'static str {
    if auth::api_key("OPENAI_API_KEY").is_some() {
        RESPONSES
    } else if auth::api_key("ANTHROPIC_API_KEY").is_some() {
        ANTHROPIC
    } else {
        RESPONSES
    }
}

/// A new session's settings: defaults, then the person's settings, then the command line.
pub fn new_config(cwd: &Path, over: &Overrides) -> Config {
    let settings = load_settings();
    let saved_provider = settings.get("provider").and_then(Value::as_str).map(str::to_string);
    let provider = over.provider.clone().or(saved_provider.clone()).unwrap_or_else(|| detect_provider().to_string());
    let provider = crate::providers::Provider::from_name(&provider).map(|p| p.name().to_string()).unwrap_or(provider);
    let mut base = serde_json::to_value(Config::default()).unwrap_or(json!({}));
    for key in USER_SETTINGS {
        if let Some(v) = settings.get(key) {
            base[key] = v.clone();
        }
    }
    let mut cfg: Config = serde_json::from_value(base).unwrap_or_default();
    cfg.provider = provider.clone();
    // Model, address and key belong to the provider they were saved with.
    let same = saved_provider
        .as_deref()
        .map(|p| crate::providers::Provider::from_name(p).map(|x| x.name()).unwrap_or("") == provider);
    let saved = |key: &str| {
        if same == Some(true) { settings.get(key).and_then(Value::as_str).map(str::to_string) } else { None }
    };
    cfg.model = over
        .model
        .clone()
        .or_else(|| saved("model"))
        .or_else(|| config::default_model(&provider).map(str::to_string))
        .unwrap_or_default();
    cfg.api_base = over.api_base.clone().or_else(|| saved("api_base"));
    cfg.api_key_env = over.api_key_env.clone().or_else(|| saved("api_key_env"));
    if let Some(effort) = &over.effort {
        cfg.reasoning_effort = if effort == "default" { None } else { Some(effort.clone()) };
    }
    // Through a gateway the model's name picks the API, unless the command line names an API or an address itself.
    if let Some(gw) = gateway(&settings).filter(|_| over.provider.is_none() && over.api_base.is_none()) {
        cfg.model = over
            .model
            .clone()
            .or_else(|| settings.get("model").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| config::default_model(RESPONSES).unwrap_or_default().to_string());
        gateway_route(&cfg.model, &gw).apply(&mut cfg);
        if let Some(env) = &over.api_key_env {
            cfg.api_key_env = Some(env.clone());
            cfg.auth = "api_key".into();
        }
    }
    cfg.workdir = cwd.to_string_lossy().into();
    cfg.studio_port = config::studio_port(settings.get("studio_port").and_then(Value::as_u64).map(|p| p as u16));
    if !settings.contains_key("context_window") {
        cfg.context_window = pricing::context_window(&cfg.model);
    }
    cfg.with_doc()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionInfo {
    pub id: String,
    pub cwd: String,
    pub created: String,
    pub interactive: bool,
    pub title: Option<String>,
    #[serde(skip)]
    pub path: PathBuf,
    #[serde(skip)]
    pub turns: u64,
    #[serde(skip)]
    pub updated: f64,
    #[serde(skip)]
    pub cost_usd: f64,
    #[serde(skip)]
    pub model_calls: u64,
    #[serde(skip)]
    pub input_tokens: u64,
}

pub fn create(cwd: &Path, interactive: bool, over: &Overrides) -> io::Result<PathBuf> {
    let id =
        format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), &uuid::Uuid::new_v4().simple().to_string()[..6]);
    let dir = sessions_dir().join(&id);
    fs::create_dir_all(&dir)?;
    let prompt = if interactive { format!("{PROMPT}{INTERACTIVE_NOTE}") } else { PROMPT.to_string() };
    fs::write(dir.join("prompt.md"), prompt)?;
    let mut cfg = new_config(cwd, over);
    if interactive {
        // Someone is watching: no turn cap (they can interrupt any time), and progress updates unless they said no.
        cfg.max_turns = None;
        cfg.reasoning_summary = Some("auto".into());
        if !load_settings().contains_key("progress_updates") {
            cfg.progress_updates = true;
        }
    }
    util::write_json(&dir.join("config.json"), &cfg)?;
    let info = SessionInfo {
        id,
        cwd: cwd.to_string_lossy().into(),
        created: chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%z").to_string(),
        interactive,
        ..Default::default()
    };
    util::write_json(&dir.join("session.json"), &info)?;
    Ok(dir)
}

pub fn info(dir: &Path) -> Option<SessionInfo> {
    let mut info: SessionInfo = serde_json::from_value(util::read_json(&dir.join("session.json"))?).ok()?;
    info.path = dir.to_path_buf();
    let meta_path = dir.join(".state").join("meta.json");
    if let Some(meta) = util::read_json(&meta_path) {
        info.turns = meta["turn"].as_u64().unwrap_or(0);
        info.cost_usd = meta["cost_usd"].as_f64().unwrap_or(0.0);
        info.model_calls = meta["model_calls"].as_u64().unwrap_or(0);
        info.input_tokens = meta["input_tokens"].as_u64().unwrap_or(0);
    }
    let stamp = |p: &Path| {
        fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
    };
    info.updated =
        stamp(&meta_path).or_else(|| stamp(&dir.join("session.json"))).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    if info.title.is_none() {
        info.title = first_user_text(dir);
    }
    Some(info)
}

/// The person's first words in the session, without the context block that precedes them.
fn first_user_text(dir: &Path) -> Option<String> {
    let items = util::read_json(&dir.join("transcript.json"))?;
    let first = items["items"].as_array()?.iter().find(|it| it["role"] == "user")?.clone();
    let text = match &first["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<String>(),
        _ => return None,
    };
    let after = text.rsplit("</context>").next().unwrap_or("").trim();
    let line = after.lines().next()?.trim();
    (!line.is_empty()).then(|| util::clip(line, 80).to_string())
}

/// Every session that has run a model call, the most recently updated first.
pub fn all_sessions() -> Vec<SessionInfo> {
    let Ok(entries) = fs::read_dir(sessions_dir()) else { return vec![] };
    let mut found: Vec<SessionInfo> =
        entries.filter_map(Result::ok).filter_map(|e| info(&e.path())).filter(|s| s.turns > 0).collect();
    found.sort_by(|a, b| b.updated.total_cmp(&a.updated));
    found
}

/// Go on in a copy of the session at *dir*; it stays as it was. Returns the copy's directory.
pub fn fork(dir: &Path) -> io::Result<PathBuf> {
    let id =
        format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), &uuid::Uuid::new_v4().simple().to_string()[..6]);
    let copy = sessions_dir().join(&id);
    fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "session.lock" || name == "snapshots.json" {
                continue;
            }
            let target = to.join(&name);
            if entry.file_type()?.is_dir() {
                copy_tree(&entry.path(), &target)?;
            } else {
                fs::copy(entry.path(), target)?;
            }
        }
        Ok(())
    }
    copy_tree(dir, &copy)?;
    let mut info = util::read_json(&copy.join("session.json")).unwrap_or(json!({}));
    info["id"] = json!(id);
    info["forked_from"] = json!(dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    info["created"] = json!(chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%z").to_string());
    util::write_json(&copy.join("session.json"), &info)?;
    Ok(copy)
}

/// Give the session a title of the person's choosing.
pub fn rename(dir: &Path, title: &str) -> io::Result<()> {
    let mut info = util::read_json(&dir.join("session.json")).unwrap_or(json!({}));
    info["title"] = json!(title.trim());
    util::write_json(&dir.join("session.json"), &info).map(|_| ())
}

/// Delete the session and its call trace.
pub fn remove(dir: &Path) -> io::Result<()> {
    fs::remove_dir_all(dir)?;
    let _ = fs::remove_dir_all(crate::trace::trace_dir(dir));
    Ok(())
}

pub fn latest_for(cwd: &Path) -> Option<SessionInfo> {
    let cwd = cwd.to_string_lossy();
    all_sessions().into_iter().find(|s| s.cwd == cwd)
}

pub fn find(prefix: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(sessions_dir()).ok()?;
    let matches: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefix)))
        .collect();
    (matches.len() == 1).then(|| matches[0].clone())
}

// ---- trust ------------------------------------------------------------------------------------------------------ //

pub fn project_key(cwd: &Path) -> String {
    let dir = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    util::git_root(&dir).unwrap_or(dir).to_string_lossy().into()
}

/// Some(trusted) once the person has said whether they trust this folder, else None.
pub fn trust(cwd: &Path) -> Option<bool> {
    match load_settings().get("projects").and_then(|p| p.get(project_key(cwd))).and_then(Value::as_str) {
        Some("trusted") => Some(true),
        Some("untrusted") => Some(false),
        _ => None,
    }
}

pub fn set_trust(cwd: &Path, trusted: bool) -> io::Result<()> {
    let mut settings = load_settings();
    let projects = settings.entry("projects").or_insert_with(|| json!({}));
    if !projects.is_object() {
        *projects = json!({});
    }
    projects[project_key(cwd)] = json!(if trusted { "trusted" } else { "untrusted" });
    save_settings(&settings)
}

// ---- the first message's context -------------------------------------------------------------------------------- //

fn os_name() -> String {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "macos" => {
            let ver = Command::new("sw_vers").arg("-productVersion").output().ok();
            let ver = ver.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            format!("macOS {ver} ({arch})")
        }
        "linux" => {
            let pretty = fs::read_to_string("/etc/os-release").ok().and_then(|t| {
                t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string()))
            });
            format!("{} ({arch})", pretty.unwrap_or_else(|| "Linux".into()))
        }
        other => format!("{other} ({arch})"),
    }
}

pub fn environment(cwd: &Path) -> String {
    let shell =
        std::env::var("SHELL").ok().and_then(|s| Path::new(&s).file_name().map(|n| n.to_string_lossy().to_string()));
    let mut lines = vec![
        format!("cwd: {}", cwd.display()),
        format!("os: {}", os_name()),
        format!("shell: {} (commands run in bash -lc)", shell.unwrap_or_else(|| "sh".into())),
        format!("date: {}", chrono::Local::now().format("%Y-%m-%d")),
    ];
    if let Some(root) = util::git_root(cwd) {
        lines.push(format!("git repository: {}", root.display()));
    }
    lines.join("\n")
}

/// AGENTS.md (or CLAUDE.md) from the repository root down to cwd, outermost first.
pub fn project_files(cwd: &Path) -> Vec<PathBuf> {
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let root = util::git_root(&cwd).unwrap_or_else(|| cwd.clone());
    let mut dirs: Vec<&Path> = cwd.ancestors().take_while(|d| d.starts_with(&root)).collect();
    dirs.reverse();
    dirs.iter().filter_map(|d| PROJECT_FILES.iter().map(|n| d.join(n)).find(|p| p.is_file())).collect()
}

/// The `key: value` lines between the two `---` lines that open a SKILL.md.
pub fn front_matter(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return out;
    }
    let mut key: Option<String> = None;
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if let Some(k) = &key
            && line.starts_with([' ', '\t'])
        {
            let cur = out.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            out.insert(k.clone(), json!(format!("{cur} {}", line.trim()).trim()));
            continue;
        }
        let Some((name, value)) = line.split_once(':') else { continue };
        if name.trim().is_empty() || name.trim_start().starts_with('#') {
            continue;
        }
        let value = value.trim();
        let value = if matches!(value, ">" | "|" | ">-" | "|-") { "" } else { value.trim_matches(['"', '\'']) };
        key = Some(name.trim().to_string());
        out.insert(name.trim().to_string(), json!(value));
    }
    out
}

/// Skills: a directory with a SKILL.md that opens with a name and a description. The person's own come first; in a
/// folder they trust, the repository's and cwd's replace one of the same name.
pub fn skills(cwd: &Path, trusted: bool) -> Vec<(String, String, PathBuf)> {
    let mut dirs = vec![util::home().join("skills")];
    if trusted {
        let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let root = util::git_root(&cwd).unwrap_or_else(|| cwd.clone());
        for base in if root == cwd { vec![root] } else { vec![root, cwd] } {
            dirs.push(base.join(".agents").join("skills"));
            dirs.push(base.join(".rohand").join("skills"));
        }
    }
    let mut found: Vec<(String, String, PathBuf)> = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let mut paths: Vec<PathBuf> =
            entries.filter_map(Result::ok).map(|e| e.path().join("SKILL.md")).filter(|p| p.is_file()).collect();
        paths.sort();
        for p in paths {
            let text = fs::read_to_string(&p).unwrap_or_default();
            let meta = front_matter(util::clip(&text, 8000));
            let fallback =
                p.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let name = meta
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or(fallback);
            let desc = meta
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            found.retain(|(n, _, _)| *n != name);
            found.push((name, util::clip(&desc, 500).to_string(), p));
        }
    }
    found
}

/// Environment and instructions, sent once at the start of a session as part of the first message. Nothing is added
/// for what is not there. *trusted* is false in a folder the person does not trust: its AGENTS.md and skills stay out.
pub fn context_block(cwd: &Path, trusted: bool, rohand: &str, studio_port: u16) -> String {
    const MAX_CHARS: usize = 40_000;
    let mut parts = vec![format!("<environment>\n{}\n</environment>", environment(cwd))];
    let mine = util::home().join("AGENTS.md");
    let mut files: Vec<(PathBuf, &str)> = Vec::new();
    if mine.is_file() {
        files.push((mine, "user_instructions"));
    }
    if trusted {
        files.extend(project_files(cwd).into_iter().map(|p| (p, "project_instructions")));
    }
    for (f, tag) in files {
        let mut text = fs::read_to_string(&f).unwrap_or_default();
        if text.chars().count() > MAX_CHARS {
            text = format!("{}\n…[truncated; full file: {}]", util::clip(&text, MAX_CHARS), f.display());
        }
        parts.push(format!("<{tag} path=\"{}\">\n{}\n</{tag}>", f.display(), text.trim()));
    }
    let listed = skills(cwd, trusted);
    if !listed.is_empty() {
        let rows: Vec<String> = listed.iter().map(|(n, d, p)| format!("- {n}: {d} ({})", p.display())).collect();
        parts.push(format!(
            "<skills>\nInstructions the person keeps for particular kinds of task, one file each. Read a file when \
             your task matches its description.\n{}\n</skills>",
            rows.join("\n")
        ));
    }
    let servers = crate::mcp::servers(&load_settings());
    if !servers.is_empty() {
        let names: Vec<String> = servers.keys().cloned().collect();
        parts.push(crate::mcp::note(&names, &format!("{rohand} mcp")));
    }
    if let Some(section) = roblox::context_section(cwd, rohand, studio_port) {
        parts.push(section);
    }
    format!("<context>\n{}\n</context>\n\n", parts.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_models_name_picks_the_api_through_a_gateway() {
        let gw =
            json!({"api_base": "http://127.0.0.1:4000/v1/", "api_key_env": "GW_KEY", "accounts": {"gw-": "team-a"}});
        let claude = gateway_route("gw-claude-opus-5-5", &gw);
        assert_eq!((claude.provider, claude.api_base.as_str()), (ANTHROPIC, "http://127.0.0.1:4000"));
        let gemini = gateway_route("gw-gemini-4-neon", &gw);
        assert_eq!((gemini.provider, gemini.api_base.as_str()), (CHAT, "http://127.0.0.1:4000/v1"));
        let gpt = gateway_route("gw-gpt-6-astra", &gw);
        assert_eq!((gpt.provider, gpt.api_key_env.as_deref()), (RESPONSES, Some("GW_KEY")));
        let own =
            gateway_route("claude-opus-5-5", &json!({"api_base": "http://h/v1", "anthropic_api_base": "http://a"}));
        assert_eq!(own.api_base, "http://a");
        let mut cfg = Config::default();
        claude.apply(&mut cfg);
        assert_eq!((cfg.provider.as_str(), cfg.auth.as_str()), (ANTHROPIC, "api_key"));
        assert_eq!(crate::providers::deployment("gw-gpt-6-astra", cfg.accounts.as_ref()), "gw/gpt-6-astra@team-a");
        assert_eq!(crate::providers::deployment("gpt-6-astra", cfg.accounts.as_ref()), "gpt-6-astra");
        assert!(gateway(&json!({"gateway": {"api_base": ""}}).as_object().unwrap().clone()).is_none());
    }

    #[test]
    fn reads_skill_front_matter() {
        let meta = front_matter("---\nname: place-audit\ndescription: >\n  Audit a place\n  for problems.\n---\nbody");
        assert_eq!(meta["name"], "place-audit");
        assert_eq!(meta["description"], "Audit a place for problems.");
        assert!(front_matter("no front matter").is_empty());
    }

    #[test]
    fn project_files_run_from_root_to_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("game/src")).unwrap();
        fs::write(root.join("AGENTS.md"), "root").unwrap();
        fs::write(root.join("game/CLAUDE.md"), "game").unwrap();
        let found = project_files(&root.join("game/src"));
        assert_eq!(found, vec![root.join("AGENTS.md"), root.join("game/CLAUDE.md")]);
    }
}
