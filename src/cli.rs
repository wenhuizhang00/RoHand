//! The command line: interactive and headless sessions, sign-in, and the Roblox subcommands the model reaches from
//! bash (`studio`, `rbx`, `luau`).

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::agent::{Agent, Cancelled};
use crate::commands;
use crate::config::CHAT;
use crate::roblox::{luau, rbx, studio};
use crate::session::{self, Overrides};
use crate::ui::{self, Mode, Style};
use crate::{VERSION, auth, util};

#[derive(Parser)]
#[command(
    name = "rohand",
    version,
    about = "RoHand: an agent harness for Roblox development that leaves the decisions to the model",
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
    /// Resume the session whose id starts with ID; without an ID, pick one of this folder's sessions
    #[arg(long, value_name = "ID", num_args = 0..=1, default_missing_value = "")]
    resume: Option<String>,
    /// Headless: one JSON event per line on stdout
    #[arg(long)]
    json: bool,
    /// Model name sent to the API
    #[arg(short, long, global = true)]
    model: Option<String>,
    /// openai-responses | anthropic | openai-chat
    #[arg(long, global = true)]
    provider: Option<String>,
    /// API base URL (a gateway, or any OpenAI-compatible server with --provider openai-chat)
    #[arg(long, global = true)]
    api_base: Option<String>,
    /// Environment variable that holds the API key
    #[arg(long, global = true)]
    api_key_env: Option<String>,
    /// Reasoning effort: none, low, medium, high, xhigh, max (as the model supports), or default
    #[arg(long, global = true)]
    effort: Option<String>,
    /// Work in DIR instead of the current directory
    #[arg(short = 'C', long = "cd", value_name = "DIR")]
    cd: Option<PathBuf>,
    /// Show the model's reasoning summaries as they stream
    #[arg(long)]
    show_reasoning: bool,
    /// With -c or --resume: go on in a copy of the session; it stays as it was
    #[arg(long)]
    fork: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Save an API key (it is asked for, never passed as an argument)
    Login {
        /// openai, anthropic, openrouter, gemini, deepseek, kimi, qwen, zai, minimax, xai, groq, mistral, or chat (any
        /// OpenAI-compatible server or gateway, with --api-base)
        service: Option<String>,
        /// The variable name the key is saved under (default: the service's usual one). With chat, --api-base names
        /// the server and --model its default model.
        #[arg(long)]
        key_env: Option<String>,
        /// Make this service the default for new sessions
        #[arg(long)]
        default: bool,
    },
    /// Upgrade RoHand with cargo, from the source it was installed from
    Update {
        /// Print the command instead of running it
        #[arg(long)]
        dry_run: bool,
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
    /// List, export or delete sessions
    Sessions {
        /// list | export | rm
        #[arg(default_value = "list")]
        action: String,
        /// Session ID (a unique prefix is enough)
        id: Option<String>,
        /// List sessions from every directory
        #[arg(long)]
        all: bool,
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// export: write to FILE instead of stdout (.html for a web page)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// export: a self-contained web page instead of Markdown
        #[arg(long)]
        html: bool,
        /// rm: do not ask
        #[arg(short, long)]
        yes: bool,
    },
    /// What each model call of a session was sent and got back
    Trace {
        /// Session ID (a unique prefix; default: the latest session here)
        id: Option<String>,
        /// Print request N exactly as it was sent (JSON)
        #[arg(long)]
        request: Option<u64>,
        /// Rebuild every request and check it against its recorded hash
        #[arg(long)]
        verify: bool,
        /// --request: write to FILE instead of stdout
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// The models the service lists (the provider of new sessions, or a service preset)
    Models {
        /// A service preset, e.g. openrouter or gemini
        service: Option<String>,
    },
    /// Live check of a provider: the model list, then a tiny agent run (sends a few small requests)
    Check {
        /// A service preset, e.g. openrouter or gemini
        service: Option<String>,
    },
    /// The skills a session here is told about
    Skills,
    /// MCP servers: list, add, remove; `tools` and `call` reach one from a command
    Mcp {
        #[command(subcommand)]
        cmd: Option<McpCommand>,
    },
    /// Token use over the last days: RoHand, and Codex and Claude Code from their local logs
    Stats {
        #[arg(long, default_value_t = 7.0)]
        days: f64,
        /// One row per tool and model
        #[arg(long)]
        by_model: bool,
    },
    /// Reclaim disk space under ~/.rohand (orphaned traces, old outputs, snapshots of folders that are gone)
    Gc {
        /// Keep what was used within this many days
        #[arg(long, default_value_t = 30.0)]
        days: f64,
        /// Show what would be removed without removing anything
        #[arg(long)]
        dry_run: bool,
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
enum McpCommand {
    /// The servers in ~/.rohand/config.json
    List,
    /// Add a server: `add NAME -- COMMAND [ARGS...]` or `add NAME --url URL`
    Add {
        name: String,
        /// A server reached over HTTP
        #[arg(long)]
        url: Option<String>,
        /// NAME=VALUE header for an HTTP server; ${VAR} is read from the environment at each call
        #[arg(long = "header")]
        headers: Vec<String>,
        /// NAME=VALUE environment variable for a command; ${VAR} is read from the environment at each call
        #[arg(long = "env")]
        env: Vec<String>,
        /// After `--`: the command that starts the server
        #[arg(last = true)]
        argv: Vec<String>,
    },
    /// Remove a server
    Remove { name: String },
    /// A server's tools; with a tool's name, its description and input schema
    Tools {
        server: String,
        tool: Option<String>,
        /// Every tool with its schema, as JSON
        #[arg(long)]
        json: bool,
        /// Seconds to wait for the server
        #[arg(long, default_value_t = 120.0)]
        timeout: f64,
    },
    /// Call a tool: `call SERVER TOOL '{"arg": "value"}'` ("-" reads the arguments from stdin)
    Call {
        server: String,
        tool: String,
        #[arg(default_value = "{}")]
        arguments: String,
        #[arg(long, default_value_t = 120.0)]
        timeout: f64,
    },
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
    // An unreadable settings file stops everything that reads or writes it, rather than being replaced by defaults.
    let reads_settings = !matches!(&cli.command, Some(Command::Rbx(_) | Command::Luau(_)));
    if reads_settings && let Err(problem) = session::read_settings() {
        eprintln!("rohand: {problem}");
        return 2;
    }
    let over = Overrides {
        model: cli.model.clone(),
        provider: cli.provider.clone(),
        api_base: cli.api_base.clone(),
        api_key_env: cli.api_key_env.clone(),
        effort: cli.effort.clone(),
    };
    match cli.command {
        Some(Command::Login { service, key_env, default }) => {
            login(service, key_env, over.api_base.clone(), over.model.clone(), default)
        }
        Some(Command::Logout { name }) => logout(name),
        Some(Command::Update { dry_run }) => update(dry_run),
        Some(Command::Status) => status(),
        Some(Command::Doctor) => doctor(),
        Some(Command::Sessions { action, id, all, limit, output, html, yes }) => {
            commands::sessions(&cwd, commands::SessionsArgs { action, id, all, limit, output, html, yes })
        }
        Some(Command::Trace { id, request, verify, output }) => {
            commands::trace_cmd(&cwd, id.as_deref(), request, verify, output.as_deref())
        }
        Some(Command::Models { service }) => commands::models(&cwd, service.as_deref(), &over),
        Some(Command::Check { service }) => commands::check(&cwd, service.as_deref(), &over),
        Some(Command::Skills) => commands::skills(&cwd),
        Some(Command::Mcp { cmd }) => match cmd.unwrap_or(McpCommand::List) {
            McpCommand::List => commands::mcp_list(),
            McpCommand::Add { name, url, headers, env, argv } => commands::mcp_add(&name, url, &headers, &env, &argv),
            McpCommand::Remove { name } => commands::mcp_remove(&name),
            McpCommand::Tools { server, tool, json, timeout } => {
                commands::mcp_use(&server, tool.as_deref(), None, json, timeout)
            }
            McpCommand::Call { server, tool, arguments, timeout } => {
                commands::mcp_use(&server, Some(&tool), Some(&arguments), false, timeout)
            }
        },
        Some(Command::Stats { days, by_model }) => commands::stats_cmd(days, by_model),
        Some(Command::Gc { days, dry_run }) => commands::gc(days, dry_run),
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
            let pick = cli.resume.as_deref() == Some("");
            if pick && cli.print.is_some() {
                eprintln!("rohand: with -p, pass the session: --resume ID (`rohand sessions` lists them)");
                return 2;
            }
            let picked = if pick {
                let here = cwd.to_string_lossy().to_string();
                let found: Vec<session::SessionInfo> =
                    session::all_sessions().into_iter().filter(|s| s.cwd == here).take(15).collect();
                let Ok(mut editor) = rustyline::DefaultEditor::new() else {
                    eprintln!("rohand: could not open the terminal");
                    return 2;
                };
                match ui::pick_session(&found, &mut editor, Style::detect(std::io::stdout().is_terminal())) {
                    Some(dir) => Some(dir),
                    None => return 0,
                }
            } else {
                None
            };
            let resume_id = if pick { None } else { cli.resume.as_deref() };
            let mut resume = match resume_dir(&cwd, cli.cont, resume_id) {
                Ok(r) => r.or(picked),
                Err(e) => {
                    eprintln!("rohand: {e}");
                    return 2;
                }
            };
            if cli.fork {
                let Some(original) = resume.take() else {
                    eprintln!("rohand: --fork goes with -c or --resume ID");
                    return 2;
                };
                match session::fork(&original) {
                    Ok(copy) => {
                        eprintln!(
                            "rohand: forked {} into {}",
                            original.file_name().unwrap_or_default().to_string_lossy(),
                            copy.file_name().unwrap_or_default().to_string_lossy()
                        );
                        resume = Some(copy);
                    }
                    Err(e) => {
                        eprintln!("rohand: could not fork the session: {e}");
                        return 2;
                    }
                }
            }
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

const UNTRUSTED_HEADLESS: &str = "This folder is not trusted, so its AGENTS.md and project skills are left out. To load \
them, run `rohand` here once and trust the folder.";

const SOURCE: &str = "https://github.com/wenhuizhang00/RoHand";

/// Upgrade with cargo from the source RoHand was installed from (`ROHAND_INSTALL_SPEC`: a checkout or another URL).
fn update(dry_run: bool) -> i32 {
    let exe = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    if exe.as_ref().is_some_and(|p| p.components().any(|c| c.as_os_str() == "target")) {
        println!("This RoHand is a build in a source checkout: `git pull && cargo build --release` there updates it.");
        return 0;
    }
    let spec =
        std::env::var("ROHAND_INSTALL_SPEC").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| SOURCE.into());
    let mut args = vec!["install".to_string(), "--locked".into(), "--force".into()];
    if Path::new(&spec).is_dir() {
        args.extend(["--path".into(), spec.clone()]);
    } else {
        args.extend(["--git".into(), spec.clone()]);
    }
    println!("cargo {}", args.join(" "));
    if dry_run {
        return 0;
    }
    if util::which("cargo").is_none() {
        eprintln!("rohand update needs cargo (https://rustup.rs), or run install.sh again");
        return 1;
    }
    match std::process::Command::new("cargo").args(&args).status() {
        Ok(s) if s.success() => {
            println!("Updated. If the Studio plugin is installed, `rohand studio install` refreshes it too.");
            0
        }
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("rohand update: {e}");
            1
        }
    }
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
    let trusted = session::trust(cwd) == Some(true);
    // A message command (the person's own, a trusted project's, a skill, /init, /review) is sent as its text;
    // RoHand's own commands are interactive only.
    let task = if task.trim_start().starts_with('/') {
        let head = task.split_whitespace().next().unwrap_or("");
        match crate::usercommands::expand(cwd, &task, trusted, &ui::OWN_COMMANDS) {
            Some(text) => text,
            None if ui::OWN_COMMANDS.contains(&head.trim_start_matches('/')) => {
                eprintln!("rohand: {head} works in an interactive session only");
                return 2;
            }
            None => task,
        }
    } else {
        task
    };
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
            let own_skills = session::skills(cwd, true).len() != session::skills(cwd, false).len();
            if !trusted && (!session::project_files(cwd).is_empty() || own_skills) {
                // Nobody is asked here, so without this line the project's instructions would just quietly be missing.
                eprintln!("{UNTRUSTED_HEADLESS}");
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
    let settings = session::load_settings();
    let sid = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let (pre, post) = crate::hooks::for_session(&settings, &sid, cwd);
    agent.pre_bash_hook = pre;
    agent.post_bash_hook = post;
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
    crate::hooks::post_turn(&settings, &sid, cwd, &status, &summary);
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
        // The answer is what stdout is for: `x=$(rohand -p ...)` must not take an error for one.
        if exit_code(&status) == 0 {
            println!("{summary}");
        } else {
            eprintln!("rohand: {status}: {summary}");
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
    let names: Vec<&str> = commands::SERVICES.iter().map(|s| s.name).collect();
    if let (None, Some(env)) = (&service, &key_env) {
        // A key under a name of the person's choosing (a gateway's, a local server's); the default stays as it is.
        let key = match auth::read_secret(&format!("API key to save as {env} (typed unseen): ")) {
            Ok(k) if !k.is_empty() => k,
            _ => {
                eprintln!("rohand: no key entered; nothing saved");
                return 1;
            }
        };
        let mut store = auth::Store::load();
        store.api_keys.insert(env.clone(), key);
        return match store.save() {
            Ok(()) => {
                println!(
                    "Saved {env} in {}. Sessions use it with --api-key-env {env} (or `api_key_env`).",
                    auth::path().display()
                );
                0
            }
            Err(e) => {
                eprintln!("rohand: could not save the key: {e}");
                1
            }
        };
    }
    let service = match service {
        Some(s) => s,
        None => {
            eprintln!(
                "Which service? {}, or chat (any OpenAI-compatible server or gateway, with --api-base)",
                names.join(", ")
            );
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            line.trim().to_string()
        }
    };
    let (provider, env, base, preset_model) = match (service.as_str(), commands::find_service(&service)) {
        ("chat" | "openai-chat" | "gateway", _) => {
            if api_base.is_none() {
                eprintln!("rohand login chat needs --api-base, e.g. --api-base https://openrouter.ai/api/v1");
                return 2;
            }
            (CHAT, key_env.unwrap_or_else(|| "ROHAND_CHAT_API_KEY".into()), api_base, model)
        }
        (_, Some(svc)) => (
            svc.provider,
            key_env.unwrap_or_else(|| svc.key_env.into()),
            api_base.or(svc.api_base.map(str::to_string)),
            model.or(svc.model.map(str::to_string)),
        ),
        (other, None) => {
            eprintln!("rohand: unknown service {other:?}; choose one of {}, or chat", names.join(", "));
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
        for key in ["model", "api_base", "api_key_env"] {
            settings.remove(key);
        }
        if let Some(b) = base {
            settings.insert("api_base".into(), json!(b));
        }
        if let Some(m) = preset_model {
            settings.insert("model".into(), json!(m));
        }
        if !matches!(env.as_str(), "OPENAI_API_KEY" | "ANTHROPIC_API_KEY") || provider == CHAT {
            settings.insert("api_key_env".into(), json!(env));
        }
        if let Err(e) = session::save_settings(&settings) {
            eprintln!("rohand: could not save the settings: {e}");
            return 1;
        }
        println!("Saved {env} in {}; new sessions use {provider}.", auth::path().display());
    } else {
        println!(
            "Saved {env} in {} (`rohand login {service} --default` makes it the default).",
            auth::path().display()
        );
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

/// Offline self-check of the environment and security: no API calls, no cost.
fn doctor() -> i32 {
    let mut ok = true;
    let mut row = |passed: Option<bool>, label: &str, detail: String| {
        if passed == Some(false) {
            ok = false;
        }
        let mark = match passed {
            Some(true) => "✓",
            Some(false) => "✗",
            None => "!",
        };
        println!("  {mark} {label:<16} {detail}");
    };
    println!("RoHand {VERSION} doctor ({}, {})", std::env::consts::OS, std::env::consts::ARCH);
    match std::process::Command::new("git").arg("--version").output() {
        Ok(out) if out.status.success() => {
            row(Some(true), "git", String::from_utf8_lossy(&out.stdout).trim().to_string())
        }
        _ => row(None, "git", "not found (/undo snapshots disabled)".into()),
    }
    let shell = util::which("bash").or_else(|| util::which("sh"));
    row(
        Some(shell.is_some()),
        "shell",
        shell.map(|p| p.display().to_string()).unwrap_or_else(|| "neither bash nor sh found on PATH".into()),
    );
    let cwd = std::env::current_dir().unwrap_or_default();
    let cfg = session::new_config(&cwd, &Overrides::default());
    let key = cfg.auth == "none" || auth::api_key(&cfg.api_key_env()).is_some();
    row(
        Some(key),
        "credentials",
        if key {
            format!("configured ({}, ${})", cfg.provider, cfg.api_key_env())
        } else {
            "not configured — run `rohand login` or set an API key".into()
        },
    );
    #[cfg(unix)]
    for path in [auth::path(), util::home().join("studio").join("token")] {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&path) {
            let mode = meta.permissions().mode() & 0o777;
            let safe = mode & 0o077 == 0;
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            let fix = if safe { String::new() } else { format!(" (too open; run `chmod 600 {}`)", path.display()) };
            row(Some(safe), &name, format!("mode {mode:o}{fix}"));
        }
    }
    let proxies: Vec<String> = ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "NO_PROXY"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()).map(|v| format!("{k}={v}")))
        .collect();
    row(Some(true), "proxy", if proxies.is_empty() { "none".into() } else { proxies.join(", ") });
    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "unset".into());
    let clipboard =
        ["pbcopy", "wl-copy", "xclip", "xsel"].into_iter().find(|c| util::which(c).is_some()).unwrap_or("none");
    row(Some(true), "tools", format!("editor={editor}, clipboard={clipboard}"));
    let home = util::home();
    let sizes: Vec<(&str, u64)> =
        ["sessions", "trace", "snapshots", "studio"].iter().map(|n| (*n, commands::dir_bytes(&home.join(n)))).collect();
    let total: u64 = sizes.iter().map(|(_, b)| b).sum();
    let parts: Vec<String> =
        sizes.iter().filter(|(_, b)| *b > 0).map(|(n, b)| format!("{n} {}", commands::fmt_bytes(*b))).collect();
    let big = total > 1_000_000_000;
    row(
        if big { None } else { Some(true) },
        "disk",
        format!(
            "{}{}{}",
            commands::fmt_bytes(total),
            if parts.is_empty() { " (empty)".into() } else { format!(" ({})", parts.join(", ")) },
            if big { " — run `rohand gc`" } else { "" }
        ),
    );
    let tools: Vec<&str> = ["rojo", "lune", "selene", "stylua", "wally", "rokit"]
        .into_iter()
        .filter(|t| util::which(t).is_some())
        .collect();
    row(
        Some(true),
        "roblox tools",
        if tools.is_empty() { "none on PATH (the model can install what it needs)".into() } else { tools.join(", ") },
    );
    match studio::plugins_dir() {
        Some(dir) => {
            let path = dir.join(studio::PLUGIN_FILE);
            let current = studio::build_plugin(studio_port()).ok();
            match (std::fs::read(&path).ok(), current) {
                (Some(a), Some(b)) if a == b => {
                    row(Some(true), "studio plugin", format!("installed and current ({})", path.display()))
                }
                (Some(_), _) => row(
                    None,
                    "studio plugin",
                    format!("{} is from another version or port: `rohand studio install`", path.display()),
                ),
                (None, _) => {
                    row(None, "studio plugin", "not installed (`rohand studio install` connects Roblox Studio)".into())
                }
            }
        }
        None => row(
            None,
            "studio plugin",
            "Studio's Plugins folder is unknown here (`rohand studio install --dir DIR`)".into(),
        ),
    }
    let port = studio_port();
    match studio::status_blocking(port, Duration::from_millis(500)) {
        Some(st) => {
            let n = studio::connected(&st).len();
            row(
                if n > 0 { Some(true) } else { None },
                "studio bridge",
                format!("127.0.0.1:{port}, {n} Studio session(s) connected"),
            );
        }
        None => row(Some(true), "studio bridge", format!("not running (it starts on demand on 127.0.0.1:{port})")),
    }
    if ok { 0 } else { 1 }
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }
}
