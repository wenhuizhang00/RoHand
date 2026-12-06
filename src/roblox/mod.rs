//! Roblox, reached from the model's one bash tool: Studio through the bridge (`studio`), place and model files
//! (`rbx`), Luau syntax (`luau`); and what the first message says about the Roblox project in the working directory.

pub mod luau;
pub mod rbx;
pub mod studio;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::util;

/// Roblox tools worth naming when they are on PATH.
const TOOLS: [&str; 17] = [
    "rojo",
    "lune",
    "selene",
    "stylua",
    "wally",
    "pesde",
    "rokit",
    "aftman",
    "foreman",
    "darklua",
    "luau-lsp",
    "luau",
    "luau-analyze",
    "run-in-roblox",
    "mantle",
    "tarmac",
    "asphalt",
];
const PROJECT_FILES: [(&str, &str); 12] = [
    ("wally.toml", "Wally packages"),
    ("pesde.toml", "pesde packages"),
    ("selene.toml", "Selene lint settings"),
    ("stylua.toml", "StyLua settings"),
    (".stylua.toml", "StyLua settings"),
    ("rokit.toml", "Rokit toolchain"),
    ("aftman.toml", "Aftman toolchain"),
    ("foreman.toml", "Foreman toolchain"),
    (".luaurc", "Luau settings"),
    (".darklua.json", "darklua settings"),
    ("mantle.yml", "Mantle deployment"),
    ("sourcemap.json", "Rojo sourcemap"),
];
const MAX_TREE_LINES: usize = 25;
const MAX_PLACE_FILES: usize = 10;

/// `ReplicatedStorage.Shared <- src/shared` for each `$path` in a Rojo project tree.
fn rojo_mappings(node: &Value, at: &str, out: &mut Vec<String>) {
    let Some(map) = node.as_object() else { return };
    if let Some(path) = map
        .get("$path")
        .and_then(|p| p.as_str().map(str::to_string).or_else(|| p["optional"].as_str().map(str::to_string)))
    {
        out.push(format!("  {} <- {path}", if at.is_empty() { "(root)" } else { at }));
    }
    for (name, child) in map {
        if !name.starts_with('$') {
            let next = if at.is_empty() { name.clone() } else { format!("{at}.{name}") };
            rojo_mappings(child, &next, out);
        }
    }
}

fn rojo_projects(dirs: &[PathBuf]) -> Vec<String> {
    let mut lines = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".project.json")))
            .collect();
        files.sort();
        for f in files {
            let Some(project) = util::read_json(&f) else {
                lines.push(format!("Rojo project {} (could not be parsed)", f.display()));
                continue;
            };
            let name = project["name"].as_str().unwrap_or("?");
            lines.push(format!("Rojo project {} (name \"{name}\"):", f.display()));
            let mut maps = Vec::new();
            rojo_mappings(&project["tree"], "", &mut maps);
            let extra = maps.len().saturating_sub(MAX_TREE_LINES);
            lines.extend(maps.into_iter().take(MAX_TREE_LINES));
            if extra > 0 {
                lines.push(format!("  … {extra} more mappings"));
            }
        }
    }
    lines
}

fn place_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else { return vec![] };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| [".rbxl", ".rbxlx", ".rbxm", ".rbxmx"].iter().any(|ext| n.ends_with(ext)))
        .collect();
    names.sort();
    names.truncate(MAX_PLACE_FILES);
    names
}

/// The `<roblox>` part of the first message, or None when there is nothing Roblox here to speak of.
pub fn context_section(cwd: &Path, rohand: &str, studio_port: u16) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut dirs = vec![cwd.to_path_buf()];
    if let Some(root) = util::git_root(cwd).filter(|r| r != cwd) {
        dirs.push(root);
    }
    lines.extend(rojo_projects(&dirs));
    let found: Vec<String> = PROJECT_FILES
        .iter()
        .filter(|(f, _)| dirs.iter().any(|d| d.join(f).is_file()))
        .map(|(f, what)| format!("{f} ({what})"))
        .collect();
    if !found.is_empty() {
        lines.push(format!("Project files: {}", found.join(", ")));
    }
    let places = place_files(cwd);
    if !places.is_empty() {
        lines.push(format!("Place and model files here: {}", places.join(", ")));
    }
    let tools: Vec<&str> = TOOLS.iter().copied().filter(|t| util::which(t).is_some()).collect();
    let roblox_here = !lines.is_empty();
    if !tools.is_empty() && roblox_here {
        lines.push(format!("Roblox tools on PATH: {}", tools.join(", ")));
    }
    if studio::plugin_installed() {
        match studio::status_blocking(studio_port, Duration::from_millis(300)) {
            Some(status) if !studio::connected(&status).is_empty() => {
                let rows: Vec<String> = studio::connected(&status)
                    .iter()
                    .map(|s| {
                        format!("{} ({})", s["place"].as_str().unwrap_or("?"), s["context"].as_str().unwrap_or("?"))
                    })
                    .collect();
                lines.push(format!(
                    "Roblox Studio is connected: {}. `{rohand} studio status` lists it again.",
                    rows.join(", ")
                ));
            }
            _ => lines.push(format!(
                "The RoHand Studio plugin is installed; Studio is not connected right now (`{rohand} studio status` \
                 checks again)."
            )),
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!("<roblox>\n{}\n</roblox>", lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_rojo_trees() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("default.project.json"),
            r#"{"name": "Obby", "tree": {"$className": "DataModel",
                "ReplicatedStorage": {"Shared": {"$path": "src/shared"}},
                "ServerScriptService": {"Server": {"$path": "src/server"}}}}"#,
        )
        .unwrap();
        fs::write(dir.path().join("wally.toml"), "").unwrap();
        let section = context_section(dir.path(), "rohand", 1).unwrap();
        assert!(section.contains("name \"Obby\""));
        assert!(section.contains("ReplicatedStorage.Shared <- src/shared"));
        assert!(section.contains("ServerScriptService.Server <- src/server"));
        assert!(section.contains("wally.toml (Wally packages)"));
    }

    #[test]
    fn nothing_roblox_means_no_section() {
        let dir = tempfile::tempdir().unwrap();
        if !studio::plugin_installed() {
            assert!(context_section(dir.path(), "rohand", 1).is_none());
        }
    }
}
