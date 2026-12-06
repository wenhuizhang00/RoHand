//! The command line: interactive and headless sessions, sign-in, and the Roblox subcommands the model reaches from
//! bash (`studio`, `rbx`, `luau`).

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::agent::{Agent, Cancelled};
use crate::config::{ANTHROPIC, CHAT, RESPONSES};
use crate::roblox::{luau, rbx, studio};
use crate::session::{self, Overrides};
use crate::ui::{self, Mode, Style};
use crate::{VERSION, auth, util};

#[derive(Parser)]
#[command(
    name = "rohand",
    version,
    about = "Freehand for Roblox: an agent harness that leaves the decisions to the model",
    long_about = "RoHand gives a frontier model a short descriptive prompt, one bash tool, a transcript it edits \
                  itself, and a meter after every turn. Roblox Studio, place files and Luau are reached from that one \
                  tool through `rohand studio`, `rohand rbx` and `rohand luau`.\n\nWith no subcommand: an interactive \
                  session in this directory; with -p: one headless task."
)]
struct Cli {
    /// Headless: work on TASK, activity on stderr, the final summary on stdout ("-" reads the task from stdin)
    #[arg(short = 'p', long = "print", value_name = "TASK")]
    print: Option<String>,
    /// Continue the most recent session in this directory
    #[arg(short = 'c', long = "continue")]
    cont: bool,
    /// Resume the session whose id starts with ID
    #[arg(long, value_name = "ID")]
    resume: Option<String>,
    /// Headless: one JSON event per line on stdout
    #[arg(long)]
    json: bool,
    /// Model name sent to the API
    #[arg(short, long)]
    model: Option<String>,
    /// openai-responses | anthropic | openai-chat
    #[arg(long)]
    provider: Option<String>,
    /// API base URL (a gateway, or any OpenAI-compatible server with --provider openai-chat)
    #[arg(long)]
    api_base: Option<String>,
    /// Environment variable that holds the API key
    #[arg(long)]
    api_key_env: Option<String>,
    /// Reasoning effort: none, low, medium, high, xhigh, max (as the model supports), or default
    #[arg(long)]
    effort: Option<String>,
    /// Work in DIR instead of the current directory
    #[arg(short = 'C', long = "cd", value_name = "DIR")]
    cd: Option<PathBuf>,
    /// Show the model's reasoning summaries as they stream
    #[arg(long)]
    show_reasoning: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Save an API key (it is asked for, never passed as an argument)
    Login {
        /// openai | anthropic | chat (an OpenAI-compatible server or gateway)
        service: Option<String>,
        /// The variable name the key is saved under (default: the service's usual one)
        #[arg(long)]
        key_env: Option<String>,
        /// For chat: the server's base URL, e.g. https://openrouter.ai/api/v1
        #[arg(long)]
        api_base: Option<String>,
        /// For chat: the model to use by default
        #[arg(long)]
        model: Option<String>,
        /// Make this service the default for new sessions
        #[arg(long)]
        default: bool,
    },
    /// Remove a saved API key
    Logout {
        /// The variable name the key is saved under, e.g. OPENAI_API_KEY
        name: Option<String>,
    },
    /// Which credentials, defaults and Studio connection there are
    Status,
    /// Offline checks of the setup: credentials, tools, the Studio plugin and bridge
    Doctor,
    /// List sessions (this directory's; --all for every one)
    Sessions {
        #[arg(long)]
        all: bool,
    },
    /// Trust this folder: its AGENTS.md and skills go into the model's first message
    Trust {
        /// Stop trusting it
        #[arg(long)]
        revoke: bool,
    },
    /// Roblox Studio: run Luau in a connected Studio, manage the companion plugin and the bridge
    #[command(subcommand)]
    Studio(StudioCommand),
    /// Roblox place and model files (.rbxl, .rbxlx, .rbxm, .rbxmx), read and edited without Studio
    #[command(subcommand)]
    Rbx(RbxCommand),
    /// Luau source files
    #[command(subcommand)]
    Luau(LuauCommand),
}

#[derive(Subcommand)]
enum StudioCommand {
    /// Run Luau in the connected Studio; prints what the code printed, then `=> ` and what it returned
    #[command(
        long_about = "Run Luau in the connected Roblox Studio and print what the code printed, then `=> ` and its \
                      return values. The code runs with plugin permissions (it can read and change the whole place, \
                      and use `plugin`); in edit mode each run is one undo step in Studio. Exit status: 0 ran, 1 the \
                      Luau code raised an error, 2 it did not run (Studio not connected, timeout).\n\nExamples:\n  \
                      rohand studio run 'return #workspace:GetDescendants()'\n  rohand studio run -f build_obby.luau \
                      --timeout 120\n  rohand studio run --context server 'return #game.Players:GetPlayers()'"
    )]
    Run {
        /// The code ("-" reads it from stdin)
        code: Option<String>,
        /// Read the code from FILE
        #[arg(short, long)]
        file: Option<PathBuf>,
        /// Where to run: edit, or during a playtest server / client
        #[arg(long, default_value = "edit")]
        context: String,
        /// Only a Studio whose place name contains PLACE (when several are open)
        #[arg(long)]
        place: Option<String>,
        /// Seconds the code may run before it is stopped
        #[arg(long, default_value_t = 30)]
        timeout: u64,
        /// Seconds to wait for Studio to connect and pick the code up
        #[arg(long, default_value_t = 10)]
        wait: u64,
        /// Print the raw result as JSON
        #[arg(long)]
        json: bool,
    },
    /// Whether Studio is connected, and which places and contexts
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Install the companion plugin into Studio's Plugins folder (restart Studio afterwards)
    Install {
        /// Studio's Plugins folder, when it is not the usual one
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Remove the companion plugin
    Uninstall {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Run the bridge in the foreground (it is normally started in the background on demand)
    Serve {
        #[arg(long)]
        port: Option<u16>,
        /// Exit after this many minutes without any use; 0 = never
        #[arg(long)]
        idle_exit_mins: Option<u64>,
    },
    /// Stop the background bridge
    Stop,
}

#[derive(Subcommand)]
enum RbxCommand {
    /// The instance tree, with script line counts
    Tree {
        file: PathBuf,
        /// Start at this instance (Workspace.Map or Workspace/Map)
        #[arg(long)]
        root: Option<String>,
        /// Levels to show
        #[arg(long)]
        depth: Option<usize>,
        /// Lines to show at most
        #[arg(long, default_value_t = 2000)]
        max: usize,
    },
    /// An instance's properties and children
    Props { file: PathBuf, path: String },
    /// Every Script, LocalScript and ModuleScript with its path and length
    Scripts { file: PathBuf },
    /// A script's source
    Cat { file: PathBuf, path: String },
    /// Replace a script's source and save the file
    SetSource {
        file: PathBuf,
        path: String,
        /// The new source ("-" = stdin)
        #[arg(long)]
        from: PathBuf,
        /// Save to OUT instead of changing FILE (format by extension)
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Write every script to DIR as .server.luau / .client.luau / .luau files, laid out like the tree
    Extract { file: PathBuf, dir: PathBuf },
    /// Instances by class and/or name (NAME may use * and ?)
    Find {
        file: PathBuf,
        #[arg(long)]
        class: Option<String>,
        #[arg(long)]
        name: Option<String>,
    },
}

#[derive(Subcommand)]
enum LuauCommand {
    /// Report Luau syntax errors as path:line:column: message (directories are searched for .lua and .luau files)
    Check {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
    },
}

pub fn main() -> i32 {
    let cli = Cli::parse();
    let cwd = match &cli.cd {
        Some(d) => match d.canonicalize() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("rohand: {}: {e}", d.display());
                return 2;
            }
        },
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    match cli.command {
        Some(Command::Login { service, key_env, api_base, model, default }) => {
            login(service, key_env, api_base, model, default)
        }
        Some(Command::Logout { name }) => logout(name),
        Some(Command::Status) => status(),
        Some(Command::Doctor) => doctor(),
        Some(Command::Sessions { all }) => sessions(&cwd, all),
        Some(Command::Trust { revoke }) => match session::set_trust(&cwd, !revoke) {
            Ok(()) => {
                println!("{} {}", if revoke { "No longer trusted:" } else { "Trusted:" }, cwd.display());
                0
            }
            Err(e) => {
                eprintln!("rohand: {e}");
                1
            }
        },
        Some(Command::Studio(cmd)) => studio_command(cmd),
        Some(Command::Rbx(cmd)) => rbx_command(cmd),
        Some(Command::Luau(LuauCommand::Check { paths })) => luau::check_paths(&paths),
        None => {
            let over = Overrides {
                model: cli.model.clone(),
                provider: cli.provider.clone(),
                api_base: cli.api_base.clone(),
                api_key_env: cli.api_key_env.clone(),
                effort: cli.effort.clone(),
            };
            let resume = match resume_dir(&cwd, cli.cont, cli.resume.as_deref()) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("rohand: {e}");
                    return 2;
                }
            };
            match cli.print {
                Some(task) => headless(&cwd, &task, over, resume, cli.json),
                None => ui::Interactive { cwd, over, resume, show_reasoning: cli.show_reasoning }.run(),
            }
        }
    }
}

fn resume_dir(cwd: &Path, cont: bool, resume: Option<&str>) -> Result<Option<PathBuf>, String> {
    if let Some(id) = resume {
        return session::find(id)
            .map(Some)
            .ok_or_else(|| format!("no single session starts with {id:?} (`rohand sessions --all`)"));
    }
    if cont {
        return session::latest_for(cwd)
            .map(|s| Some(s.path))
            .ok_or_else(|| "no earlier session in this directory".into());
    }
    Ok(None)
}

fn studio_port() -> u16 {
    crate::config::studio_port(session::load_settings().get("studio_port").and_then(Value::as_u64).map(|p| p as u16))
}

fn exit_code(status: &str) -> i32 {
    match status {
        "done" | "replied" => 0,
        "interrupted" => 130,
        _ => 1,
    }
}

fn headless(cwd: &Path, task: &str, over: Overrides, resume: Option<PathBuf>, json_out: bool) -> i32 {
    let task = if task == "-" {
        let mut buf = String::new();
        if std::io::stdin().read_to_string(&mut buf).is_err() {
            eprintln!("rohand: could not read the task from stdin");
            return 2;
        }
        buf
    } else {
        task.to_string()
    };
    if task.trim().is_empty() {
        eprintln!("rohand: no task given");
        return 2;
    }
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("rohand: {e}");
            return 2;
        }
    };
    let mode = if json_out { Mode::Json } else { Mode::Headless };
    let resumed = resume.is_some();
    let cfg: crate::config::Config = match &resume {
        Some(d) => {
            util::read_json(&d.join("config.json")).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
        }
        None => session::new_config(cwd, &over),
    };
    if cfg.auth != "none" && auth::api_key(&cfg.api_key_env()).is_none() {
        eprintln!(
            "rohand: no API key for {} (${}): set it, or save one with `rohand login`",
            cfg.provider,
            cfg.api_key_env()
        );
        return 2;
    }
    let dir = match resume {
        Some(d) => d,
        None => {
            let trusted = session::trust(cwd) == Some(true);
            if !trusted && !session::project_files(cwd).is_empty() {
                eprintln!(
                    "rohand: this folder is not trusted, so its AGENTS.md is left out (`rohand trust` changes that)"
                );
            }
            let dir = match session::create(cwd, false, &over) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("rohand: could not create the session: {e}");
                    return 2;
                }
            };
            if studio::plugin_installed() {
                studio::start_in_background(cfg.studio_port);
            }
            let block = session::context_block(cwd, trusted, &util::own_command(), cfg.studio_port);
            if let Err(e) = std::fs::write(dir.join("task.md"), block + &task) {
                eprintln!("rohand: {e}");
                return 2;
            }
            dir
        }
    };
    let mut agent = match Agent::open(&dir) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("rohand: could not open the session: {e}");
            return 2;
        }
    };
    agent.set_observer(ui::observer(mode, false));
    if json_out {
        println!(
            "{}",
            json!({"type": "session", "schema": 1, "id": dir.file_name().map(|n| n.to_string_lossy().to_string()),
                               "path": dir, "version": VERSION, "resumed": resumed})
        );
    }
    let token = agent.cancel_token();
    let (status, summary) = if resumed {
        agent.start();
        let token = agent.cancel_token();
        match ui::with_interrupt(&rt, token, agent.submit(&task, Vec::new())) {
            Ok(r) => r,
            Err(Cancelled) => {
                agent.interrupted();
                ("interrupted".into(), "the run was interrupted".into())
            }
        }
    } else {
        match ui::with_interrupt(&rt, token, agent.run()) {
            Ok(r) => r,
            Err(e) => ("error".into(), e),
        }
    };
    if json_out {
        let m = &agent.meta;
        println!(
            "{}",
            json!({"type": "result", "status": status, "summary": summary, "session": dir,
                               "model": agent.cfg.model, "usage": {"input_tokens": m.input_tokens,
                               "cached_tokens": m.cached_tokens, "output_tokens": m.output_tokens,
                               "cost_usd": if m.cost_known { Some(m.cost_usd) } else { None }, "turns": m.turn}})
        );
    } else {
        eprintln!("{}", ui::footer(&agent, Style::detect(std::io::stderr().is_terminal())));
        if exit_code(&status) == 0 {
            println!("{summary}");
        } else {
            eprintln!("rohand: {status}: {summary}");
            if !summary.is_empty() {
                println!("{summary}");
            }
        }
    }
    exit_code(&status)
}

// ---- credentials ------------------------------------------------------------------------------------------------ //

fn login(
    service: Option<String>,
    key_env: Option<String>,
    api_base: Option<String>,
    model: Option<String>,
    default: bool,
) -> i32 {
    let service = match service {
        Some(s) => s,
        None => {
            eprintln!("Which service? openai, anthropic, or chat (an OpenAI-compatible server or gateway)");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            line.trim().to_string()
        }
    };
    let (provider, env) = match service.as_str() {
        "openai" => (RESPONSES, key_env.unwrap_or_else(|| "OPENAI_API_KEY".into())),
        "anthropic" | "claude" => (ANTHROPIC, key_env.unwrap_or_else(|| "ANTHROPIC_API_KEY".into())),
        "chat" | "openai-chat" | "gateway" => {
            if api_base.is_none() {
                eprintln!("rohand login chat needs --api-base, e.g. --api-base https://openrouter.ai/api/v1");
                return 2;
            }
            (CHAT, key_env.unwrap_or_else(|| "ROHAND_CHAT_API_KEY".into()))
        }
        other => {
            eprintln!("rohand: unknown service {other:?}; choose openai, anthropic or chat");
            return 2;
        }
    };
    let key = match auth::read_secret(&format!("API key for {service} (typed unseen, saved as {env}): ")) {
        Ok(k) if !k.is_empty() => k,
        _ => {
            eprintln!("rohand: no key entered; nothing saved");
            return 1;
        }
    };
    let mut store = auth::Store::load();
    store.api_keys.insert(env.clone(), key);
    if let Err(e) = store.save() {
        eprintln!("rohand: could not save the key: {e}");
        return 1;
    }
    let mut settings = session::load_settings();
    // The first credential decides the default by itself.
    if default || !settings.contains_key("provider") {
        settings.insert("provider".into(), json!(provider));
        settings.remove("model");
        settings.remove("api_base");
        settings.remove("api_key_env");
        if provider == CHAT {
            settings.insert("api_base".into(), json!(api_base));
            settings.insert("api_key_env".into(), json!(env));
            if let Some(m) = model {
                settings.insert("model".into(), json!(m));
            }
        } else if !matches!(env.as_str(), "OPENAI_API_KEY" | "ANTHROPIC_API_KEY") {
            settings.insert("api_key_env".into(), json!(env));
        }
        if let Err(e) = session::save_settings(&settings) {
            eprintln!("rohand: could not save the settings: {e}");
            return 1;
        }
        println!("Saved {env} in {}; new sessions use {provider}.", auth::path().display());
    } else {
        println!("Saved {env} in {}.", auth::path().display());
    }
    0
}

fn logout(name: Option<String>) -> i32 {
    let mut store = auth::Store::load();
    let names: Vec<String> = store.api_keys.keys().cloned().collect();
    let target = match name {
        Some(n) => n,
        None if names.len() == 1 => names[0].clone(),
        None => {
            eprintln!(
                "Saved keys: {}. Name the one to remove: rohand logout NAME",
                if names.is_empty() { "none".into() } else { names.join(", ") }
            );
            return if names.is_empty() { 0 } else { 2 };
        }
    };
    if store.api_keys.remove(&target).is_none() {
        eprintln!("rohand: no saved key named {target}");
        return 1;
    }
    match store.save() {
        Ok(()) => {
            println!("Removed {target}.");
            0
        }
        Err(e) => {
            eprintln!("rohand: {e}");
            1
        }
    }
}

fn status() -> i32 {
    let style = Style::detect(std::io::stdout().is_terminal());
    let cwd = std::env::current_dir().unwrap_or_default();
    let cfg = session::new_config(&cwd, &Overrides::default());
    println!("{} {VERSION}", style.bold("RoHand"));
    println!(
        "new sessions: {} ({}), effort {}, api {}",
        cfg.model,
        cfg.provider,
        cfg.effort(),
        if cfg.api_base().is_empty() { "(not set)".into() } else { cfg.api_base() }
    );
    let store = auth::Store::load();
    for env in ["OPENAI_API_KEY", "ANTHROPIC_API_KEY"]
        .iter()
        .map(|s| s.to_string())
        .chain(store.api_keys.keys().cloned())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let from_env = std::env::var(&env).ok().filter(|v| !v.is_empty());
        let saved = store.api_keys.get(&env);
        let where_ = match (&from_env, saved) {
            (Some(k), _) => format!("{} (environment)", auth::mask(k)),
            (None, Some(k)) => format!("{} (saved)", auth::mask(k)),
            (None, None) => style.dim("not set"),
        };
        println!("{env}: {where_}");
    }
    let port = studio_port();
    println!(
        "Studio plugin: {}",
        if studio::plugin_installed() {
            style.green("installed")
        } else {
            style.dim("not installed (`rohand studio install`)")
        }
    );
    match studio::status_blocking(port, Duration::from_millis(500)) {
        Some(st) => {
            let rows = studio::connected(&st);
            if rows.is_empty() {
                println!("Studio bridge: running on 127.0.0.1:{port}, no Studio connected");
            } else {
                for r in rows {
                    println!(
                        "Studio: {} ({}, Studio {}, plugin {})",
                        r["place"].as_str().unwrap_or("?"),
                        r["context"].as_str().unwrap_or("?"),
                        r["studio"].as_str().unwrap_or("?"),
                        r["plugin"].as_str().unwrap_or("?")
                    );
                }
            }
        }
        None => println!(
            "Studio bridge: {}",
            style.dim("not running (it starts when a session or `rohand studio run` needs it)")
        ),
    }
    0
}

fn doctor() -> i32 {
    let style = Style::detect(std::io::stdout().is_terminal());
    let mut problems = 0;
    let mut check = |ok: bool, good: String, bad: String| {
        if ok {
            println!("{} {good}", style.green("✓"));
        } else {
            problems += 1;
            println!("{} {bad}", style.yellow("!"));
        }
    };
    let home = util::home();
    check(true, format!("home: {}", home.display()), String::new());
    let auth_path = auth::path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&auth_path) {
            let mode = meta.permissions().mode() & 0o777;
            check(
                mode & 0o077 == 0,
                format!("{} is private ({mode:o})", auth_path.display()),
                format!("{} is readable by others ({mode:o}): chmod 600 it", auth_path.display()),
            );
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let cfg = session::new_config(&cwd, &Overrides::default());
    let key = cfg.auth == "none" || auth::api_key(&cfg.api_key_env()).is_some();
    check(
        key,
        format!("a key for {} (${})", cfg.provider, cfg.api_key_env()),
        format!("no key for {} (${}): `rohand login`", cfg.provider, cfg.api_key_env()),
    );
    check(
        util::which("bash").is_some(),
        "bash is on PATH".into(),
        "bash is not on PATH: the model's one tool needs it".into(),
    );
    let tools: Vec<&str> = ["rojo", "lune", "selene", "stylua", "wally", "rokit"]
        .into_iter()
        .filter(|t| util::which(t).is_some())
        .collect();
    println!(
        "{} Roblox tools on PATH: {}",
        style.dim("·"),
        if tools.is_empty() { "none (the model can install what it needs)".into() } else { tools.join(", ") }
    );
    match studio::plugins_dir() {
        Some(dir) => {
            let path = dir.join(studio::PLUGIN_FILE);
            let current = studio::build_plugin(studio_port()).ok();
            let installed = std::fs::read(&path).ok();
            match (installed, current) {
                (Some(a), Some(b)) if a == b => {
                    check(true, format!("Studio plugin is installed and current ({})", path.display()), String::new())
                }
                (Some(_), _) => check(
                    false,
                    String::new(),
                    format!(
                        "Studio plugin at {} is from another version or port: `rohand studio install`",
                        path.display()
                    ),
                ),
                (None, _) => {
                    check(false, String::new(), "Studio plugin is not installed: `rohand studio install`".into())
                }
            }
        }
        None => println!(
            "{} Studio's Plugins folder is unknown on this OS (`rohand studio install --dir DIR`)",
            style.dim("·")
        ),
    }
    let port = studio_port();
    match studio::status_blocking(port, Duration::from_millis(500)) {
        Some(st) => {
            let n = studio::connected(&st).len();
            check(
                n > 0,
                format!("Studio bridge on 127.0.0.1:{port} with {n} Studio session(s) connected"),
                format!("Studio bridge on 127.0.0.1:{port} is running, but no Studio is connected"),
            );
        }
        None => println!("{} Studio bridge is not running; it starts on demand", style.dim("·")),
    }
    if problems == 0 { 0 } else { 1 }
}

fn sessions(cwd: &Path, all: bool) -> i32 {
    let cwd_s = cwd.to_string_lossy().to_string();
    let list: Vec<session::SessionInfo> =
        session::all_sessions().into_iter().filter(|s| all || s.cwd == cwd_s).collect();
    if list.is_empty() {
        println!("No sessions{}.", if all { "" } else { " in this directory (--all lists every one)" });
        return 0;
    }
    for s in list {
        let when = chrono::DateTime::from_timestamp(s.updated as i64, 0)
            .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let place = if all { format!("  {}", s.cwd) } else { String::new() };
        println!("{}  {when}  {:>3} turns  ${:.2}  {}{place}", s.id, s.turns, s.cost_usd, s.title.unwrap_or_default());
    }
    0
}

// ---- Roblox subcommands ----------------------------------------------------------------------------------------- //

fn studio_command(cmd: StudioCommand) -> i32 {
    let port = studio_port();
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("rohand: {e}");
            return 2;
        }
    };
    match cmd {
        StudioCommand::Serve { port: p, idle_exit_mins } => {
            let idle = match idle_exit_mins {
                Some(0) => None,
                Some(m) => Some(Duration::from_secs(m * 60)),
                None => None,
            };
            match rt.block_on(studio::serve(p.unwrap_or(port), idle)) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("rohand studio serve: {e:#}");
                    1
                }
            }
        }
        StudioCommand::Install { dir } => match studio::install(dir, port) {
            Ok(path) => {
                println!("Installed the RoHand plugin: {}", path.display());
                println!(
                    "Restart Roblox Studio (or reload plugins). When Studio asks, allow RoHand to send HTTP requests to localhost."
                );
                println!("A \"RoHand\" button appears under the Plugins tab; it turns the connection off and on.");
                0
            }
            Err(e) => {
                eprintln!("rohand studio install: {e:#}");
                1
            }
        },
        StudioCommand::Uninstall { dir } => match studio::uninstall(dir) {
            Ok(Some(path)) => {
                println!("Removed {}", path.display());
                0
            }
            Ok(None) => {
                println!("The plugin is not installed.");
                0
            }
            Err(e) => {
                eprintln!("rohand studio uninstall: {e:#}");
                1
            }
        },
        StudioCommand::Stop => {
            let result: anyhow::Result<bool> = rt.block_on(async {
                let client = studio::Client::new(port)?;
                if !client.is_up().await {
                    return Ok(false);
                }
                client.shutdown().await?;
                Ok(true)
            });
            match result {
                Ok(true) => println!("Stopped the Studio bridge."),
                Ok(false) => println!("The Studio bridge is not running."),
                Err(e) => {
                    eprintln!("rohand studio stop: {e:#}");
                    return 1;
                }
            }
            0
        }
        StudioCommand::Status { json: as_json } => {
            let result: anyhow::Result<Value> = rt.block_on(async {
                let client = studio::Client::new(port)?;
                client.ensure().await?;
                // A plugin polls again within a few seconds of the bridge coming up.
                for _ in 0..30 {
                    let st = client.status().await?;
                    if !studio::connected(&st).is_empty() {
                        return Ok(st);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                client.status().await
            });
            match result {
                Ok(st) if as_json => {
                    println!("{st}");
                    0
                }
                Ok(st) => {
                    let rows = studio::connected(&st);
                    if rows.is_empty() {
                        println!("No Studio is connected (bridge on 127.0.0.1:{port}).");
                        if !studio::plugin_installed() {
                            println!("The plugin is not installed: `rohand studio install`, then restart Studio.");
                        } else {
                            println!(
                                "Open Studio; check that the RoHand button under Plugins is on and HTTP requests to localhost are allowed."
                            );
                        }
                        return 2;
                    }
                    for r in rows {
                        let busy = if r["busy"] == true { ", running code" } else { "" };
                        println!(
                            "{} ({}): place id {}, Studio {}, plugin {}{busy}",
                            r["place"].as_str().unwrap_or("?"),
                            r["context"].as_str().unwrap_or("?"),
                            r["placeId"].as_str().unwrap_or("?"),
                            r["studio"].as_str().unwrap_or("?"),
                            r["plugin"].as_str().unwrap_or("?")
                        );
                    }
                    0
                }
                Err(e) => {
                    eprintln!("rohand studio status: {e:#}");
                    2
                }
            }
        }
        StudioCommand::Run { code, file, context, place, timeout, wait, json: as_json } => {
            let code = match (code, file) {
                (_, Some(f)) => match std::fs::read_to_string(&f) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("rohand studio run: {}: {e}", f.display());
                        return 2;
                    }
                },
                (Some(c), None) if c == "-" => {
                    let mut buf = String::new();
                    let _ = std::io::stdin().read_to_string(&mut buf);
                    buf
                }
                (Some(c), None) => c,
                (None, None) => {
                    eprintln!("rohand studio run: give the code as an argument, with -f FILE, or as - to read stdin");
                    return 2;
                }
            };
            let result: anyhow::Result<Value> = rt.block_on(async {
                let client = studio::Client::new(port)?;
                client.ensure().await?;
                client.run(&code, &context, place.as_deref(), timeout, wait).await
            });
            match result {
                Ok(v) if as_json => {
                    println!("{v}");
                    if v["ok"] == true {
                        0
                    } else if v.get("id").is_some() {
                        1
                    } else {
                        2
                    }
                }
                Ok(v) => studio::print_result(&v),
                Err(e) => {
                    eprintln!("rohand studio run: {e:#}");
                    2
                }
            }
        }
    }
}

fn rbx_command(cmd: RbxCommand) -> i32 {
    let result: anyhow::Result<()> = (|| {
        match cmd {
            RbxCommand::Tree { file, root, depth, max } => {
                let (dom, _) = rbx::load(&file)?;
                let start = match root {
                    Some(r) => rbx::resolve(&dom, &r)?,
                    None => dom.root_ref(),
                };
                println!("{}", rbx::tree(&dom, start, depth, max));
            }
            RbxCommand::Props { file, path } => {
                let (dom, _) = rbx::load(&file)?;
                let r = rbx::resolve(&dom, &path)?;
                println!("{}", rbx::props(&dom, r));
            }
            RbxCommand::Scripts { file } => {
                let (dom, _) = rbx::load(&file)?;
                let list = rbx::scripts(&dom);
                for (_, path, class, lines) in &list {
                    println!("{path} [{class}] {lines} lines");
                }
                println!("{} scripts", list.len());
            }
            RbxCommand::Cat { file, path } => {
                let (dom, _) = rbx::load(&file)?;
                let r = rbx::resolve(&dom, &path)?;
                print!("{}", rbx::source(&dom, r)?);
            }
            RbxCommand::SetSource { file, path, from, out } => {
                let text = if from.as_os_str() == "-" {
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf)?;
                    buf
                } else {
                    std::fs::read_to_string(&from)?
                };
                let (mut dom, format) = rbx::load(&file)?;
                let r = rbx::resolve(&dom, &path)?;
                rbx::set_source(&mut dom, r, &text)?;
                let saved = rbx::save_as(&file, out.as_deref(), &dom, format)?;
                println!(
                    "Set the source of {} ({} lines) in {}",
                    rbx::path_of(&dom, r),
                    text.lines().count(),
                    saved.display()
                );
            }
            RbxCommand::Extract { file, dir } => {
                let (dom, _) = rbx::load(&file)?;
                let files = rbx::extract(&dom, &dir)?;
                println!("Wrote {} scripts under {}", files.len(), dir.display());
            }
            RbxCommand::Find { file, class, name } => {
                let (dom, _) = rbx::load(&file)?;
                let found = rbx::find(&dom, class.as_deref(), name.as_deref());
                for line in &found {
                    println!("{line}");
                }
                println!("{} found", found.len());
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("rohand rbx: {e:#}");
            1
        }
    }
}
