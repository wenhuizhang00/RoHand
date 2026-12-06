//! Per-turn snapshots of the working directory, for `/undo` and `/diff`.
//!
//! Every folder worked in has one private git repository under `~/.rohand/snapshots/`, shared by all its sessions:
//! its work tree is the folder, and before every message the current files are committed there; `/undo` compares
//! that checkpoint with the files now and restores what the turn changed. A session keeps only the list of its own
//! checkpoints (`snapshots.json`). In a git repository the private one borrows the project's object store
//! (`objects/info/alternates`), so files the project has committed are not stored again. Nothing is ever written to
//! the project's own repository, index or branches. Files the project's .gitignore excludes are not snapshotted.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::util;

const TIMEOUT: Duration = Duration::from_secs(30);
/// Larger files (data, media, built places) are left out, and what can be made again; once out, out for good.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const ALWAYS_LEFT_OUT: [&str; 15] = [
    "node_modules/",
    ".venv/",
    "venv/",
    "__pycache__/",
    "*.pyc",
    ".mypy_cache/",
    ".pytest_cache/",
    ".ruff_cache/",
    ".tox/",
    ".DS_Store",
    "target/",
    "Packages/",
    "DevPackages/",
    "ServerPackages/",
    "*.lock.tmp",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub commit: String,
    pub label: String,
    pub time: f64,
    #[serde(default)]
    pub owner: String,
}

/// One changed file: `A` added, `M` modified, `D` deleted since a checkpoint.
pub type Change = (String, String);

#[derive(Debug, Clone, Default)]
pub struct FileStat {
    pub path: String,
    pub status: String,
    pub added: u64,
    pub deleted: u64,
    pub binary: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Diff {
    pub files: Vec<FileStat>,
    pub patch: String,
    pub cut: bool,
}

pub struct Snapshots {
    pub git_dir: PathBuf,
    index: PathBuf,
    workdir: PathBuf,
    owner: String,
    /// Why undo is unavailable here, if it is.
    pub disabled: Option<String>,
    pub left_out: usize,
}

/// The folder's snapshot repository, shared by every session that works in it.
pub fn store_for(workdir: &Path) -> PathBuf {
    let resolved = workdir.canonicalize().unwrap_or_else(|_| workdir.to_path_buf());
    let key = &util::sha_hex(resolved.to_string_lossy().as_bytes())[..16];
    let name = resolved.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "root".into());
    util::home().join("snapshots").join(format!("{name}-{key}"))
}

/// A path as a gitignore pattern that matches only itself.
fn literal(path: &str) -> String {
    let mut out: String =
        path.chars().map(|c| if "*?[]\\!#".contains(c) { format!("\\{c}") } else { c.to_string() }).collect();
    if out.ends_with(' ') {
        out.pop();
        out.push_str("\\ ");
    }
    out
}

/// Git without the inherited GIT_* environment, and never running a command the project's config names.
fn git_command() -> Command {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(k);
        }
    }
    cmd.args(["-c", "core.fsmonitor=false", "-c", "core.quotePath=false"]);
    cmd
}

/// Run *cmd* to completion within the timeout, reading its output as it comes.
fn run(mut cmd: Command) -> Result<(bool, String, String), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { "git is not installed".to_string() } else { e.to_string() }
    })?;
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_end(&mut s);
        }
        s
    });
    let t_err = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_end(&mut s);
        }
        s
    });
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("snapshot took longer than {}s (too many files?)", TIMEOUT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let stdout = String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
    Ok((status.success(), stdout, stderr))
}

fn pairs(out: &str) -> Vec<Change> {
    let parts: Vec<&str> = out.split('\0').filter(|p| !p.is_empty()).collect();
    parts.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0].to_string(), c[1].to_string())).collect()
}

/// One git at a time in a snapshot repository, across processes (the lock is released when the file closes).
struct Lock {
    _file: fs::File,
}

impl Lock {
    fn take(git_dir: &Path) -> Result<Lock, String> {
        fs::create_dir_all(git_dir).map_err(|e| e.to_string())?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(git_dir.join("rohand.lock"))
            .map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            unsafe {
                libc::flock(file.as_raw_fd(), libc::LOCK_EX);
            }
        }
        Ok(Lock { _file: file })
    }
}

impl Snapshots {
    pub fn new(session_dir: &Path, workdir: &Path) -> Snapshots {
        Snapshots::with_store(session_dir, workdir, store_for(workdir))
    }

    /// Snapshots kept in *git_dir* rather than the folder's usual store.
    pub fn with_store(session_dir: &Path, workdir: &Path, git_dir: PathBuf) -> Snapshots {
        let mut s = Snapshots {
            git_dir,
            index: session_dir.join("snapshots.json"),
            workdir: workdir.to_path_buf(),
            owner: session_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            disabled: None,
            left_out: 0,
        };
        let resolved = workdir.canonicalize().unwrap_or_else(|_| workdir.to_path_buf());
        let home = dirs::home_dir().and_then(|h| h.canonicalize().ok());
        if Some(&resolved) == home.as_ref() || resolved == Path::new("/") {
            s.disabled = Some(format!("undo is off when working directly in {}", workdir.display()));
        }
        s
    }

    fn git(&self, args: &[&str]) -> Result<String, String> {
        let mut cmd = git_command();
        cmd.arg(format!("--git-dir={}", self.git_dir.display()))
            .arg(format!("--work-tree={}", self.workdir.display()))
            .args(["-c", "user.name=rohand", "-c", "user.email=rohand@localhost", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&self.workdir);
        let (ok, out, err) = run(cmd)?;
        if !ok {
            let text = if err.trim().is_empty() { out } else { err };
            return Err(util::clip(text.trim(), 500).to_string());
        }
        Ok(out)
    }

    pub fn entries(&self) -> Vec<Entry> {
        util::read_json(&self.index).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
    }

    fn save(&self, entries: &[Entry]) {
        let _ = util::write_json(&self.index, &entries);
    }

    /// In a git repository: read the project's objects instead of storing a copy (never written to).
    fn borrow_objects(&self) {
        let mut cmd = git_command();
        cmd.args(["rev-parse", "--git-common-dir"]).current_dir(&self.workdir);
        let Ok((true, out, _)) = run(cmd) else { return };
        let common = out.trim();
        if common.is_empty() {
            return;
        }
        let objects = self.workdir.join(common).join("objects");
        let Ok(objects) = objects.canonicalize() else { return };
        let mine = self.git_dir.join("objects").canonicalize().unwrap_or_else(|_| self.git_dir.join("objects"));
        if objects.is_dir() && objects != mine {
            let info = self.git_dir.join("objects").join("info");
            if fs::create_dir_all(&info).is_ok() {
                let _ = fs::write(info.join("alternates"), format!("{}\n", objects.display()));
            }
        }
    }

    fn has_commit(&self, path: &str) -> bool {
        let mut cmd = git_command();
        cmd.args(["rev-parse", "--verify", "-q", "HEAD"]).current_dir(self.workdir.join(path));
        matches!(run(cmd), Ok((true, _, _)))
    }

    /// Untracked files over the size limit are excluded for good; returns the nested repositories not yet included.
    fn leave_out_large(&mut self) -> Result<Vec<String>, String> {
        let mut big = Vec::new();
        let mut nested = Vec::new();
        for path in self.git(&["ls-files", "--others", "--exclude-standard", "-z"])?.split('\0') {
            if path.is_empty() {
                continue;
            }
            if path.ends_with('/') {
                nested.push(path.to_string());
                continue;
            }
            if fs::metadata(self.workdir.join(path)).map(|m| m.len() > MAX_FILE_BYTES).unwrap_or(false) {
                big.push(path.to_string());
            }
        }
        if !big.is_empty() {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.git_dir.join("info").join("exclude"))
                .map_err(|e| e.to_string())?;
            for p in &big {
                let _ = writeln!(f, "/{}", literal(p));
            }
        }
        self.left_out += big.len();
        Ok(nested)
    }

    fn commit(&mut self, message: &str) -> Result<String, String> {
        let _lock = Lock::take(&self.git_dir)?;
        if !self.git_dir.join("HEAD").exists() {
            self.git(&["init", "-q"])?;
            let info = self.git_dir.join("info");
            fs::create_dir_all(&info).map_err(|e| e.to_string())?;
            let mut f =
                OpenOptions::new().create(true).append(true).open(info.join("exclude")).map_err(|e| e.to_string())?;
            let _ = writeln!(f, "{}", ALWAYS_LEFT_OUT.join("\n"));
            let resolved = self.workdir.canonicalize().unwrap_or_else(|_| self.workdir.clone());
            let _ = fs::write(self.git_dir.join("workdir"), format!("{}\n", resolved.display()));
            self.borrow_objects();
        }
        // A nested repository with no commit yet cannot be a gitlink; it is skipped until it has one.
        let unborn: Vec<String> = self.leave_out_large()?.into_iter().filter(|p| !self.has_commit(p)).collect();
        let excludes: Vec<String> =
            unborn.iter().map(|p| format!(":(exclude,literal){}", p.trim_end_matches('/'))).collect();
        let mut args = vec!["add", "-A", "--", "."];
        args.extend(excludes.iter().map(String::as_str));
        self.git(&args)?;
        self.git(&["commit", "-q", "--allow-empty", "--no-verify", "-m", message])?;
        Ok(self.git(&["rev-parse", "HEAD"])?.trim().to_string())
    }

    /// Record the files as they are before a turn. Returns the commit, or None when undo is unavailable.
    pub fn checkpoint(&mut self, label: &str) -> Option<String> {
        if self.disabled.is_some() {
            return None;
        }
        let label = util::clip(label, 200).to_string();
        match self.commit(&format!("before: {label}")) {
            Ok(commit) => {
                let mut entries = self.entries();
                entries.push(Entry { commit: commit.clone(), label, time: util::now(), owner: self.owner.clone() });
                self.save(&entries);
                Some(commit)
            }
            Err(e) => {
                self.disabled = Some(format!("undo is off for this session: {e}"));
                None
            }
        }
    }

    /// Every file that differs between *commit* and the files now.
    pub fn changes_since(&mut self, commit: &str) -> Result<Vec<Change>, String> {
        let now = self.commit("now")?;
        Ok(pairs(&self.git(&["diff", "--name-status", "--no-renames", "-z", commit, &now])?))
    }

    /// What changed between *commit* and the files now: each file with its status and line counts, and the patch.
    pub fn diff(&mut self, commit: &str, path: Option<&str>, max_chars: usize) -> Result<Diff, String> {
        let now = self.commit("now")?;
        let mut spec = vec![commit, now.as_str()];
        if let Some(p) = path {
            spec.extend(["--", p]);
        }
        let mut status_args = vec!["diff", "--name-status", "--no-renames", "-z"];
        status_args.extend(&spec);
        let status: std::collections::HashMap<String, String> =
            pairs(&self.git(&status_args)?).into_iter().map(|(s, p)| (p, s)).collect();
        let mut numstat_args = vec!["diff", "--numstat", "--no-renames", "-z"];
        numstat_args.extend(&spec);
        let mut files = Vec::new();
        for row in self.git(&numstat_args)?.split('\0') {
            let mut cols = row.splitn(3, '\t');
            let (Some(a), Some(d), Some(p)) = (cols.next(), cols.next(), cols.next()) else { continue };
            if p.is_empty() {
                continue;
            }
            files.push(FileStat {
                path: p.to_string(),
                status: status.get(p).cloned().unwrap_or_else(|| "M".into()),
                added: a.parse().unwrap_or(0),
                deleted: d.parse().unwrap_or(0),
                binary: a == "-",
            });
        }
        let mut patch_args = vec!["diff", "--no-renames", "--no-color", "--no-ext-diff", "--unified=3"];
        patch_args.extend(&spec);
        let patch = self.git(&patch_args)?;
        let cut = patch.chars().count() > max_chars;
        Ok(Diff { files, patch: util::clip(&patch, max_chars).to_string(), cut })
    }

    /// Restore the files to the last checkpoint and drop it. Returns (checkpoint, changes undone), or None.
    pub fn undo(&mut self) -> Result<Option<(Entry, Vec<Change>)>, String> {
        let mut entries = self.entries();
        let Some(last) = entries.pop() else { return Ok(None) };
        let changes = self.restore(&last.commit, None)?;
        self.save(&entries);
        Ok(Some((last, changes)))
    }

    /// Drop the last checkpoint without restoring anything (it recorded no change).
    pub fn drop_last(&self) {
        let mut entries = self.entries();
        entries.pop();
        self.save(&entries);
    }

    /// Gitlinks save commit IDs, not the repositories a directory replacement would erase.
    fn check_restore(&self, changes: &[Change]) -> Result<(), String> {
        let refuse = |dir: &Path| -> Result<(), String> {
            if fs::symlink_metadata(dir.join(".git")).is_ok() {
                let rel = dir.strip_prefix(&self.workdir).unwrap_or(dir).display().to_string();
                return Err(format!(
                    "Cannot restore files: nested Git repository at {rel}. The checkpoint does not contain its files or \
                     history. No files were changed; checkpoints were kept."
                ));
            }
            Ok(())
        };
        let mut checked: HashSet<PathBuf> = HashSet::new();
        for (_, path) in changes {
            let target = self.workdir.join(path);
            for parent in target.ancestors().skip(1) {
                if parent == self.workdir || !checked.insert(parent.to_path_buf()) {
                    break;
                }
                refuse(parent)?;
            }
            let is_dir = fs::symlink_metadata(&target).map(|m| m.is_dir()).unwrap_or(false);
            if is_dir {
                let mut stack = vec![target.clone()];
                while let Some(dir) = stack.pop() {
                    refuse(&dir)?;
                    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
                        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                            stack.push(entry.path());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn restore(&mut self, commit: &str, changes: Option<Vec<Change>>) -> Result<Vec<Change>, String> {
        let changes = match changes {
            Some(c) => c,
            None => self.changes_since(commit)?,
        };
        self.check_restore(&changes)?;
        let mut to_checkout: Vec<String> = Vec::new();
        for (status, path) in &changes {
            let target = self.workdir.join(path);
            let meta = fs::symlink_metadata(&target).ok();
            if status == "A" {
                match meta {
                    Some(m) if m.is_dir() => {
                        let _ = fs::remove_dir_all(&target);
                    }
                    Some(_) => {
                        let _ = fs::remove_file(&target);
                    }
                    None => {}
                }
                let mut parent = target.parent().map(Path::to_path_buf);
                while let Some(p) = parent {
                    if p == self.workdir || fs::read_dir(&p).map(|mut d| d.next().is_some()).unwrap_or(true) {
                        break;
                    }
                    let _ = fs::remove_dir(&p);
                    parent = p.parent().map(Path::to_path_buf);
                }
            } else {
                if meta.is_some_and(|m| m.is_dir()) {
                    let _ = fs::remove_dir_all(&target);
                }
                to_checkout.push(path.clone());
            }
        }
        for batch in to_checkout.chunks(200) {
            let _lock = Lock::take(&self.git_dir)?;
            let mut args = vec!["checkout", commit, "--"];
            args.extend(batch.iter().map(String::as_str));
            self.git(&args)?;
        }
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_patterns_match_only_themselves() {
        assert_eq!(literal("a*b?.png"), "a\\*b\\?.png");
        assert_eq!(literal("ends "), "ends\\ ");
    }

    #[test]
    fn pairs_read_nul_separated_status() {
        assert_eq!(pairs("M\0a.txt\0A\0b c.txt\0"), vec![("M".into(), "a.txt".into()), ("A".into(), "b c.txt".into())]);
    }
}
