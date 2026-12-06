//! The Studio bridge with a scripted plugin in place of Roblox Studio.

use std::time::Duration;

use rohand::roblox::studio::{self, Client};
use serde_json::{Value, json};

const TOKEN: &str = "test-token";

async fn start_bridge() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(studio::serve_on(listener, TOKEN.into(), None));
    port
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// What the plugin does: poll, run (here: answer from a script), post the result.
async fn fake_plugin(port: u16, context: &'static str, place: &'static str, answer: fn(&str) -> Value) {
    let http = http();
    loop {
        let url = format!(
            "http://127.0.0.1:{port}/plugin/poll?session={context}-{place}&context={context}&place={place}&placeId=1&studio=0.700&plugin=test"
        );
        let Ok(resp) = http.get(&url).header("X-RoHand-Plugin", "test").send().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        if resp.status() == 200 {
            let job: Value = resp.json().await.unwrap();
            let mut result = answer(job["code"].as_str().unwrap());
            result["id"] = job["id"].clone();
            http.post(format!("http://127.0.0.1:{port}/plugin/result"))
                .header("X-RoHand-Plugin", "test")
                .json(&result)
                .send()
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn code_runs_through_the_plugin_and_comes_back() {
    let port = start_bridge().await;
    tokio::spawn(fake_plugin(
        port,
        "edit",
        "Obby",
        |code| json!({"ok": true, "output": [format!("ran: {code}")], "returns": ["42"], "context": "edit"}),
    ));
    let client = Client::with_token(port, TOKEN.into()).unwrap();
    assert!(client.is_up().await);
    let result = client.run("return 6 * 7", "edit", None, 5, 5).await.unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(result["output"][0], "ran: return 6 * 7");
    assert_eq!(result["returns"][0], "42");
    assert_eq!(studio::print_result(&result), 0);

    let status = client.status().await.unwrap();
    let rows = studio::connected(&status);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["place"], "Obby");
}

#[tokio::test]
async fn luau_errors_are_exit_status_one() {
    let port = start_bridge().await;
    tokio::spawn(fake_plugin(
        port,
        "edit",
        "Obby",
        |_| json!({"ok": false, "output": [], "returns": [], "error": "rohand:1: attempt to index nil"}),
    ));
    let client = Client::with_token(port, TOKEN.into()).unwrap();
    let result = client.run("return nil.x", "edit", None, 5, 5).await.unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(studio::print_result(&result), 1);
}

#[tokio::test]
async fn jobs_go_to_the_context_and_place_asked_for() {
    let port = start_bridge().await;
    tokio::spawn(fake_plugin(port, "edit", "Obby", |_| json!({"ok": true, "output": ["edit"], "returns": []})));
    tokio::spawn(fake_plugin(port, "server", "Obby", |_| json!({"ok": true, "output": ["server"], "returns": []})));
    tokio::spawn(fake_plugin(port, "edit", "Racing", |_| json!({"ok": true, "output": ["racing"], "returns": []})));
    let client = Client::with_token(port, TOKEN.into()).unwrap();
    let r = client.run("x", "server", None, 5, 5).await.unwrap();
    assert_eq!(r["output"][0], "server");
    let r = client.run("x", "edit", Some("racing"), 5, 5).await.unwrap();
    assert_eq!(r["output"][0], "racing");
}

#[tokio::test]
async fn without_studio_the_answer_says_how_to_connect() {
    let port = start_bridge().await;
    let client = Client::with_token(port, TOKEN.into()).unwrap();
    let result = client.run("print(1)", "edit", None, 5, 1).await.unwrap();
    assert_eq!(result["ok"], false);
    assert!(result["error"].as_str().unwrap().contains("rohand studio install"), "{result}");
    assert!(result.get("id").is_none());
    assert_eq!(studio::print_result(&result), 2);
}

#[tokio::test]
async fn a_playtest_context_that_is_not_running_is_named() {
    let port = start_bridge().await;
    tokio::spawn(fake_plugin(port, "edit", "Obby", |_| json!({"ok": true, "output": [], "returns": []})));
    let client = Client::with_token(port, TOKEN.into()).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let result = client.run("print(1)", "server", None, 5, 1).await.unwrap();
    let message = result["error"].as_str().unwrap();
    assert!(message.contains("server context") && message.contains("playtest"), "{message}");
}

#[tokio::test]
async fn running_code_needs_the_token_and_the_right_host() {
    let port = start_bridge().await;
    let http = http();
    let url = format!("http://127.0.0.1:{port}/run");
    let no_token = http.post(&url).json(&json!({"code": "print(1)"})).send().await.unwrap();
    assert_eq!(no_token.status(), 401);
    let wrong_host = http
        .post(&url)
        .header("host", "evil.example:80")
        .header("x-rohand-token", TOKEN)
        .json(&json!({"code": "print(1)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_host.status(), 403);
    let poll_without_header =
        http.get(format!("http://127.0.0.1:{port}/plugin/poll?session=a&context=edit")).send().await.unwrap();
    assert_eq!(poll_without_header.status(), 403);
}

#[test]
fn status_is_readable_without_a_runtime() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let port = rt.block_on(start_bridge());
    // status_blocking reads the token from the RoHand home; without one it reports nothing rather than failing.
    let _ = studio::status_blocking(port, Duration::from_millis(300));
}
