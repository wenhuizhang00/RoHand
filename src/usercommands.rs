//! Slash commands that are messages: the person's own (a Markdown file each), the skills by name, and two that come
//! with RoHand (`/init`, `/review`). Typed as `/name more words`, they send their text to the model, with the words put
//! in at `$ARGUMENTS` (or after it). They decide nothing for the model: they are what the person would type, kept.
//!
//! Where they are looked for, a later one replacing an earlier one of the same name: `~/.rohand/commands/NAME.md`
//! (the person's own) and, in a folder the person trusts, `<repository>/.rohand/commands/NAME.md`. A file may open
//! with `---` lines holding `description: ...`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{session, util};

const BUILTIN: [(&str, &str, &str); 2] = [
    (
        "init",
        "write an AGENTS.md for this repository",
        "Look through this repository and write an AGENTS.md at its root for coding agents that work here: how to set \
         it up, build, lint and run the tests (the exact commands), how the code is laid out (for a Roblox project, \
         where each part of the Rojo tree lives and how to sync and test it), and the conventions and rules that matter \
         here. Keep it short and specific to this repository. If there is an AGENTS.md already, improve it rather than \
         starting over.\n\n$ARGUMENTS",
    ),
    (
        "review",
        "review the uncommitted changes",
        "Review my uncommitted changes (`git diff` and `git diff --staged`, and new files) as a careful reviewer would: \
         bugs, missed cases, and anything that does not do what it seems to mean, most important first, each with the \
         file and line. Do not change any file.\n\n$ARGUMENTS",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Builtin,
    File,
    Skill,
}

#[derive(Debug, Clone)]
pub struct UserCommand {
    pub name: String,
    pub description: String,
    pub kind: Kind,
    pub path: Option<PathBuf>,
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.len() <= 40
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn without_front_matter(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.first().map(|l| l.trim()) == Some("---")
        && let Some(end) = lines.iter().skip(1).position(|l| l.trim() == "---")
    {
        return lines[end + 2..].join("\n");
    }
    text.to_string()
}

fn first_line(text: &str) -> String {
    without_front_matter(text)
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().trim_start_matches('#').trim().to_string())
        .unwrap_or_default()
}

pub fn command_dirs(cwd: &Path, trusted: bool) -> Vec<PathBuf> {
    let mut dirs = vec![util::home().join("commands")];
    if trusted {
        let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let root = util::git_root(&cwd).unwrap_or_else(|| cwd.clone());
        dirs.push(root.join(".rohand").join("commands"));
        if root != cwd {
            dirs.push(cwd.join(".rohand").join("commands"));
        }
    }
    dirs
}

/// Every command here except names in *taken* (RoHand's own commands keep their meaning), sorted by name.
pub fn available(cwd: &Path, trusted: bool, taken: &[&str]) -> Vec<UserCommand> {
    let mut found: Vec<UserCommand> = BUILTIN
        .iter()
        .map(|(n, d, _)| UserCommand {
            name: n.to_string(),
            description: d.to_string(),
            kind: Kind::Builtin,
            path: None,
        })
        .collect();
    let mut put = |c: UserCommand| {
        found.retain(|x| x.name != c.name);
        found.push(c);
    };
    for (name, description, path) in session::skills(cwd, trusted) {
        let name = name.to_lowercase();
        if valid_name(&name) {
            let description =
                if description.is_empty() { "a skill".to_string() } else { util::clip(&description, 200).to_string() };
            put(UserCommand { name, description, kind: Kind::Skill, path: Some(path) });
        }
    }
    for dir in command_dirs(cwd, trusted) {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let mut files: Vec<PathBuf> =
            entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        files.sort();
        for f in files {
            let name = f.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !valid_name(&name) {
                continue;
            }
            let text = fs::read_to_string(&f).unwrap_or_default();
            let text = util::clip(&text, 20000);
            let about = session::front_matter(text)
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| first_line(text));
            let description = util::clip(&about.split_whitespace().collect::<Vec<_>>().join(" "), 200).to_string();
            put(UserCommand { name, description, kind: Kind::File, path: Some(f) });
        }
    }
    found.retain(|c| !taken.iter().any(|t| t.trim_start_matches('/') == c.name));
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The message a `/name words` stands for, or None when no such command is here.
pub fn expand(cwd: &Path, text: &str, trusted: bool, taken: &[&str]) -> Option<String> {
    let text = text.trim();
    let (head, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let name = head.strip_prefix('/')?.to_lowercase();
    let args = rest.trim();
    let command = available(cwd, trusted, taken).into_iter().find(|c| c.name == name)?;
    let body = match command.kind {
        Kind::Builtin => BUILTIN.iter().find(|(n, _, _)| *n == name)?.2.to_string(),
        Kind::Skill => format!(
            "Use the `{name}` skill: read {} first and follow it.\n\n$ARGUMENTS",
            command.path.as_ref()?.display()
        ),
        Kind::File => without_front_matter(&fs::read_to_string(command.path.as_ref()?).ok()?),
    };
    let body = if body.contains("$ARGUMENTS") {
        body.replace("$ARGUMENTS", args)
    } else if !args.is_empty() {
        format!("{}\n\n{args}", body.trim_end())
    } else {
        body
    };
    Some(body.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_front_matter() {
        assert!(valid_name("fix-issue") && valid_name("a1_b"));
        assert!(!valid_name("Fix") && !valid_name("-x") && !valid_name(""));
        assert_eq!(without_front_matter("---\ndescription: d\n---\nbody"), "body");
        assert_eq!(first_line("\n# Title here\nmore"), "Title here");
    }
}
