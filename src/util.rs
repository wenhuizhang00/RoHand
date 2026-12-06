//! Small helpers shared by the harness: time, hashing, atomic JSON files, truncation, the RoHand home directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn sha_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// `$ROHAND_HOME`, else `~/.rohand`.
pub fn home() -> PathBuf {
    if let Some(dir) = std::env::var_os("ROHAND_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".rohand")
}

/// JSON with a one-space indent, as the transcript is written: readable for the model, not wasteful.
pub fn to_json_bytes<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
    value.serialize(&mut ser).map_err(io::Error::other)?;
    out.push(b'\n');
    Ok(out)
}

/// Write *value* through a temporary file and a rename, so a reader never sees half a file. Returns the bytes written.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<Vec<u8>> {
    let raw = to_json_bytes(value)?;
    write_atomic(path, &raw)?;
    Ok(raw)
}

pub fn write_atomic(path: &Path, raw: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, raw)?;
    fs::rename(&tmp, path)
}

pub fn read_json(path: &Path) -> Option<Value> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Keep the head and tail of *text* within *limit* characters, saying how much was cut and where the whole text is.
pub fn truncate_middle(text: &str, limit: usize, full_path: Option<&str>) -> String {
    let total = text.chars().count();
    if limit == 0 || total <= limit {
        return text.to_string();
    }
    let head = limit / 2;
    let tail = limit - head;
    let removed = total - head - tail;
    let head_end = text.char_indices().nth(head).map(|(i, _)| i).unwrap_or(text.len());
    let tail_start = text.char_indices().nth(total - tail).map(|(i, _)| i).unwrap_or(text.len());
    let where_ = full_path.map(|p| format!("; full output: {p}")).unwrap_or_default();
    format!("{}\n…[{removed} chars truncated{where_}]…\n{}", &text[..head_end], &text[tail_start..])
}

/// The first *limit* characters of *text*, on a character boundary.
pub fn clip(text: &str, limit: usize) -> &str {
    match text.char_indices().nth(limit) {
        Some((i, _)) => &text[..i],
        None => text,
    }
}

/// Supported image MIME type sniffed from the leading bytes. The extension is not evidence: an HTML error page saved
/// as .png would be rejected by the API for every later request while it stays in the transcript.
pub fn image_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Owner-only permissions for files that hold credentials or tokens.
pub fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

/// The git repository root that contains *dir*, found by walking up to a `.git` entry (no git process is run).
pub fn git_root(dir: &Path) -> Option<PathBuf> {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d.join(".git").exists() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

/// Is a program named *name* on PATH?
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.is_file() && fs::metadata(p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// How a command the model runs reaches this binary: `rohand` when that name on PATH is this binary, else its path.
pub fn own_command() -> String {
    let exe = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let found = which("rohand").and_then(|p| p.canonicalize().ok());
    match (exe, found) {
        (Some(exe), Some(found)) if exe == found => "rohand".into(),
        (Some(exe), _) if exe.file_stem().is_some_and(|s| s == "rohand") => shell_quote(&exe.to_string_lossy()),
        _ => "rohand".into(),
    }
}

/// Quote *s* for a POSIX shell when it needs it.
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// `1,234,567`
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Case-insensitive shell-style match with `*` and `?`, as `fnmatch` does for environment variable names.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_uppercase().chars().collect();
    let t: Vec<char> = text.to_uppercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_in_the_middle_on_char_boundaries() {
        let text = "αβγδεζηθικ";
        let out = truncate_middle(text, 4, Some("/tmp/x"));
        assert!(out.starts_with("αβ\n…[6 chars truncated; full output: /tmp/x]…\nικ"));
        assert_eq!(truncate_middle("short", 10, None), "short");
    }

    #[test]
    fn glob_matches_like_fnmatch() {
        assert!(glob_match("*KEY*", "openai_api_key"));
        assert!(glob_match("A?C", "abc"));
        assert!(!glob_match("*SECRET*", "PATH"));
    }

    #[test]
    fn formats_thousands() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(100), "100");
    }

    #[test]
    fn sniffs_images() {
        assert_eq!(image_mime(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(image_mime(b"<html>"), None);
    }
}
