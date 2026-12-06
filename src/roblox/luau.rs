//! `rohand luau check`: Luau syntax errors, found by full-moon's Luau parser.

use std::fs;
use std::path::{Path, PathBuf};

use full_moon::LuaVersion;

/// Directories that hold other people's code or build output.
const SKIP_DIRS: [&str; 6] = ["node_modules", "target", "Packages", "DevPackages", "ServerPackages", "_Index"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

pub fn check_source(code: &str) -> Vec<SyntaxError> {
    let result = full_moon::parse_fallible(code, LuaVersion::luau());
    result
        .errors()
        .iter()
        .map(|e| {
            let (start, _) = e.range();
            SyntaxError { line: start.line(), column: start.character(), message: e.error_message().to_string() }
        })
        .collect()
}

/// The .lua and .luau files under *paths* (files are taken as given; directories are walked).
pub fn collect(paths: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        let mut entries: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if p.is_dir() {
                if !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                    walk(&p, out);
                }
            } else if name.ends_with(".luau") || name.ends_with(".lua") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            walk(p, &mut out);
        } else {
            out.push(p.clone());
        }
    }
    out
}

/// Check every file; print `path:line:column: message` per error. Returns the exit status: 0 clean, 1 errors.
pub fn check_paths(paths: &[PathBuf]) -> i32 {
    let files = collect(paths);
    if files.is_empty() {
        eprintln!("rohand luau check: no .lua or .luau files found");
        return 1;
    }
    let mut errors = 0;
    let mut unreadable = 0;
    for f in &files {
        let code = match fs::read_to_string(f) {
            Ok(c) => c,
            Err(e) => {
                println!("{}: could not read: {e}", f.display());
                unreadable += 1;
                continue;
            }
        };
        for e in check_source(&code) {
            println!("{}:{}:{}: {}", f.display(), e.line, e.column, e.message);
            errors += 1;
        }
    }
    let files_word = if files.len() == 1 { "file" } else { "files" };
    println!(
        "{} {files_word} checked, {errors} syntax error(s){}",
        files.len(),
        if unreadable > 0 { format!(", {unreadable} unreadable") } else { String::new() }
    );
    if errors > 0 || unreadable > 0 { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_luau_and_reports_errors() {
        let ok = "local Players = game:GetService(\"Players\")\nlocal function f(x: number): number\n\treturn x + 1\nend\nlocal t = if f(1) > 1 then 'a' else 'b'\nlocal n = 0\nn += 1\n";
        assert!(check_source(ok).is_empty(), "{:?}", check_source(ok));
        let bad = "local x = \nprint(x\n";
        let errors = check_source(bad);
        assert!(!errors.is_empty());
        assert!(errors[0].line >= 1);
    }

    #[test]
    fn walks_directories_but_skips_packages() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("Packages")).unwrap();
        fs::write(dir.path().join("src/a.luau"), "return 1").unwrap();
        fs::write(dir.path().join("Packages/b.lua"), "return 2").unwrap();
        let files = collect(&[dir.path().to_path_buf()]);
        assert_eq!(files.len(), 1);
    }
}
