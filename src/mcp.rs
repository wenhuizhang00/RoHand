//! MCP servers, reached from the command line: `rohand mcp tools <server>`, `rohand mcp call <server> <tool>`.
//!
//! RoHand gives the model one tool, bash, and that does not change here. A session whose person has set up MCP servers
//! is told their names and these two commands in its first message; the model lists a server's tools when it wants
//! them and calls one like any other command. No tool schema is in the context until the model asks for it.
//!
//! Servers are named under `mcp_servers` in `~/.rohand/config.json`: `{"command": ..., "args": [...], "env": {...}}`
//! for one started as a process (spoken to over stdin and stdout), or `{"url": ..., "headers": {...}}` for one over
//! streamable HTTP. `${NAME}` in env and headers is read from the environment. A repository cannot add servers. This
//! client asks for tools and nothing else: a server's own requests (sampling, roots, elicitation) are declined.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use base64::Engine as _;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::VERSION;

pub const PROTOCOL: &str = "2025-06-18";
pub const TIMEOUT: Duration = Duration::from_secs(120);

/// `${NAME}` from the environment; a name that is not set becomes nothing.
pub fn expand(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end)
                if after[..end].chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !after[..end].is_empty() =>
            {
                out.push_str(&std::env::var(&after[..end]).unwrap_or_default());
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str("${");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The servers in the person's settings that have a command or a URL.
pub fn servers(settings: &Map<String, Value>) -> BTreeMap<String, Value> {
    settings
        .get("mcp_servers")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(_, v)| {
                    v.get("command").is_some_and(Value::is_string) || v.get("url").is_some_and(Value::is_string)
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default()
}

pub fn describe(spec: &Value) -> String {
    if let Some(url) = spec["url"].as_str() {
        return url.to_string();
    }
    let mut parts = vec![spec["command"].as_str().unwrap_or("").to_string()];
    parts.extend(
        spec["args"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| a.as_str().map(str::to_string).unwrap_or_else(|| a.to_string())),
    );
    parts.join(" ")
}

/// What the first message says about the servers: their names, and how bash reaches them.
pub fn note(names: &[String], command: &str) -> String {
    let rows: Vec<String> = names.iter().map(|n| format!("- {n}")).collect();
    format!(
        "<mcp_servers>\nMCP servers the person has set up, reached from bash: `{command} tools <server>` lists a \
         server's tools, `{command} tools <server> <tool>` shows one with its input schema, and `{command} call \
         <server> <tool> '<JSON arguments>'` calls it.\n{}\n</mcp_servers>",
        rows.join("\n")
    )
}

// ---- transports ------------------------------------------------------------------------------------------------- //

struct Stdio {
    child: tokio::process::Child,
    stdin: Option<tokio::process::ChildStdin>,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    errors: Arc<Mutex<VecDeque<String>>>,
}

impl Stdio {
    fn start(spec: &Value) -> anyhow::Result<Stdio> {
        let command = spec["command"].as_str().unwrap_or("");
        let args: Vec<String> = spec["args"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| a.as_str().map(str::to_string).unwrap_or_else(|| a.to_string()))
            .collect();
        let mut cmd = tokio::process::Command::new(command);
        cmd.args(&args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in spec["env"].as_object().into_iter().flatten() {
            cmd.env(k, expand(v.as_str().unwrap_or("")));
        }
        if let Some(dir) = spec["cwd"].as_str() {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn().map_err(|e| anyhow!("could not start `{} {}` ({e})", command, args.join(" ")))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let stderr = child.stderr.take();
        let errors = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(err) = stderr {
            let errors = errors.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut e = errors.lock().unwrap();
                    if e.len() >= 40 {
                        e.pop_front();
                    }
                    e.push_back(line);
                }
            });
        }
        Ok(Stdio { child, stdin, lines: BufReader::new(stdout).lines(), errors })
    }

    fn said(&self) -> String {
        let tail = self.errors.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n");
        let tail = tail.trim();
        if tail.is_empty() {
            String::new()
        } else {
            let n = tail.chars().count();
            format!("; it said:\n{}", tail.chars().skip(n.saturating_sub(2000)).collect::<String>())
        }
    }

    async fn send(&mut self, message: &Value) -> anyhow::Result<()> {
        let Some(stdin) = self.stdin.as_mut() else { bail!("the server stopped{}", self.said()) };
        let line = format!("{message}\n");
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            bail!("the server stopped{}", self.said());
        }
        Ok(())
    }

    async fn receive(&mut self, timeout: Duration) -> anyhow::Result<Value> {
        loop {
            let next = tokio::time::timeout(timeout, self.lines.next_line()).await;
            match next {
                Err(_) => bail!("no answer from the server in {} seconds{}", timeout.as_secs(), self.said()),
                Ok(Ok(Some(line))) => {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Value>(line) {
                        Ok(v) if v.is_object() => return Ok(v),
                        // A server that prints something else on stdout: not a message.
                        _ => self.errors.lock().unwrap().push_back(line.to_string()),
                    }
                }
                Ok(_) => {
                    let status = tokio::time::timeout(Duration::from_millis(200), self.child.wait()).await;
                    let code = match status {
                        Ok(Ok(s)) => s.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into()),
                        _ => "unknown".into(),
                    };
                    bail!("the server stopped (exit status {code}){}", self.said());
                }
            }
        }
    }

    async fn close(&mut self) {
        self.stdin.take();
        if tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await.is_err() {
            let _ = self.child.kill().await;
        }
    }
}

struct Http {
    client: reqwest::Client,
    url: String,
    headers: Vec<(String, String)>,
    session: Option<String>,
    version: Option<String>,
    inbox: VecDeque<Value>,
    timeout: Duration,
}

impl Http {
    fn new(spec: &Value, timeout: Duration) -> anyhow::Result<Http> {
        let headers = spec["headers"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), expand(v.as_str().unwrap_or(""))))
            .collect();
        Ok(Http {
            client: reqwest::Client::builder().build()?,
            url: spec["url"].as_str().unwrap_or("").to_string(),
            headers,
            session: None,
            version: None,
            inbox: VecDeque::new(),
            timeout,
        })
    }

    fn take(&mut self, text: &str) {
        match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(list)) => self.inbox.extend(list.into_iter().filter(Value::is_object)),
            Ok(v @ Value::Object(_)) => self.inbox.push_back(v),
            _ => {}
        }
    }

    async fn send(&mut self, message: &Value) -> anyhow::Result<()> {
        let mut req = self
            .client
            .post(&self.url)
            .timeout(self.timeout)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("user-agent", format!("rohand/{VERSION}"));
        if let Some(s) = &self.session {
            req = req.header("mcp-session-id", s);
        }
        if let Some(v) = &self.version {
            req = req.header("mcp-protocol-version", v);
        }
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp =
            req.body(message.to_string()).send().await.map_err(|e| anyhow!("could not reach {} ({e})", self.url))?;
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            self.session = Some(s.to_string());
        }
        let status = resp.status();
        if !status.is_success() {
            let detail = resp.text().await.unwrap_or_default();
            let detail = crate::util::clip(detail.trim(), 500).to_string();
            bail!(
                "the server answered HTTP {}{}",
                status.as_u16(),
                if detail.is_empty() { String::new() } else { format!(": {detail}") }
            );
        }
        let kind = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if kind == "text/event-stream" {
            let wanted = if message.get("method").is_some() { message.get("id").cloned() } else { None };
            let mut sse = crate::providers::sse::SseReader::new(resp, self.timeout);
            let cancel = tokio_util::sync::CancellationToken::new();
            while let Some((_, data)) =
                sse.next(&cancel).await.map_err(|e| anyhow!("the server's event stream failed: {e:?}"))?
            {
                self.take(&data);
                if let Some(id) = &wanted
                    && self.inbox.iter().any(|m| {
                        m.get("id") == Some(id)
                            && m.get("method").is_none()
                            && (m.get("result").is_some() || m.get("error").is_some())
                    })
                {
                    break;
                }
            }
        } else {
            let body = resp.text().await.unwrap_or_default();
            if !body.trim().is_empty() {
                self.take(&body);
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> anyhow::Result<Value> {
        self.inbox.pop_front().ok_or_else(|| anyhow!("the server's answer did not hold the reply that was asked for"))
    }
}

enum Transport {
    Stdio(Box<Stdio>),
    Http(Box<Http>),
}

pub struct Client {
    transport: Transport,
    n: u64,
    timeout: Duration,
}

impl Client {
    pub async fn connect(spec: &Value, timeout: Duration) -> anyhow::Result<Client> {
        let transport = if spec.get("url").is_some_and(Value::is_string) {
            Transport::Http(Box::new(Http::new(spec, timeout)?))
        } else {
            Transport::Stdio(Box::new(Stdio::start(spec)?))
        };
        let mut client = Client { transport, n: 0, timeout };
        let hello = client
            .request("initialize", Some(json!({"protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": {"name": "rohand", "version": VERSION}})))
            .await;
        let hello = match hello {
            Ok(h) => h,
            Err(e) => {
                client.close().await;
                return Err(e);
            }
        };
        if let Transport::Http(h) = &mut client.transport {
            h.version = Some(hello["protocolVersion"].as_str().unwrap_or(PROTOCOL).to_string());
        }
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
        Ok(client)
    }

    async fn send(&mut self, message: &Value) -> anyhow::Result<()> {
        match &mut self.transport {
            Transport::Stdio(s) => s.send(message).await,
            Transport::Http(h) => h.send(message).await,
        }
    }

    async fn receive(&mut self) -> anyhow::Result<Value> {
        match &mut self.transport {
            Transport::Stdio(s) => s.receive(self.timeout).await,
            Transport::Http(h) => h.receive(),
        }
    }

    pub async fn request(&mut self, method: &str, params: Option<Value>) -> anyhow::Result<Value> {
        self.n += 1;
        let wanted = self.n;
        let mut message = json!({"jsonrpc": "2.0", "id": wanted, "method": method});
        if let Some(p) = params {
            message["params"] = p;
        }
        self.send(&message).await?;
        loop {
            let reply = self.receive().await?;
            if let Some(m) = reply.get("method").and_then(Value::as_str) {
                // The server's own request or notification, not our answer.
                if let Some(id) = reply.get("id") {
                    let answer = if m == "ping" {
                        json!({"jsonrpc": "2.0", "id": id, "result": {}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported by this client"}})
                    };
                    self.send(&answer).await?;
                }
                continue;
            }
            if reply.get("id").and_then(Value::as_u64) != Some(wanted) {
                continue;
            }
            if let Some(err) = reply.get("error").filter(|e| !e.is_null()) {
                let message = err["message"].as_str().map(str::to_string).unwrap_or_else(|| err.to_string());
                bail!("{message}");
            }
            return Ok(if reply["result"].is_object() { reply["result"].clone() } else { json!({}) });
        }
    }

    pub async fn tools(&mut self) -> anyhow::Result<Vec<Value>> {
        let mut found = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..50 {
            let page = self.request("tools/list", cursor.as_ref().map(|c| json!({"cursor": c}))).await?;
            found.extend(page["tools"].as_array().into_iter().flatten().filter(|t| t["name"].is_string()).cloned());
            match page["nextCursor"].as_str() {
                None | Some("") => return Ok(found),
                Some(c) if !seen.insert(c.to_string()) => bail!("the server returned a repeated tools/list cursor"),
                Some(c) => cursor = Some(c.to_string()),
            }
        }
        bail!("the server's tool list exceeded 50 pages; the list is incomplete")
    }

    pub async fn call(&mut self, tool: &str, arguments: Value) -> anyhow::Result<Value> {
        self.request("tools/call", Some(json!({"name": tool, "arguments": arguments}))).await
    }

    pub async fn close(&mut self) {
        if let Transport::Stdio(s) = &mut self.transport {
            s.close().await;
        }
    }
}

fn safe_extension(mime: &str) -> String {
    let sub = mime.split_once('/').map(|(_, s)| s).unwrap_or(mime);
    let ext = sub.split(['+', ';']).next().unwrap_or("").trim().to_lowercase();
    if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        ext
    } else {
        "bin".into()
    }
}

/// A tool's result as text: its text parts, and for anything else (an image, a resource) where it was saved or what
/// it is.
pub fn result_text(result: &Value, save_dir: Option<&Path>) -> String {
    let mut out: Vec<String> = Vec::new();
    for part in result["content"].as_array().into_iter().flatten() {
        match part["type"].as_str() {
            Some("text") => out.push(part["text"].as_str().unwrap_or("").to_string()),
            Some(kind @ ("image" | "audio")) if part["data"].is_string() => {
                let mime = part["mimeType"].as_str().unwrap_or("application/octet-stream");
                let folder: PathBuf = match save_dir {
                    Some(d) => d.to_path_buf(),
                    None => match tempfile::Builder::new().prefix("rohand-mcp-").tempdir() {
                        Ok(d) => d.keep(),
                        Err(e) => {
                            out.push(format!("[{kind} ({mime}) could not be saved: {e}]"));
                            continue;
                        }
                    },
                };
                let path = folder.join(format!("{kind}-{}.{}", out.len() + 1, safe_extension(mime)));
                let saved = base64::engine::general_purpose::STANDARD
                    .decode(part["data"].as_str().unwrap_or(""))
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()));
                out.push(match saved {
                    Ok(()) => format!("[{kind} ({mime}) saved to {}]", path.display()),
                    Err(e) => format!("[{kind} ({mime}) could not be saved: {e}]"),
                });
            }
            Some("resource") if part["resource"].is_object() => {
                let r = &part["resource"];
                out.push(
                    r["text"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("[resource {}]", r["uri"].as_str().unwrap_or("?"))),
                );
            }
            Some("resource_link") => out.push(format!("[resource {}]", part["uri"].as_str().unwrap_or("?"))),
            _ => out.push(part.to_string()),
        }
    }
    if out.is_empty() && !result["structuredContent"].is_null() {
        out.push(serde_json::to_string_pretty(&result["structuredContent"]).unwrap_or_default());
    }
    out.join("\n")
}

/// Look up a server by name, with an answer that says what there is when it is not found.
pub fn find<'a>(known: &'a BTreeMap<String, Value>, name: &str) -> anyhow::Result<&'a Value> {
    known.get(name).with_context(|| {
        if known.is_empty() {
            format!("No MCP server is called {name:?}; none is set up (`rohand mcp add`).")
        } else {
            format!(
                "No MCP server is called {name:?}; there are: {}.",
                known.keys().cloned().collect::<Vec<_>>().join(", ")
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_variables_from_the_environment() {
        assert_eq!(expand("Bearer ${ROHAND_SURELY_UNSET_VAR}"), "Bearer ");
        assert_eq!(expand("plain ${not closed"), "plain ${not closed");
        let path = std::env::var("PATH").unwrap_or_default();
        assert_eq!(expand("${PATH}"), path);
    }

    #[test]
    fn results_become_text_and_saved_files() {
        let dir = tempfile::tempdir().unwrap();
        let result = json!({"content": [
            {"type": "text", "text": "hello"},
            {"type": "image", "mimeType": "image/png;x=1", "data": "iVBORw0KGgo="},
            {"type": "image", "mimeType": "image/../../evil", "data": "AA=="},
            {"type": "resource_link", "uri": "file:///a"}
        ]});
        let text = result_text(&result, Some(dir.path()));
        assert!(text.starts_with("hello\n[image (image/png;x=1) saved to "));
        assert!(text.contains("image-3.bin"), "a strange MIME type gets a safe extension: {text}");
        assert!(text.ends_with("[resource file:///a]"));
        assert_eq!(result_text(&json!({"structuredContent": {"a": 1}}), None), "{\n  \"a\": 1\n}");
    }

    #[test]
    fn servers_need_a_command_or_a_url() {
        let s = json!({"mcp_servers": {"a": {"command": "x"}, "b": {"url": "http://h"}, "c": {"nope": 1}}});
        let found = servers(s.as_object().unwrap());
        assert_eq!(found.keys().cloned().collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(describe(&json!({"command": "npx", "args": ["-y", "srv"]})), "npx -y srv");
    }
}
