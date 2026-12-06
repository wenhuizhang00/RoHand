//! Saved API keys: `~/.rohand/auth.json`, readable by its owner only. A key in the environment always wins over a
//! saved one. Keys are never written to a log, transcript or trace.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::util;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub api_keys: BTreeMap<String, String>,
}

pub fn path() -> PathBuf {
    util::home().join("auth.json")
}

impl Store {
    pub fn load() -> Store {
        fs::read(path()).ok().and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let p = path();
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir)?;
        }
        let raw = util::to_json_bytes(self)?;
        let mut tmp = p.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        fs::write(&tmp, raw)?;
        util::restrict_permissions(&tmp);
        fs::rename(&tmp, &p)
    }
}

/// The key named *env_name*: from the environment, else the one saved under that name.
pub fn api_key(env_name: &str) -> Option<String> {
    if env_name.is_empty() {
        return None;
    }
    if let Ok(v) = std::env::var(env_name)
        && !v.trim().is_empty()
    {
        return Some(v.trim().to_string());
    }
    Store::load().api_keys.get(env_name).cloned().filter(|k| !k.is_empty())
}

/// Read a line from the terminal without echoing it, for pasting a key.
pub fn read_secret(prompt: &str) -> io::Result<String> {
    eprint!("{prompt}");
    io::stderr().flush()?;
    #[cfg(unix)]
    let restore = unsafe {
        let mut term: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(libc::STDIN_FILENO, &mut term) == 0 {
            let original = term;
            term.c_lflag &= !libc::ECHO;
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &term);
            Some(original)
        } else {
            None
        }
    };
    let mut line = String::new();
    let result = io::stdin().lock().read_line(&mut line);
    #[cfg(unix)]
    if let Some(original) = restore {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &original);
        }
    }
    eprintln!();
    result?;
    Ok(line.trim().to_string())
}

/// `sk-...abcd`, for showing which key is in use without showing it.
pub fn mask(key: &str) -> String {
    let n = key.chars().count();
    if n <= 8 {
        return "…".into();
    }
    let head: String = key.chars().take(3).collect();
    let tail: String = key.chars().skip(n - 4).collect();
    format!("{head}…{tail}")
}
