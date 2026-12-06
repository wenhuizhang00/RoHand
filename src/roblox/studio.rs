//! The Roblox Studio bridge.
//!
//! Studio only runs Luau, so a small companion plugin (`plugin.luau`, built into an .rbxm by `rohand studio install`)
//! long-polls this bridge on 127.0.0.1 for code to run and posts back what it printed and returned. The model reaches
//! it with `rohand studio run` from bash; the bridge itself is started on demand as a detached background process and
//! exits on its own once nothing has used it for a while.
//!
//! Security: the bridge listens on 127.0.0.1 only and answers only requests whose Host header names it (against DNS
//! rebinding). Running code needs the token in `~/.rohand/studio/token` (owner-only); the plugin's endpoints need a
//! custom header, which a web page cannot send to another origin without a preflight the bridge never grants.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rbx_dom_weak::{InstanceBuilder, WeakDom};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{VERSION, util};

pub const PLUGIN_SOURCE: &str = include_str!("plugin.luau");
pub const PLUGIN_FILE: &str = "RoHand.rbxm";
const NAME: &str = "rohand-studio-bridge";
const TOKEN_HEADER: &str = "x-rohand-token";
const PLUGIN_HEADER: &str = "x-rohand-plugin";
/// How long a plugin's poll is held open when there is nothing to run.
const POLL_HOLD: Duration = Duration::from_secs(10);
/// A plugin seen this recently (or running a job) counts as connected.
const FRESH: Duration = Duration::from_secs(25);
const CONTEXTS: [&str; 3] = ["edit", "server", "client"];

fn studio_dir() -> PathBuf {
    util::home().join("studio")
}

/// The bridge's token: created once, owner-only.
pub fn load_or_create_token() -> anyhow::Result<String> {
    let path = studio_dir().join("token");
    if let Ok(t) = fs::read_to_string(&path)
        && !t.trim().is_empty()
    {
        return Ok(t.trim().to_string());
    }
    fs::create_dir_all(studio_dir())?;
    let token = uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string();
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(&path) {
        Ok(mut f) => {
            f.write_all(token.as_bytes())?;
            Ok(token)
        }
        // Another process created it first: use theirs.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(fs::read_to_string(&path)?.trim().to_string()),
        Err(e) => Err(e.into()),
    }
}

// ---- server ----------------------------------------------------------------------------------------------------- //

struct Job {
    id: String,
    code: String,
    context: String,
    place: Option<String>,
    timeout_s: u64,
    picked_by: Option<String>,
}

struct Poller {
    context: String,
    place: String,
    place_id: String,
    studio: String,
    plugin: String,
    last_seen: Instant,
    busy: bool,
}

struct BridgeState {
    jobs: Vec<Job>,
    results: HashMap<String, Value>,
    pollers: HashMap<String, Poller>,
    last_activity: Instant,
}

struct Bridge {
    state: Mutex<BridgeState>,
    notify: Notify,
    token: String,
    port: u16,
    shutdown: CancellationToken,
}

impl Bridge {
    fn host_ok(&self, headers: &HeaderMap) -> bool {
        let host = headers.get("host").and_then(|h| h.to_str().ok()).unwrap_or("");
        let p = self.port;
        [format!("127.0.0.1:{p}"), format!("localhost:{p}"), format!("[::1]:{p}")].iter().any(|h| h == host)
    }

    fn token_ok(&self, headers: &HeaderMap) -> bool {
        headers.get(TOKEN_HEADER).and_then(|h| h.to_str().ok()).is_some_and(|t| t == self.token)
    }

    fn connected(&self, st: &BridgeState) -> Vec<Value> {
        let mut rows: Vec<Value> = st
            .pollers
            .values()
            .filter(|p| p.busy || p.last_seen.elapsed() < FRESH)
            .map(|p| {
                json!({"context": p.context, "place": p.place, "placeId": p.place_id, "studio": p.studio,
                       "plugin": p.plugin, "busy": p.busy, "seen_s_ago": p.last_seen.elapsed().as_secs()})
            })
            .collect();
        rows.sort_by_key(|r| {
            (r["place"].as_str().unwrap_or("").to_string(), r["context"].as_str().unwrap_or("").to_string())
        });
        rows
    }
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"ok": false, "error": message.into()}))).into_response()
}

async fn root(State(b): State<Arc<Bridge>>, headers: HeaderMap) -> Response {
    if !b.host_ok(&headers) {
        return error(StatusCode::FORBIDDEN, "wrong host");
    }
    Json(json!({"name": NAME, "version": VERSION})).into_response()
}

#[derive(Deserialize)]
struct PollQuery {
    session: String,
    context: String,
    #[serde(default)]
    place: String,
    #[serde(default, rename = "placeId")]
    place_id: String,
    #[serde(default)]
    studio: String,
    #[serde(default)]
    plugin: String,
}

async fn poll(State(b): State<Arc<Bridge>>, headers: HeaderMap, Query(q): Query<PollQuery>) -> Response {
    if !b.host_ok(&headers) || headers.get(PLUGIN_HEADER).is_none() {
        return error(StatusCode::FORBIDDEN, "not the RoHand plugin");
    }
    let context = if CONTEXTS.contains(&q.context.as_str()) { q.context.clone() } else { "edit".into() };
    let deadline = tokio::time::Instant::now() + POLL_HOLD;
    loop {
        let notified = b.notify.notified();
        {
            let mut st = b.state.lock().unwrap();
            st.last_activity = Instant::now();
            let poller = st.pollers.entry(q.session.clone()).or_insert_with(|| Poller {
                context: context.clone(),
                place: String::new(),
                place_id: String::new(),
                studio: String::new(),
                plugin: String::new(),
                last_seen: Instant::now(),
                busy: false,
            });
            poller.context = context.clone();
            poller.place = q.place.clone();
            poller.place_id = q.place_id.clone();
            poller.studio = q.studio.clone();
            poller.plugin = q.plugin.clone();
            poller.last_seen = Instant::now();
            poller.busy = false;
            let place = q.place.to_lowercase();
            let pick = st.jobs.iter_mut().find(|j| {
                j.picked_by.is_none()
                    && j.context == context
                    && j.place.as_ref().is_none_or(|want| place.contains(&want.to_lowercase()))
            });
            if let Some(job) = pick {
                job.picked_by = Some(q.session.clone());
                let body = json!({"id": job.id, "code": job.code, "timeout": job.timeout_s});
                if let Some(p) = st.pollers.get_mut(&q.session) {
                    p.busy = true;
                }
                drop(st);
                b.notify.notify_waiters();
                return Json(body).into_response();
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return StatusCode::NO_CONTENT.into_response();
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => {}
            _ = b.shutdown.cancelled() => return StatusCode::NO_CONTENT.into_response(),
        }
    }
}

async fn result(State(b): State<Arc<Bridge>>, headers: HeaderMap, Json(v): Json<Value>) -> Response {
    if !b.host_ok(&headers) || headers.get(PLUGIN_HEADER).is_none() {
        return error(StatusCode::FORBIDDEN, "not the RoHand plugin");
    }
    let id = v["id"].as_str().unwrap_or("").to_string();
    {
        let mut st = b.state.lock().unwrap();
        st.last_activity = Instant::now();
        let picked_by = st.jobs.iter().find(|j| j.id == id).and_then(|j| j.picked_by.clone());
        let Some(session) = picked_by else {
            return error(StatusCode::NOT_FOUND, "no such job (it may have timed out)");
        };
        if let Some(p) = st.pollers.get_mut(&session) {
            p.busy = false;
            p.last_seen = Instant::now();
        }
        st.results.insert(id, v);
    }
    b.notify.notify_waiters();
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
struct RunRequest {
    code: String,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    timeout_s: Option<u64>,
    #[serde(default)]
    connect_wait_s: Option<u64>,
}

fn not_connected_message(rows: &[Value], context: &str) -> String {
    if rows.is_empty() {
        return "Roblox Studio is not connected. Open Studio with the RoHand plugin installed (`rohand studio install`, \
                then restart Studio), make sure its toolbar button is on, and allow its HTTP requests to localhost when \
                Studio asks."
            .into();
    }
    let have: Vec<String> = rows
        .iter()
        .map(|r| format!("{} ({})", r["place"].as_str().unwrap_or("?"), r["context"].as_str().unwrap_or("?")))
        .collect();
    if !rows.iter().any(|r| r["context"] == context) {
        let hint = if context == "edit" {
            ""
        } else {
            " Start a playtest in Studio (F5, or F8 for the server only) to run code there."
        };
        return format!(
            "No Studio session is connected in the {context} context; connected: {}.{hint}",
            have.join(", ")
        );
    }
    format!(
        "Studio did not pick up the code in time (connected: {}); it may be busy running earlier code.",
        have.join(", ")
    )
}

async fn run(State(b): State<Arc<Bridge>>, headers: HeaderMap, Json(req): Json<RunRequest>) -> Response {
    if !b.host_ok(&headers) {
        return error(StatusCode::FORBIDDEN, "wrong host");
    }
    if !b.token_ok(&headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    let context = req.context.unwrap_or_else(|| "edit".into());
    if !CONTEXTS.contains(&context.as_str()) {
        return error(StatusCode::BAD_REQUEST, format!("context must be one of {}", CONTEXTS.join(", ")));
    }
    let timeout_s = req.timeout_s.unwrap_or(30).clamp(1, 3600);
    let connect_wait = Duration::from_secs(req.connect_wait_s.unwrap_or(10).min(600));
    let id = uuid::Uuid::new_v4().simple().to_string();
    {
        let mut st = b.state.lock().unwrap();
        st.last_activity = Instant::now();
        st.jobs.push(Job {
            id: id.clone(),
            code: req.code,
            context: context.clone(),
            place: req.place,
            timeout_s,
            picked_by: None,
        });
    }
    b.notify.notify_waiters();
    let remove = |b: &Bridge, id: &str| {
        let mut st = b.state.lock().unwrap();
        st.jobs.retain(|j| j.id != id);
        st.results.remove(id)
    };
    let pick_deadline = tokio::time::Instant::now() + connect_wait;
    let mut result_deadline: Option<tokio::time::Instant> = None;
    loop {
        let notified = b.notify.notified();
        {
            let mut st = b.state.lock().unwrap();
            if let Some(r) = st.results.remove(&id) {
                st.jobs.retain(|j| j.id != id);
                return Json(r).into_response();
            }
            let picked = st.jobs.iter().any(|j| j.id == id && j.picked_by.is_some());
            if picked && result_deadline.is_none() {
                result_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(timeout_s + 5));
            }
            let now = tokio::time::Instant::now();
            if !picked && now >= pick_deadline {
                let rows = b.connected(&st);
                drop(st);
                remove(&b, &id);
                return error(StatusCode::SERVICE_UNAVAILABLE, not_connected_message(&rows, &context));
            }
            if result_deadline.is_some_and(|d| now >= d) {
                drop(st);
                remove(&b, &id);
                return error(
                    StatusCode::GATEWAY_TIMEOUT,
                    format!(
                        "Studio took the code but did not answer within {}s; it may still be running there",
                        timeout_s + 5
                    ),
                );
            }
        }
        let until = result_deadline.unwrap_or(pick_deadline);
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(until) => {}
            _ = b.shutdown.cancelled() => {
                remove(&b, &id);
                return error(StatusCode::SERVICE_UNAVAILABLE, "the bridge is shutting down");
            }
        }
    }
}

async fn status(State(b): State<Arc<Bridge>>, headers: HeaderMap) -> Response {
    if !b.host_ok(&headers) {
        return error(StatusCode::FORBIDDEN, "wrong host");
    }
    if !b.token_ok(&headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    let st = b.state.lock().unwrap();
    Json(json!({"name": NAME, "version": VERSION, "port": b.port, "studios": b.connected(&st), "queued": st.jobs.iter().filter(|j| j.picked_by.is_none()).count()}))
        .into_response()
}

async fn shutdown(State(b): State<Arc<Bridge>>, headers: HeaderMap) -> Response {
    if !b.host_ok(&headers) || !b.token_ok(&headers) {
        return error(StatusCode::FORBIDDEN, "not allowed");
    }
    b.shutdown.cancel();
    Json(json!({"ok": true})).into_response()
}

/// Serve the bridge on *listener* until shut down, or until nothing has used it for *idle_exit*.
pub async fn serve_on(
    listener: tokio::net::TcpListener,
    token: String,
    idle_exit: Option<Duration>,
) -> anyhow::Result<()> {
    let port = listener.local_addr()?.port();
    let bridge = Arc::new(Bridge {
        state: Mutex::new(BridgeState {
            jobs: Vec::new(),
            results: HashMap::new(),
            pollers: HashMap::new(),
            last_activity: Instant::now(),
        }),
        notify: Notify::new(),
        token,
        port,
        shutdown: CancellationToken::new(),
    });
    if let Some(idle) = idle_exit {
        let b = bridge.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                    _ = b.shutdown.cancelled() => return,
                }
                let idle_for = b.state.lock().unwrap().last_activity.elapsed();
                if idle_for >= idle {
                    b.shutdown.cancel();
                    return;
                }
            }
        });
    }
    let app = Router::new()
        .route("/", get(root))
        .route("/plugin/poll", get(poll))
        .route("/plugin/result", post(result))
        .route("/run", post(run))
        .route("/status", get(status))
        .route("/shutdown", post(shutdown))
        .with_state(bridge.clone());
    let stop = bridge.shutdown.clone();
    axum::serve(listener, app).with_graceful_shutdown(async move { stop.cancelled().await }).await?;
    Ok(())
}

pub async fn serve(port: u16, idle_exit: Option<Duration>) -> anyhow::Result<()> {
    let token = load_or_create_token()?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("could not listen on 127.0.0.1:{port} (another bridge may be running)"))?;
    eprintln!("rohand studio bridge {VERSION} listening on 127.0.0.1:{port}");
    serve_on(listener, token, idle_exit).await
}

// ---- client ----------------------------------------------------------------------------------------------------- //

pub struct Client {
    port: u16,
    token: String,
    http: reqwest::Client,
}

impl Client {
    pub fn new(port: u16) -> anyhow::Result<Client> {
        Client::with_token(port, load_or_create_token()?)
    }

    pub fn with_token(port: u16, token: String) -> anyhow::Result<Client> {
        let http = reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(2)).build()?;
        Ok(Client { port, token, http })
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub async fn is_up(&self) -> bool {
        let resp = self.http.get(self.url("/")).timeout(Duration::from_secs(2)).send().await;
        match resp {
            Ok(r) => r.json::<Value>().await.map(|v| v["name"] == NAME).unwrap_or(false),
            Err(_) => false,
        }
    }

    /// Start the bridge in the background when nothing answers on its port.
    pub async fn ensure(&self) -> anyhow::Result<()> {
        if self.is_up().await {
            return Ok(());
        }
        spawn_daemon(self.port)?;
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if self.is_up().await {
                return Ok(());
            }
        }
        bail!(
            "the Studio bridge did not start on 127.0.0.1:{}; see {}",
            self.port,
            studio_dir().join("bridge.log").display()
        )
    }

    pub async fn run(
        &self,
        code: &str,
        context: &str,
        place: Option<&str>,
        timeout_s: u64,
        connect_wait_s: u64,
    ) -> anyhow::Result<Value> {
        let body = json!({"code": code, "context": context, "place": place, "timeout_s": timeout_s, "connect_wait_s": connect_wait_s});
        let resp = self
            .http
            .post(self.url("/run"))
            .header(TOKEN_HEADER, &self.token)
            .json(&body)
            .timeout(Duration::from_secs(connect_wait_s + timeout_s + 30))
            .send()
            .await
            .context("could not reach the Studio bridge")?;
        let v: Value = resp.json().await.context("the Studio bridge sent an unreadable reply")?;
        Ok(v)
    }

    pub async fn status(&self) -> anyhow::Result<Value> {
        let resp = self
            .http
            .get(self.url("/status"))
            .header(TOKEN_HEADER, &self.token)
            .timeout(Duration::from_secs(3))
            .send()
            .await?;
        Ok(resp.json().await?)
    }

    pub async fn shutdown(&self) -> anyhow::Result<()> {
        self.http
            .post(self.url("/shutdown"))
            .header(TOKEN_HEADER, &self.token)
            .timeout(Duration::from_secs(3))
            .send()
            .await?;
        Ok(())
    }
}

/// Start `rohand studio serve` detached from this process and its process group, so the timeout or interrupt that
/// ends a bash command does not end the bridge with it.
pub fn spawn_daemon(port: u16) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    fs::create_dir_all(studio_dir())?;
    let log = fs::OpenOptions::new().create(true).append(true).open(studio_dir().join("bridge.log"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["studio", "serve", "--port", &port.to_string(), "--idle-exit-mins", "30"])
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    // Reap it if it exits while this process still runs.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Start the bridge if nothing listens on its port, without waiting for it (a session starting up).
pub fn start_in_background(port: u16) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err() {
        let _ = spawn_daemon(port);
    }
}

/// The bridge's status without an async runtime and within *timeout* (for the first message's context).
pub fn status_blocking(port: u16, timeout: Duration) -> Option<Value> {
    let token = fs::read_to_string(studio_dir().join("token")).ok()?;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let request = format!(
        "GET /status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{TOKEN_HEADER}: {}\r\nConnection: close\r\n\r\n",
        token.trim()
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n")?;
    if !head.starts_with("HTTP/1.1 200") {
        return None;
    }
    let body =
        if head.to_lowercase().contains("transfer-encoding: chunked") { dechunk(body) } else { body.to_string() };
    serde_json::from_str(&body).ok()
}

fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size, after)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else { break };
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].trim_start_matches("\r\n");
    }
    out
}

/// The Studio sessions a status reply lists as connected.
pub fn connected(status: &Value) -> Vec<Value> {
    status["studios"].as_array().cloned().unwrap_or_default()
}

/// Print a run's result the way the model reads it best: what the code printed, what it returned, then any error.
/// Returns the exit status for the command: 0 ran, 1 the Luau code failed, 2 the code did not run.
pub fn print_result(v: &Value) -> i32 {
    let mut out = String::new();
    for line in v["output"].as_array().into_iter().flatten() {
        out.push_str(line.as_str().unwrap_or(""));
        out.push('\n');
    }
    let returns: Vec<&str> = v["returns"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !returns.is_empty() {
        out.push_str(&format!("=> {}\n", returns.join(", ")));
    }
    print!("{out}");
    let _ = std::io::stdout().flush();
    if v["ok"].as_bool() == Some(true) {
        return 0;
    }
    let message = v["error"].as_str().unwrap_or("Studio sent no result");
    if v.get("id").is_some() {
        println!("error: {message}");
        1
    } else {
        eprintln!("rohand studio: {message}");
        2
    }
}

// ---- the plugin ------------------------------------------------------------------------------------------------- //

/// Where Studio loads local plugins from.
pub fn plugins_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        dirs::home_dir().map(|h| h.join("Documents").join("Roblox").join("Plugins"))
    } else if cfg!(windows) {
        dirs::data_local_dir().map(|d| d.join("Roblox").join("Plugins"))
    } else {
        None
    }
}

pub fn plugin_installed() -> bool {
    plugins_dir().is_some_and(|d| d.join(PLUGIN_FILE).is_file())
}

pub fn plugin_source(port: u16) -> String {
    PLUGIN_SOURCE.replace("{{PORT}}", &port.to_string()).replace("{{VERSION}}", VERSION)
}

/// The plugin as a model file: one Script whose Source is the plugin, which Studio runs from its Plugins folder.
pub fn build_plugin(port: u16) -> anyhow::Result<Vec<u8>> {
    let script = InstanceBuilder::new("Script").with_name("RoHand").with_property("Source", plugin_source(port));
    let dom = WeakDom::new(script);
    let mut out = Vec::new();
    rbx_binary::to_writer(&mut out, &dom, &[dom.root_ref()]).map_err(|e| anyhow!("could not build the plugin: {e}"))?;
    Ok(out)
}

pub fn install(dir: Option<PathBuf>, port: u16) -> anyhow::Result<PathBuf> {
    let dir = dir.or_else(plugins_dir).ok_or_else(|| {
        anyhow!(
            "Studio's Plugins folder is not known on this system; pass --dir with the folder Studio loads plugins from"
        )
    })?;
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let path = dir.join(PLUGIN_FILE);
    fs::write(&path, build_plugin(port)?).with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

pub fn uninstall(dir: Option<PathBuf>) -> anyhow::Result<Option<PathBuf>> {
    let Some(dir) = dir.or_else(plugins_dir) else { return Ok(None) };
    let path = dir.join(PLUGIN_FILE);
    if path.is_file() {
        fs::remove_file(&path)?;
        return Ok(Some(path));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_builds_into_a_script() {
        let raw = build_plugin(12345).unwrap();
        let dom = rbx_binary::from_reader(raw.as_slice()).unwrap();
        let script = dom.get_by_ref(dom.root().children()[0]).unwrap();
        assert_eq!(script.class, "Script");
        assert_eq!(script.name, "RoHand");
        let Some(rbx_types::Variant::String(source)) = script.properties.get(&rbx_dom_weak::ustr("Source")) else {
            panic!("no source");
        };
        assert!(source.contains("local PORT = 12345"));
        assert!(!source.contains("{{"));
    }

    #[test]
    fn the_built_plugin_is_valid_luau() {
        let errors = crate::roblox::luau::check_source(&plugin_source(44877));
        assert!(errors.is_empty(), "the plugin does not parse: {errors:?}");
    }

    #[test]
    fn dechunks_bodies() {
        assert_eq!(dechunk("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"), "hello world");
    }
}
