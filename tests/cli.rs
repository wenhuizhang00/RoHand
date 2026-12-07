//! The `rohand` binary itself: headless runs, continuing a session, JSON events, and the Roblox subcommands.

mod common;

use std::path::Path;
use std::process::Output;

use common::{fake, responses_call, responses_reply};
use rbx_dom_weak::{InstanceBuilder, WeakDom};
use serde_json::Value;
use serde_json::json;

struct Env {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        let env = Env { home: tempfile::tempdir().unwrap(), project: tempfile::tempdir().unwrap() };
        let p = env.project.path();
        std::fs::create_dir_all(p.join(".git")).unwrap();
        std::fs::write(
            p.join("default.project.json"),
            r#"{"name": "Obby", "tree": {"$className": "DataModel", "ReplicatedStorage": {"Shared": {"$path": "src/shared"}}}}"#,
        )
        .unwrap();
        std::fs::write(p.join("AGENTS.md"), "SECRET PROJECT RULES").unwrap();
        env
    }

    async fn run(&self, args: &[&str], key: Option<&str>) -> Output {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_rohand"));
        cmd.args(args)
            .current_dir(self.project.path())
            .env("ROHAND_HOME", self.home.path())
            .env("ROHAND_STUDIO_PORT", "1")
            .env_remove("OPENAI_API_KEY")
            .env_remove("ANTHROPIC_API_KEY");
        match key {
            Some(k) => cmd.env("ROHAND_TEST_KEY", k),
            None => cmd.env_remove("ROHAND_TEST_KEY"),
        };
        cmd.output().await.unwrap()
    }
}

fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn headless_runs_and_continues_a_session() {
    let api = fake(
        "/responses",
        vec![
            responses_call("call_1", "echo cli-works", None),
            responses_reply("Finished the task."),
            responses_reply("Continued."),
        ],
    )
    .await;
    let env = Env::new();
    let args = ["-p", "Do the thing", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY", "-m", "gpt-6.1-sol"];
    let out = env.run(&args, Some("sk-test-123")).await;
    assert!(out.status.success(), "stderr: {}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "Finished the task.\n");
    let stderr = text(&out.stderr);
    assert!(stderr.contains("not trusted"), "{stderr}");
    assert!(stderr.contains("Run a test command"), "activity goes to stderr: {stderr}");
    assert_eq!(api.header(0, "authorization").as_deref(), Some("Bearer sk-test-123"));

    let first = &api.bodies()[0];
    let task = first["input"][0]["content"][0]["text"].as_str().unwrap();
    let cwd = env.project.path().canonicalize().unwrap();
    assert!(task.starts_with("<context>\n<environment>\n"), "{task}");
    assert!(task.contains(&format!("cwd: {}", cwd.display())) || task.contains("cwd: "), "{task}");
    assert!(task.contains("<roblox>") && task.contains("ReplicatedStorage.Shared <- src/shared"), "{task}");
    assert!(!task.contains("SECRET PROJECT RULES"), "an untrusted folder's AGENTS.md stays out");
    assert!(task.trim_end().ends_with("Do the thing"));

    let out = env.run(&["-c", "-p", "And now this", "--api-key-env", "ROHAND_TEST_KEY"], Some("sk-test-123")).await;
    assert!(out.status.success(), "stderr: {}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "Continued.\n");
    let third = &api.bodies()[2];
    let input = third["input"].as_array().unwrap();
    assert!(input.len() > 4, "the continued session keeps its transcript: {input:?}");
    let last_user = input.iter().rev().find(|i| i["role"] == "user").unwrap();
    assert_eq!(last_user["content"][0]["text"], "And now this");

    let list = env.run(&["sessions"], None).await;
    assert!(text(&list.stdout).contains("Do the thing"), "{}", text(&list.stdout));
}

#[tokio::test(flavor = "multi_thread")]
async fn trusted_folders_send_their_instructions() {
    let api = fake("/responses", vec![responses_reply("ok")]).await;
    let env = Env::new();
    assert!(env.run(&["trust"], None).await.status.success());
    let out = env.run(&["-p", "Hi", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY"], Some("k")).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let task = api.bodies()[0]["input"][0]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(task.contains("<project_instructions") && task.contains("SECRET PROJECT RULES"), "{task}");
}

#[tokio::test(flavor = "multi_thread")]
async fn json_mode_prints_one_event_per_line() {
    let api = fake("/responses", vec![responses_call("c1", "echo json", None), responses_reply("JSON done.")]).await;
    let env = Env::new();
    let out =
        env.run(&["-p", "Go", "--json", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY"], Some("k")).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let events: Vec<Value> = text(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let kinds: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(kinds.first(), Some(&"session"));
    assert_eq!(kinds.last(), Some(&"result"));
    for k in ["model_call", "tool_start", "tool_end", "text"] {
        assert!(kinds.contains(&k), "{kinds:?}");
    }
    let result = events.last().unwrap();
    assert_eq!(result["status"], "done");
    assert_eq!(result["summary"], "JSON done.");
    assert_eq!(result["usage"]["turns"], 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_key_it_says_so_and_sends_nothing() {
    let api = fake("/responses", vec![]).await;
    let env = Env::new();
    let out = env.run(&["-p", "Hi", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY"], None).await;
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("no API key"), "{}", text(&out.stderr));
    assert!(api.bodies().is_empty());
}

fn write_place(path: &Path) {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let root = dom.root_ref();
    let ws = dom.insert(root, InstanceBuilder::new("Workspace"));
    dom.insert(ws, InstanceBuilder::new("Part").with_name("Baseplate").with_property("Anchored", true));
    let sss = dom.insert(root, InstanceBuilder::new("ServerScriptService"));
    dom.insert(sss, InstanceBuilder::new("Script").with_name("Main").with_property("Source", "print('old')"));
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    rbx_binary::to_writer(file, &dom, dom.root().children()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn rbx_and_luau_subcommands() {
    let env = Env::new();
    let place = env.project.path().join("game.rbxl");
    write_place(&place);
    let p = place.to_string_lossy().to_string();

    let tree = env.run(&["rbx", "tree", &p], None).await;
    assert!(text(&tree.stdout).contains("  Main [Script] (1 lines)"), "{}", text(&tree.stdout));
    let props = env.run(&["rbx", "props", &p, "Workspace.Baseplate"], None).await;
    assert!(text(&props.stdout).contains("Anchored: true"), "{}", text(&props.stdout));

    std::fs::write(env.project.path().join("new.luau"), "print('new')\nreturn nil\n").unwrap();
    let set = env.run(&["rbx", "set-source", &p, "ServerScriptService/Main", "--from", "new.luau"], None).await;
    assert!(set.status.success(), "{}", text(&set.stderr));
    let cat = env.run(&["rbx", "cat", &p, "ServerScriptService.Main"], None).await;
    assert_eq!(text(&cat.stdout), "print('new')\nreturn nil\n");
    let missing = env.run(&["rbx", "cat", &p, "ServerScriptService.Nope"], None).await;
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).contains("children there: Main"), "{}", text(&missing.stderr));

    let extract = env.run(&["rbx", "extract", &p, "src"], None).await;
    assert!(extract.status.success());
    let extracted = env.project.path().join("src/ServerScriptService/Main.server.luau");
    assert_eq!(std::fs::read_to_string(&extracted).unwrap(), "print('new')\nreturn nil\n");

    std::fs::write(env.project.path().join("src/bad.luau"), "local x = \n").unwrap();
    let check = env.run(&["luau", "check", "src"], None).await;
    assert_eq!(check.status.code(), Some(1));
    let report = text(&check.stdout);
    assert!(report.contains("bad.luau:") && report.contains("2 files checked, 1 syntax error(s)"), "{report}");
}

// ---- more of the command line ------------------------------------------------------------------------------------ //

fn session_ids(home: &Path) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(home.join("sessions"))
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    ids.sort();
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn message_commands_expand_in_headless_runs() {
    let api = fake("/responses", vec![responses_reply("ok"), responses_reply("ok")]).await;
    let env = Env::new();
    std::fs::create_dir_all(env.home.path().join("commands")).unwrap();
    std::fs::write(
        env.home.path().join("commands/fix-issue.md"),
        "---\ndescription: fix an issue\n---\nFix issue #$ARGUMENTS in the Roblox project.\n",
    )
    .unwrap();
    let args = ["-p", "/fix-issue 42", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY"];
    let out = env.run(&args, Some("k")).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let task = api.bodies()[0]["input"][0]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(task.trim_end().ends_with("Fix issue #42 in the Roblox project."), "{task}");
    let review = env
        .run(
            &["-p", "/review focus on the spawner", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY"],
            Some("k"),
        )
        .await;
    assert!(review.status.success());
    let task = api.bodies()[1]["input"][0]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(
        task.contains("Review my uncommitted changes") && task.trim_end().ends_with("focus on the spawner"),
        "{task}"
    );
    let own = env.run(&["-p", "/model gpt-x", "--api-key-env", "ROHAND_TEST_KEY"], Some("k")).await;
    assert_eq!(own.status.code(), Some(2));
    assert!(text(&own.stderr).contains("interactive session only"));
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_export_fork_trace_and_rm() {
    let api = fake(
        "/responses",
        vec![
            responses_call("call_1", "echo exported", None),
            responses_reply("First done."),
            responses_reply("Fork done."),
        ],
    )
    .await;
    let env = Env::new();
    let base = ["--api-base", api.base.as_str(), "--api-key-env", "ROHAND_TEST_KEY"];
    let out = env.run(&[&["-p", "Export me"][..], &base].concat(), Some("k")).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let ids = session_ids(env.home.path());
    assert_eq!(ids.len(), 1);
    let id = ids[0].clone();
    let short = &id[..id.len() - 2];

    let md = env.run(&["sessions", "export", short], None).await;
    let md = text(&md.stdout);
    assert!(
        md.contains("**You**\n\nExport me")
            && md.contains("$ echo exported\nexported\n[exit 0,")
            && md.contains("First done."),
        "{md}"
    );
    let page = env.project.path().join("page.html");
    let out = env.run(&["sessions", "export", short, "-o", page.to_str().unwrap()], None).await;
    assert!(out.status.success());
    assert!(std::fs::read_to_string(&page).unwrap().starts_with("<!doctype html>"));

    let table = env.run(&["trace"], None).await;
    assert!(text(&table.stdout).contains("2 requests (0 failed)"), "{}", text(&table.stdout));
    let verify = env.run(&["trace", short, "--verify"], None).await;
    assert!(text(&verify.stdout).contains("2 of 2 requests rebuild exactly as sent"), "{}", text(&verify.stdout));
    let request = env.run(&["trace", short, "--request", "1"], None).await;
    let body: Value = serde_json::from_str(&text(&request.stdout)).unwrap();
    assert_eq!(body["input"][0]["content"][0]["type"], "input_text");

    let before = std::fs::read_to_string(env.home.path().join("sessions").join(&id).join("transcript.json")).unwrap();
    let fork = env.run(&[&["-c", "--fork", "-p", "And in a copy"][..], &base].concat(), Some("k")).await;
    assert!(fork.status.success(), "{}", text(&fork.stderr));
    assert_eq!(session_ids(env.home.path()).len(), 2);
    let after = std::fs::read_to_string(env.home.path().join("sessions").join(&id).join("transcript.json")).unwrap();
    assert_eq!(before, after, "the original session stays as it was");

    let rm = env.run(&["sessions", "rm", short, "-y"], None).await;
    assert!(rm.status.success(), "{}", text(&rm.stderr));
    assert!(!env.home.path().join("sessions").join(&id).exists());
    assert!(!env.home.path().join("trace").join(&id).exists(), "its trace goes with it");
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_from_settings_refuse_commands_and_hear_about_turns() {
    let api =
        fake("/responses", vec![responses_call("call_1", "rm -rf build", None), responses_reply("Left it.")]).await;
    let env = Env::new();
    let turn_file = env.home.path().join("turn.json");
    let settings = json!({"hooks": {
        "pre_bash": [{"command": "grep -q 'rm -rf' && { echo 'no recursive deletes here' >&2; exit 1; }; exit 0", "timeout_s": 10}],
        "post_turn": format!("cat > {}", turn_file.display()),
    }});
    std::fs::write(env.home.path().join("config.json"), settings.to_string()).unwrap();
    let out = env
        .run(&["-p", "Clean the build", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY"], Some("k"))
        .await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let second = api.bodies()[1]["input"].as_array().unwrap().clone();
    let result = second.iter().find(|i| i["type"] == "function_call_output").unwrap();
    assert_eq!(result["output"], "bash: blocked by hook: no recursive deletes here");
    let event: Value = serde_json::from_str(&std::fs::read_to_string(&turn_file).unwrap()).unwrap();
    assert_eq!((event["event"].as_str(), event["status"].as_str()), (Some("post_turn"), Some("done")));
}

#[tokio::test(flavor = "multi_thread")]
async fn gc_removes_what_nothing_uses() {
    let env = Env::new();
    let ghost = env.home.path().join("trace/ghost-session");
    std::fs::create_dir_all(&ghost).unwrap();
    std::fs::write(ghost.join("requests.jsonl"), "{}\n").unwrap();
    let dry = env.run(&["gc", "--dry-run"], None).await;
    assert!(text(&dry.stdout).contains("would remove trace/ghost-session"), "{}", text(&dry.stdout));
    assert!(ghost.exists());
    let real = env.run(&["gc"], None).await;
    assert!(text(&real.stdout).contains("removed trace/ghost-session"));
    assert!(!ghost.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn models_and_check_against_a_service() {
    let models = json!({"data": [{"id": "gpt-6.1-sol"}, {"id": "gpt-6-luna"}]});
    let api = common::fake_with_get(
        "/models",
        models,
        "/responses",
        vec![
            responses_call("call_1", "echo rohand-check && cat check_token.txt", None),
            responses_reply("rohand-check ok"),
        ],
    )
    .await;
    let env = Env::new();
    let base = ["--api-base", api.base.as_str(), "--api-key-env", "ROHAND_TEST_KEY"];
    let listed = env.run(&[&["models"][..], &base].concat(), Some("k")).await;
    assert!(listed.status.success(), "{}", text(&listed.stderr));
    assert_eq!(text(&listed.stdout), "gpt-6.1-sol\ngpt-6-luna\n");
    let check = env.run(&[&["check", "-m", "gpt-6.1-sol"][..], &base].concat(), Some("k")).await;
    let report = text(&check.stdout);
    assert!(check.status.success(), "{report}\n{}", text(&check.stderr));
    assert!(
        report.contains("2 models listed") && report.contains("function tool call (bash) accepted and executed"),
        "{report}"
    );
    assert_eq!(api.bodies()[0]["reasoning"]["effort"], "low", "a check runs at low effort");
}

#[tokio::test(flavor = "multi_thread")]
async fn login_presets_save_the_service_and_a_private_key() {
    let env = Env::new();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_rohand"));
    cmd.args(["login", "openrouter"])
        .env("ROHAND_HOME", env.home.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    use tokio::io::AsyncWriteExt;
    child.stdin.take().unwrap().write_all(b"sk-or-test-123\n").await.unwrap();
    let out = child.wait_with_output().await.unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let settings: Value =
        serde_json::from_str(&std::fs::read_to_string(env.home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(settings["provider"], "openai-chat");
    assert_eq!(settings["api_base"], "https://openrouter.ai/api/v1");
    assert_eq!(settings["api_key_env"], "OPENROUTER_API_KEY");
    let auth_path = env.home.path().join("auth.json");
    let auth: Value = serde_json::from_str(&std::fs::read_to_string(&auth_path).unwrap()).unwrap();
    assert_eq!(auth["api_keys"]["OPENROUTER_API_KEY"], "sk-or-test-123");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&auth_path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let status = env.run(&["status"], None).await;
    assert!(text(&status.stdout).contains("OPENROUTER_API_KEY: sk-…-123 (saved)"), "{}", text(&status.stdout));
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_servers_over_stdio_are_reached_from_commands() {
    if rohand::util::which("python3").is_none() {
        eprintln!("skipped: python3 is not on PATH");
        return;
    }
    let env = Env::new();
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_mcp.py");
    let added = env.run(&["mcp", "add", "files", "--", "python3", fixture], None).await;
    assert!(added.status.success(), "{}", text(&added.stderr));
    assert!(text(&env.run(&["mcp", "list"], None).await.stdout).starts_with("files  python3 "));
    let tools = env.run(&["mcp", "tools", "files"], None).await;
    assert_eq!(text(&tools.stdout), "echo  Echo text back\nfail  Always fails\n", "{}", text(&tools.stderr));
    let schema = env.run(&["mcp", "tools", "files", "echo"], None).await;
    assert!(text(&schema.stdout).contains("Input schema:") && text(&schema.stdout).contains("\"required\""));
    let call = env.run(&["mcp", "call", "files", "echo", "{\"text\": \"hello from Studio\"}"], None).await;
    assert_eq!(text(&call.stdout), "hello from Studio\n");
    let failed = env.run(&["mcp", "call", "files", "fail"], None).await;
    assert_eq!(failed.status.code(), Some(1));
    let bad = env.run(&["mcp", "call", "files", "echo", "not json"], None).await;
    assert_eq!(bad.status.code(), Some(2));
    let missing = env.run(&["mcp", "tools", "nope"], None).await;
    assert!(text(&missing.stderr).contains("there are: files"));

    let api = fake("/responses", vec![responses_reply("ok")]).await;
    let out = env.run(&["-p", "Hi", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY"], Some("k")).await;
    assert!(out.status.success());
    let task = api.bodies()[0]["input"][0]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(
        task.contains("<mcp_servers>") && task.contains("- files") && task.contains(" mcp call <server> <tool>"),
        "{task}"
    );
    assert!(env.run(&["mcp", "remove", "files"], None).await.status.success());
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_servers_over_http_get_their_headers_and_session() {
    use axum::http::HeaderMap;
    type Seen = Vec<(String, Option<String>, Option<String>)>;
    let seen: std::sync::Arc<std::sync::Mutex<Seen>> = Default::default();
    let log = seen.clone();
    let app = axum::Router::new().route(
        "/mcp",
        axum::routing::post(move |headers: HeaderMap, body: String| {
            let log = log.clone();
            async move {
                use axum::response::IntoResponse;
                let m: Value = serde_json::from_str(&body).unwrap();
                let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
                log.lock().unwrap().push((m["method"].as_str().unwrap_or("").to_string(), h("authorization"), h("mcp-session-id")));
                match m["method"].as_str() {
                    Some("initialize") => (
                        [("content-type", "application/json"), ("mcp-session-id", "sess-7")],
                        json!({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": "2025-06-18"}}).to_string(),
                    )
                        .into_response(),
                    Some("tools/list") => (
                        [("content-type", "text/event-stream")],
                        format!("event: message\ndata: {}\n\n", json!({"jsonrpc": "2.0", "id": m["id"], "result": {"tools": [{"name": "spawn_part", "description": "Spawn a part"}]}})),
                    )
                        .into_response(),
                    _ => axum::http::StatusCode::ACCEPTED.into_response(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let env = Env::new();
    let url = format!("http://{addr}/mcp");
    assert!(
        env.run(&["mcp", "add", "web", "--url", &url, "--header", "Authorization=Bearer ${MCP_TEST_TOKEN}"], None)
            .await
            .status
            .success()
    );
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_rohand"));
    cmd.args(["mcp", "tools", "web"]).env("ROHAND_HOME", env.home.path()).env("MCP_TEST_TOKEN", "abc");
    let out = cmd.output().await.unwrap();
    assert_eq!(text(&out.stdout), "spawn_part  Spawn a part\n", "{}", text(&out.stderr));
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen[0], ("initialize".into(), Some("Bearer abc".into()), None));
    assert!(
        seen.iter()
            .skip(1)
            .all(|(_, auth, sid)| auth.as_deref() == Some("Bearer abc") && sid.as_deref() == Some("sess-7")),
        "{seen:?}"
    );
}

// ---- gateways, login --key-env, update, headless output ---------------------------------------------------------- //

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_sends_each_model_to_its_api_and_pins_the_account() {
    let gw = common::fake_routes(vec![
        ("/v1/responses", vec![responses_reply("from responses")]),
        ("/v1/messages", vec![common::anthropic_text("from messages")]),
    ])
    .await;
    let env = Env::new();
    let settings = json!({"gateway": {"api_base": format!("{}/v1", gw.base), "api_key_env": "ROHAND_TEST_KEY",
                                      "accounts": {"gw-": "team-a"}}});
    std::fs::write(env.home.path().join("config.json"), settings.to_string()).unwrap();

    let claude = env.run(&["-p", "Hi", "-m", "gw-claude-opus-5-5"], Some("gw-secret")).await;
    assert!(claude.status.success(), "{}", text(&claude.stderr));
    assert_eq!(text(&claude.stdout), "from messages\n");
    let messages = &gw.recorded["/v1/messages"];
    assert_eq!(messages.bodies.lock().unwrap()[0]["model"], "gw/claude-opus-5-5@team-a");
    let key = messages.headers.lock().unwrap()[0].get("x-api-key").map(|v| v.to_str().unwrap().to_string());
    assert_eq!(key.as_deref(), Some("gw-secret"));

    let gpt = env.run(&["-p", "Hi", "-m", "gw-gpt-6-astra"], Some("gw-secret")).await;
    assert!(gpt.status.success(), "{}", text(&gpt.stderr));
    assert_eq!(text(&gpt.stdout), "from responses\n");
    let responses = &gw.recorded["/v1/responses"];
    assert_eq!(responses.bodies.lock().unwrap()[0]["model"], "gw/gpt-6-astra@team-a");
    let auth = responses.headers.lock().unwrap()[0].get("authorization").map(|v| v.to_str().unwrap().to_string());
    assert_eq!(auth.as_deref(), Some("Bearer gw-secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_known_models_name_sets_the_effort_it_is_called_at() {
    let chat_reply =
        common::chat_sse(&[json!({"choices": [{"delta": {"content": "from chat"}, "finish_reason": "stop"}]})]);
    let gw = common::fake_routes(vec![
        ("/v1/responses", vec![responses_reply("from responses"), responses_reply("from responses")]),
        ("/v1/messages", vec![common::anthropic_text("from messages")]),
        ("/v1/chat/completions", vec![chat_reply]),
    ])
    .await;
    let env = Env::new();
    let settings = json!({"gateway": {"api_base": format!("{}/v1", gw.base), "api_key_env": "ROHAND_TEST_KEY"},
                          "reasoning_effort": "low"});
    std::fs::write(env.home.path().join("config.json"), settings.to_string()).unwrap();
    let body = |path: &str, i: usize| gw.recorded[path].bodies.lock().unwrap()[i].clone();

    let claude = env.run(&["-p", "Hi", "-m", "claude-opus-5-5-max"], Some("k")).await;
    assert!(claude.status.success(), "{}", text(&claude.stderr));
    assert_eq!(body("/v1/messages", 0)["model"], "claude-opus-5-5-max", "the name is sent as it is");
    assert_eq!(body("/v1/messages", 0)["output_config"]["effort"], "max");

    let gpt = env.run(&["-p", "Hi", "-m", "gpt-5.5-extra-high", "--effort", "none"], Some("k")).await;
    assert!(gpt.status.success(), "{}", text(&gpt.stderr));
    assert_eq!(body("/v1/responses", 0)["model"], "gpt-5.5-extra-high");
    assert_eq!(body("/v1/responses", 0)["reasoning"]["effort"], "xhigh", "the name's level, as the API spells it");

    let gemini = env.run(&["-p", "Hi", "-m", "gemini-4-neon-medium"], Some("k")).await;
    assert!(gemini.status.success(), "{}", text(&gemini.stderr));
    assert_eq!(text(&gemini.stdout), "from chat\n");
    assert_eq!(body("/v1/chat/completions", 0)["reasoning_effort"], "medium");

    let composer = env.run(&["-p", "Hi", "-m", "composer-2.5-fast"], Some("k")).await;
    assert!(composer.status.success(), "{}", text(&composer.stderr));
    assert_eq!(body("/v1/responses", 1)["reasoning"]["effort"], "low", "a name without a level keeps the setting");
}

#[tokio::test(flavor = "multi_thread")]
async fn login_key_env_saves_a_key_and_leaves_the_default_alone() {
    let env = Env::new();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_rohand"));
    cmd.args(["login", "--key-env", "GATEWAY_API_KEY"])
        .env("ROHAND_HOME", env.home.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    use tokio::io::AsyncWriteExt;
    child.stdin.take().unwrap().write_all(b"gw-key-1\n").await.unwrap();
    let out = child.wait_with_output().await.unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let auth: Value =
        serde_json::from_str(&std::fs::read_to_string(env.home.path().join("auth.json")).unwrap()).unwrap();
    assert_eq!(auth["api_keys"]["GATEWAY_API_KEY"], "gw-key-1");
    assert!(!env.home.path().join("config.json").exists(), "the default provider is not changed");
}

#[tokio::test(flavor = "multi_thread")]
async fn update_says_how_a_source_build_is_updated() {
    let env = Env::new();
    let out = env.run(&["update", "--dry-run"], None).await;
    assert!(out.status.success());
    assert!(text(&out.stdout).contains("source checkout"), "{}", text(&out.stdout));
}

#[tokio::test(flavor = "multi_thread")]
async fn headless_errors_go_to_stderr_and_stdout_stays_empty() {
    let api =
        fake("/responses", vec![common::error(401, json!({"error": {"message": "Incorrect API key provided."}}))])
            .await;
    let env = Env::new();
    let out = env.run(&["-p", "Hi", "--api-base", &api.base, "--api-key-env", "ROHAND_TEST_KEY"], Some("bad")).await;
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).is_empty(), "stdout is for answers only: {:?}", text(&out.stdout));
    assert!(text(&out.stderr).contains("HTTP 401") && text(&out.stderr).contains("rohand login"));
    let resume = env.run(&["-p", "Hi", "--resume"], Some("k")).await;
    assert_eq!(resume.status.code(), Some(2));
    assert!(text(&resume.stderr).contains("--resume ID"));
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_that_are_not_json_stop_rohand_and_are_never_written_over() {
    let env = Env::new();
    let fresh = env.run(&["mcp"], None).await;
    assert!(fresh.status.success() && text(&fresh.stdout).contains("No MCP servers"), "{}", text(&fresh.stdout));

    let broken = "{\n  \"model\": \"gpt-6.1-sol\",,\n}\n";
    let path = env.home.path().join("config.json");
    std::fs::write(&path, broken).unwrap();
    for args in [&["-p", "Hi"][..], &["mcp", "add", "x", "--", "true"], &["login", "--key-env", "K"], &["sessions"]] {
        let out = env.run(args, Some("k")).await;
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out.stderr));
        let err = text(&out.stderr);
        assert!(err.contains("is not valid JSON") && err.contains("line 2"), "{args:?}: {err}");
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);

    std::fs::write(env.project.path().join("ok.luau"), "local x = 1\nreturn x\n").unwrap();
    let luau = env.run(&["luau", "check", "ok.luau"], None).await;
    assert!(luau.status.success(), "the Roblox file commands do not read settings: {}", text(&luau.stderr));
}
