//! The `rohand` binary itself: headless runs, continuing a session, JSON events, and the Roblox subcommands.

mod common;

use std::path::Path;
use std::process::Output;

use common::{fake, responses_call, responses_reply};
use rbx_dom_weak::{InstanceBuilder, WeakDom};
use serde_json::Value;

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
