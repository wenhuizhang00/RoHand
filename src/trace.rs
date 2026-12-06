//! A lossless record of what the model was sent and what came back, cheap enough to keep for every call.
//!
//! The trace lives outside every directory the model reads or edits: it holds the context the model removed, so the
//! model must not be able to look it up there. Two files:
//!
//! * `blobs.jsonl`: every distinct JSON value once, keyed by the sha256 of its JSON: `{"h": ..., "v": ...}`
//! * `requests.jsonl`: per attempt to call the model a request line (its frame, and the item list as the first `keep`
//!   items of the previous request plus `add`), then its outcome; per context edit the hashes it removed and added.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::util::{now, sha_hex};

const HOLE: &str = "<items>";

/// Where the trace of a session rooted at *root* goes: beside it, never inside. A RoHand session
/// (`$ROHAND_HOME/sessions/<id>`) uses `$ROHAND_HOME/trace/<id>`; anything else a hidden sibling `.<name>.trace`.
pub fn trace_dir(root: &Path) -> PathBuf {
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    match root.parent() {
        Some(parent) if parent.file_name().is_some_and(|n| n == "sessions") => {
            parent.parent().unwrap_or(parent).join("trace").join(name)
        }
        Some(parent) => parent.join(format!(".{name}.trace")),
        None => PathBuf::from(format!(".{name}.trace")),
    }
}

/// *items* with a prompt-cache breakpoint on the last content block of each item in *points* (Claude).
pub fn mark_cache_points(items: &[Value], points: &[usize]) -> Vec<Value> {
    let mut out = items.to_vec();
    for &i in points {
        if let Some(Value::Array(content)) = out.get_mut(i).and_then(|m| m.get_mut("content"))
            && let Some(Value::Object(last)) = content.last_mut()
        {
            last.insert("cache_control".into(), json!({"type": "ephemeral"}));
        }
    }
    out
}

pub struct Trace {
    dir: PathBuf,
    seen: HashSet<String>,
    n: u64,
    last: Vec<String>,
}

fn compact(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

impl Trace {
    pub fn new(dir: PathBuf) -> Trace {
        let _ = fs::create_dir_all(&dir);
        let mut t = Trace { dir, seen: HashSet::new(), n: 0, last: Vec::new() };
        if let Ok(f) = fs::File::open(t.dir.join("blobs.jsonl")) {
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                if line.starts_with("{\"h\":\"") && line.len() >= 70 {
                    t.seen.insert(line[6..70].to_string());
                }
            }
        }
        if let Ok(f) = fs::File::open(t.dir.join("requests.jsonl")) {
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                let Ok(rec) = serde_json::from_str::<Value>(&line) else { continue };
                if rec["kind"] == "request" {
                    t.n = rec["n"].as_u64().unwrap_or(t.n);
                    let keep = rec["keep"].as_u64().unwrap_or(0) as usize;
                    let add: Vec<String> = rec["add"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|h| h.as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                    t.last.truncate(keep);
                    t.last.extend(add);
                }
            }
        }
        t
    }

    fn put(&mut self, value: &Value) -> String {
        let text = compact(value);
        let h = sha_hex(text.as_bytes());
        if !self.seen.contains(&h) {
            self.append("blobs.jsonl", &format!("{{\"h\":\"{h}\",\"v\":{text}}}"));
            self.seen.insert(h.clone());
        }
        h
    }

    fn append(&self, file: &str, line: &str) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(self.dir.join(file)) {
            let _ = writeln!(f, "{line}");
        }
    }

    /// Record a request about to be sent (its items unmarked, *cache_points* beside them); returns its number.
    pub fn request(&mut self, body: &Value, key: &str, turn: u64, cache_points: &[usize]) -> u64 {
        let items: Vec<Value> = body.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        let hs: Vec<String> = items.iter().map(|it| self.put(it)).collect();
        let mut keep = 0;
        while keep < hs.len().min(self.last.len()) && hs[keep] == self.last[keep] {
            keep += 1;
        }
        let mut frame = body.as_object().cloned().unwrap_or_default();
        frame.insert(key.into(), Value::String(HOLE.into()));
        let frame_h = self.put(&Value::Object(frame));
        let sent = if cache_points.is_empty() {
            body.clone()
        } else {
            let mut b = body.clone();
            b[key] = Value::Array(mark_cache_points(&items, cache_points));
            b
        };
        let raw = compact(&sent);
        self.n += 1;
        let mut rec = Map::new();
        rec.insert("n".into(), json!(self.n));
        rec.insert("kind".into(), json!("request"));
        rec.insert("ts".into(), json!((now() * 1000.0).round() / 1000.0));
        rec.insert("turn".into(), json!(turn));
        rec.insert("frame".into(), json!(frame_h));
        rec.insert("key".into(), json!(key));
        rec.insert("keep".into(), json!(keep));
        rec.insert("add".into(), json!(hs[keep..].to_vec()));
        rec.insert("items".into(), json!(hs.len()));
        rec.insert("sha".into(), json!(sha_hex(raw.as_bytes())));
        rec.insert("bytes".into(), json!(raw.len()));
        if !cache_points.is_empty() {
            rec.insert("cache_points".into(), json!(cache_points));
        }
        self.append("requests.jsonl", &compact(&Value::Object(rec)));
        self.last = hs;
        self.n
    }

    pub fn response(&mut self, n: u64, ok: bool, mut fields: Map<String, Value>) {
        if let Some(Value::Array(output)) = fields.get("output").cloned() {
            let hs: Vec<Value> = output.iter().map(|it| Value::String(self.put(it))).collect();
            fields.insert("output".into(), Value::Array(hs));
        } else if let Some(output @ Value::Object(_)) = fields.get("output").cloned() {
            fields.insert("output".into(), json!([self.put(&output)]));
        }
        let mut rec = Map::new();
        rec.insert("n".into(), json!(n));
        rec.insert("kind".into(), json!("response"));
        rec.insert("ts".into(), json!((now() * 1000.0).round() / 1000.0));
        rec.insert("ok".into(), json!(ok));
        rec.extend(fields);
        self.append("requests.jsonl", &compact(&Value::Object(rec)));
    }

    pub fn note(&mut self, n: Option<u64>, kind: &str, fields: Map<String, Value>) {
        let mut rec = Map::new();
        rec.insert("n".into(), json!(n));
        rec.insert("kind".into(), json!(kind));
        rec.insert("ts".into(), json!((now() * 1000.0).round() / 1000.0));
        rec.extend(fields);
        self.append("requests.jsonl", &compact(&Value::Object(rec)));
    }

    /// A context edit: the items before it (without this turn's tail) and after it.
    pub fn edit(&mut self, turn: u64, when: &str, old: &[Value], new: &[Value]) {
        let before: Vec<String> = old.iter().map(|it| self.put(it)).collect();
        let after: Vec<String> = new.iter().map(|it| self.put(it)).collect();
        let in_before: HashSet<&String> = before.iter().collect();
        let in_after: HashSet<&String> = after.iter().collect();
        let rec = json!({
            "kind": "edit", "ts": (now() * 1000.0).round() / 1000.0, "turn": turn, "when": when,
            "removed": before.iter().filter(|h| !in_after.contains(h)).collect::<Vec<_>>(),
            "added": after.iter().filter(|h| !in_before.contains(h)).collect::<Vec<_>>(),
            "after": after,
        });
        self.append("requests.jsonl", &compact(&rec));
    }
}

/// Rebuilds what a session's model calls sent and received, and what its context edits did, from its trace.
pub struct Reader {
    blobs: std::collections::HashMap<String, Value>,
    /// Request records by number, each with its full item list (`"list"`: hashes) filled in.
    pub requests: std::collections::BTreeMap<u64, Value>,
    pub responses: std::collections::HashMap<u64, Vec<Value>>,
    pub edits: Vec<Value>,
}

impl Reader {
    pub fn open(dir: &Path) -> Reader {
        let read = |name: &str| -> Vec<Value> {
            fs::File::open(dir.join(name))
                .map(|f| {
                    BufReader::new(f)
                        .lines()
                        .map_while(Result::ok)
                        .filter_map(|l| serde_json::from_str(&l).ok())
                        .collect()
                })
                .unwrap_or_default()
        };
        let blobs = read("blobs.jsonl")
            .into_iter()
            .filter_map(|b| Some((b["h"].as_str()?.to_string(), b["v"].clone())))
            .collect();
        let mut r = Reader { blobs, requests: Default::default(), responses: Default::default(), edits: Vec::new() };
        let mut last: Vec<Value> = Vec::new();
        for mut rec in read("requests.jsonl") {
            match rec["kind"].as_str() {
                Some("request") => {
                    let keep = rec["keep"].as_u64().unwrap_or(0) as usize;
                    last.truncate(keep);
                    last.extend(rec["add"].as_array().cloned().unwrap_or_default());
                    rec["list"] = Value::Array(last.clone());
                    if let Some(n) = rec["n"].as_u64() {
                        r.requests.insert(n, rec);
                    }
                }
                Some("response") => {
                    if let Some(n) = rec["n"].as_u64() {
                        r.responses.entry(n).or_default().push(rec);
                    }
                }
                Some("edit") => r.edits.push(rec),
                _ => {}
            }
        }
        r
    }

    /// Request *n* exactly as it was sent.
    pub fn body(&self, n: u64) -> Option<Value> {
        let rec = self.requests.get(&n)?;
        let mut frame = self.blobs.get(rec["frame"].as_str()?)?.clone();
        let items: Vec<Value> =
            rec["list"].as_array()?.iter().filter_map(|h| self.blobs.get(h.as_str()?).cloned()).collect();
        let points: Vec<usize> = rec["cache_points"]
            .as_array()
            .map(|a| a.iter().filter_map(|p| p.as_u64().map(|x| x as usize)).collect())
            .unwrap_or_default();
        frame[rec["key"].as_str()?] = Value::Array(mark_cache_points(&items, &points));
        Some(frame)
    }

    /// Whether request *n* rebuilds to exactly the bytes that were sent.
    pub fn check(&self, n: u64) -> bool {
        let Some(body) = self.body(n) else { return false };
        Some(sha_hex(compact(&body).as_bytes()).as_str()) == self.requests.get(&n).and_then(|r| r["sha"].as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_rebuild_exactly_as_sent() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Trace::new(dir.path().to_path_buf());
        let a = json!({"model": "m", "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}], "stream": true});
        t.request(&a, "messages", 1, &[0]);
        let b = json!({"model": "m", "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}, {"role": "assistant", "content": "yo"}], "stream": true});
        t.request(&b, "messages", 2, &[]);
        t.edit(2, "mid-turn", &[json!(1)], &[json!(2)]);
        let r = Reader::open(dir.path());
        assert!(r.check(1) && r.check(2));
        assert_eq!(r.body(2).unwrap(), b);
        assert_eq!(r.body(1).unwrap()["messages"][0]["content"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(r.edits.len(), 1);
    }

    #[test]
    fn trace_dir_is_outside_the_session() {
        let d = trace_dir(Path::new("/h/sessions/abc"));
        assert_eq!(d, PathBuf::from("/h/trace/abc"));
        assert_eq!(trace_dir(Path::new("/tmp/run")), PathBuf::from("/tmp/.run.trace"));
    }

    #[test]
    fn requests_share_their_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Trace::new(dir.path().to_path_buf());
        let a = json!({"model": "m", "input": [{"x": 1}, {"x": 2}]});
        let b = json!({"model": "m", "input": [{"x": 1}, {"x": 2}, {"x": 3}]});
        assert_eq!(t.request(&a, "input", 1, &[]), 1);
        assert_eq!(t.request(&b, "input", 2, &[]), 2);
        let lines: Vec<Value> = fs::read_to_string(dir.path().join("requests.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[1]["keep"], 2);
        assert_eq!(lines[1]["add"].as_array().unwrap().len(), 1);
        let reopened = Trace::new(dir.path().to_path_buf());
        assert_eq!(reopened.n, 2);
        assert_eq!(reopened.last.len(), 3);
    }
}
