//! The person's lifecycle hooks, configured only in `~/.rohand/config.json` (never from a repository).
//!
//! ```json
//! {"hooks": {
//!     "pre_bash":  [{"command": "~/.rohand/hooks/check.sh", "timeout_s": 10}],
//!     "post_bash": ["~/.rohand/hooks/log.sh"],
//!     "post_turn": ["~/.rohand/hooks/notify.sh"]
//! }}
//! ```
//!
//! Each hook receives a JSON event object on stdin. A non-zero exit from `pre_bash` blocks the command and returns its
//! stderr (or stdout) to the model as the refusal reason; the other hooks are observational and never fail a turn.
//! The hook command itself is waited for; processes it starts in the background keep running after it exits.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

pub const EVENTS: [&str; 4] = ["on_session_start", "pre_bash", "post_bash", "post_turn"];
const DEFAULT_TIMEOUT_S: f64 = 15.0;
const MAX_TIMEOUT_S: f64 = 120.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Hook {
    pub command: String,
    pub timeout_s: f64,
}

/// The hooks for *event* in the person's settings: a command string, or `{"command", "timeout_s"}`, or a list.
pub fn configured(settings: &Map<String, Value>, event: &str) -> Vec<Hook> {
    let entries = match settings.get("hooks").and_then(|h| h.get(event)) {
        Some(Value::Array(a)) => a.clone(),
        Some(v @ (Value::String(_) | Value::Object(_))) => vec![v.clone()],
        _ => return vec![],
    };
    entries
        .iter()
        .filter_map(|item| match item {
            Value::String(c) if !c.trim().is_empty() => {
                Some(Hook { command: c.trim().to_string(), timeout_s: DEFAULT_TIMEOUT_S })
            }
            Value::Object(m) => {
                let command = m.get("command")?.as_str()?.trim().to_string();
                if command.is_empty() {
                    return None;
                }
                let t = m.get("timeout_s").and_then(Value::as_f64).unwrap_or(DEFAULT_TIMEOUT_S);
                Some(Hook { command, timeout_s: t.clamp(1.0, MAX_TIMEOUT_S) })
            }
            _ => None,
        })
        .collect()
}

fn reason(stderr: &mut File, stdout: &mut File) -> String {
    for f in [stderr, stdout] {
        let mut buf = vec![0u8; 64 * 1024];
        let _ = f.seek(SeekFrom::Start(0));
        let n = f.read(&mut buf).unwrap_or(0);
        let text = String::from_utf8_lossy(&buf[..n]).trim().to_string();
        if !text.is_empty() {
            return crate::util::clip(&text, 1000).to_string();
        }
    }
    String::new()
}

/// Run every hook for *event*. With *blocking*, the first non-zero exit returns its reason (the command is refused).
pub fn run_event(hooks: &[Hook], event: &str, payload: &Value, cwd: Option<&Path>, blocking: bool) -> Option<String> {
    if hooks.is_empty() {
        return None;
    }
    let mut body = json!({"event": event});
    if let (Some(b), Some(p)) = (body.as_object_mut(), payload.as_object()) {
        b.extend(p.clone());
    }
    let line = format!("{body}\n");
    for hook in hooks {
        // Files, not pipes: waiting for EOF on a pipe would also wait for any background process the hook started.
        let files = (|| -> std::io::Result<(File, File, File)> {
            let mut stdin = tempfile::tempfile()?;
            stdin.write_all(line.as_bytes())?;
            stdin.seek(SeekFrom::Start(0))?;
            Ok((stdin, tempfile::tempfile()?, tempfile::tempfile()?))
        })();
        let (stdin, mut stdout, mut stderr) = match files {
            Ok(f) => f,
            Err(e) if blocking => return Some(format!("hook could not run ({e})")),
            Err(_) => continue,
        };
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(&hook.command).stdin(Stdio::from(stdin));
        match (stdout.try_clone(), stderr.try_clone()) {
            (Ok(o), Ok(e)) => {
                cmd.stdout(Stdio::from(o)).stderr(Stdio::from(e));
            }
            _ => continue,
        }
        if let Some(dir) = cwd.filter(|d| d.is_dir()) {
            cmd.current_dir(dir);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) if blocking => return Some(format!("hook could not run ({e})")),
            Err(_) => continue,
        };
        let deadline = Instant::now() + Duration::from_secs_f64(hook.timeout_s);
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break None,
            }
        };
        match status {
            None if blocking => return Some(format!("hook timed out after {}s", hook.timeout_s)),
            None => continue,
            Some(s) if blocking && !s.success() => {
                let why = reason(&mut stderr, &mut stdout);
                let code = s.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into());
                return Some(if why.is_empty() { format!("hook exited with status {code}") } else { why });
            }
            Some(_) => {}
        }
    }
    None
}

pub type PreBash = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type PostBash = Arc<dyn Fn(&str, i32, f64) + Send + Sync>;

/// The pre_bash and post_bash hooks of a session in *cwd*, read from the person's settings now; runs on_session_start.
pub fn for_session(settings: &Map<String, Value>, session: &str, cwd: &Path) -> (Option<PreBash>, Option<PostBash>) {
    let start = configured(settings, "on_session_start");
    run_event(&start, "on_session_start", &json!({"session": session, "cwd": cwd}), Some(cwd), false);
    let pre_hooks = configured(settings, "pre_bash");
    let post_hooks = configured(settings, "post_bash");
    let (sid, dir) = (session.to_string(), cwd.to_path_buf());
    let pre: Option<PreBash> = (!pre_hooks.is_empty()).then(|| {
        let (sid, dir) = (sid.clone(), dir.clone());
        Arc::new(move |command: &str| {
            run_event(
                &pre_hooks,
                "pre_bash",
                &json!({"session": sid, "cwd": dir, "command": command}),
                Some(&dir),
                true,
            )
        }) as PreBash
    });
    let post: Option<PostBash> = (!post_hooks.is_empty()).then(|| {
        Arc::new(move |command: &str, exit_code: i32, duration_s: f64| {
            let payload = json!({"session": sid, "cwd": dir, "command": command, "exit_code": exit_code,
                                 "duration_s": (duration_s * 1000.0).round() / 1000.0});
            run_event(&post_hooks, "post_bash", &payload, Some(&dir), false);
        }) as PostBash
    });
    (pre, post)
}

/// After a turn of an interactive session or a headless run.
pub fn post_turn(settings: &Map<String, Value>, session: &str, cwd: &Path, status: &str, summary: &str) {
    let hooks = configured(settings, "post_turn");
    let payload =
        json!({"session": session, "cwd": cwd, "status": status, "summary": crate::util::clip(summary, 4000)});
    run_event(&hooks, "post_turn", &payload, Some(cwd), false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn hooks_are_read_in_every_shape() {
        let s = settings(
            json!({"hooks": {"pre_bash": [{"command": "a", "timeout_s": 500}, "b", {"x": 1}], "post_bash": "c"}}),
        );
        assert_eq!(
            configured(&s, "pre_bash"),
            vec![
                Hook { command: "a".into(), timeout_s: MAX_TIMEOUT_S },
                Hook { command: "b".into(), timeout_s: DEFAULT_TIMEOUT_S },
            ]
        );
        assert_eq!(configured(&s, "post_bash").len(), 1);
        assert!(configured(&s, "post_turn").is_empty());
    }

    #[test]
    fn a_failing_pre_bash_hook_blocks_with_its_reason() {
        let hooks = vec![Hook {
            command: "grep -q 'git push' && { echo 'no pushing from agents' >&2; exit 1; }; exit 0".into(),
            timeout_s: 5.0,
        }];
        let blocked = run_event(&hooks, "pre_bash", &json!({"command": "git push origin main"}), None, true);
        assert_eq!(blocked.as_deref(), Some("no pushing from agents"));
        assert!(run_event(&hooks, "pre_bash", &json!({"command": "ls"}), None, true).is_none());
        let silent = vec![Hook { command: "echo from stdout; exit 3".into(), timeout_s: 5.0 }];
        assert_eq!(run_event(&silent, "pre_bash", &json!({}), None, true).as_deref(), Some("from stdout"));
        let quiet = vec![Hook { command: "exit 4".into(), timeout_s: 5.0 }];
        assert_eq!(run_event(&quiet, "pre_bash", &json!({}), None, true).as_deref(), Some("hook exited with status 4"));
    }

    #[test]
    fn a_hook_that_starts_a_background_process_returns_at_once() {
        let hooks = vec![Hook { command: "sleep 5 >/dev/null 2>&1 & exit 0".into(), timeout_s: 10.0 }];
        let started = Instant::now();
        assert!(run_event(&hooks, "post_bash", &json!({}), None, false).is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_hook_that_hangs_times_out() {
        let hooks = vec![Hook { command: "sleep 10".into(), timeout_s: 1.0 }];
        let started = Instant::now();
        assert_eq!(run_event(&hooks, "pre_bash", &json!({}), None, true).as_deref(), Some("hook timed out after 1s"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
