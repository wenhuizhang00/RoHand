//! /undo snapshots against real git, in temporary folders.

use std::fs;
use std::path::Path;
use std::process::Command;

use rohand::snapshots::Snapshots;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).env_remove("GIT_CONFIG_COUNT").output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct Folder {
    _tmp: tempfile::TempDir,
    work: std::path::PathBuf,
    session: std::path::PathBuf,
    store: std::path::PathBuf,
}

fn folder() -> Folder {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("game");
    let session = tmp.path().join("session");
    fs::create_dir_all(work.join("src")).unwrap();
    fs::create_dir_all(&session).unwrap();
    fs::write(work.join("src/Spawner.luau"), "return 1\n").unwrap();
    fs::write(work.join("default.project.json"), "{}\n").unwrap();
    let store = tmp.path().join("store");
    Folder { _tmp: tmp, work, session, store }
}

impl Folder {
    fn snaps(&self) -> Snapshots {
        Snapshots::with_store(&self.session, &self.work, self.store.clone())
    }
}

#[test]
fn undo_restores_modified_deleted_and_removes_added_files() {
    let f = folder();
    let mut s = f.snaps();
    let commit = s.checkpoint("make the spawner faster").expect("a checkpoint");
    fs::write(f.work.join("src/Spawner.luau"), "return 2\n").unwrap();
    fs::remove_file(f.work.join("default.project.json")).unwrap();
    fs::create_dir_all(f.work.join("src/new")).unwrap();
    fs::write(f.work.join("src/new/Extra.luau"), "x").unwrap();
    let mut changes = s.changes_since(&commit).unwrap();
    changes.sort();
    assert_eq!(
        changes,
        vec![
            ("A".to_string(), "src/new/Extra.luau".to_string()),
            ("D".to_string(), "default.project.json".to_string()),
            ("M".to_string(), "src/Spawner.luau".to_string()),
        ]
    );
    let (entry, done) = s.undo().unwrap().unwrap();
    assert_eq!(entry.label, "make the spawner faster");
    assert_eq!(done.len(), 3);
    assert_eq!(fs::read_to_string(f.work.join("src/Spawner.luau")).unwrap(), "return 1\n");
    assert!(f.work.join("default.project.json").is_file());
    assert!(!f.work.join("src/new").exists(), "an added folder left empty is removed too");
    assert!(s.entries().is_empty(), "the checkpoint is used up");
}

#[test]
fn two_undos_go_back_two_turns() {
    let f = folder();
    let mut s = f.snaps();
    s.checkpoint("first").unwrap();
    fs::write(f.work.join("src/Spawner.luau"), "return 2\n").unwrap();
    s.checkpoint("second").unwrap();
    fs::write(f.work.join("src/Spawner.luau"), "return 3\n").unwrap();
    s.undo().unwrap().unwrap();
    assert_eq!(fs::read_to_string(f.work.join("src/Spawner.luau")).unwrap(), "return 2\n");
    s.undo().unwrap().unwrap();
    assert_eq!(fs::read_to_string(f.work.join("src/Spawner.luau")).unwrap(), "return 1\n");
    assert!(s.undo().unwrap().is_none());
}

#[test]
fn snapshots_never_touch_the_projects_own_repository() {
    let f = folder();
    git(&f.work, &["init", "-q"]);
    git(&f.work, &["-c", "user.name=t", "-c", "user.email=t@t", "add", "-A"]);
    git(
        &f.work,
        &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"],
    );
    let head = git(&f.work, &["rev-parse", "HEAD"]);
    let index = fs::read(f.work.join(".git/index")).unwrap();
    let mut s = f.snaps();
    let commit = s.checkpoint("edit").unwrap();
    fs::write(f.work.join("src/Spawner.luau"), "return 9\n").unwrap();
    s.undo().unwrap();
    assert_eq!(git(&f.work, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(f.work.join(".git/index")).unwrap(), index, "the project's index is untouched");
    assert!(git(&f.work, &["status", "--porcelain"]).is_empty());
    let alternates = fs::read_to_string(f.store.join("objects/info/alternates")).unwrap();
    assert!(
        alternates.trim().ends_with(".git/objects"),
        "the project's objects are borrowed, not copied: {alternates}"
    );
    assert!(!commit.is_empty());
}

#[test]
fn large_files_are_left_out_and_stay_out() {
    let f = folder();
    fs::write(f.work.join("big.rbxl"), vec![b'x'; 2 * 1024 * 1024]).unwrap();
    let mut s = f.snaps();
    let commit = s.checkpoint("turn").unwrap();
    fs::write(f.work.join("big.rbxl"), vec![b'y'; 2 * 1024 * 1024]).unwrap();
    assert!(s.changes_since(&commit).unwrap().is_empty(), "a large file is not tracked, so undo leaves it alone");
    assert_eq!(s.left_out, 1);
}

#[test]
fn a_diff_names_files_as_they_are() {
    let f = folder();
    let mut s = f.snaps();
    let commit = s.checkpoint("turn").unwrap();
    fs::write(f.work.join("说明.md"), "新的\n").unwrap();
    fs::write(f.work.join("src/Spawner.luau"), "return 1\nreturn 2\n").unwrap();
    let d = s.diff(&commit, None, 100_000).unwrap();
    let names: Vec<&str> = d.files.iter().map(|x| x.path.as_str()).collect();
    assert!(names.contains(&"说明.md"), "{names:?}");
    let spawner = d.files.iter().find(|x| x.path == "src/Spawner.luau").unwrap();
    assert_eq!((spawner.added, spawner.deleted), (1, 0));
    assert!(d.patch.contains("+return 2"));
    let only = s.diff(&commit, Some("src"), 100_000).unwrap();
    assert_eq!(only.files.len(), 1);
}

#[test]
fn undo_is_off_in_the_home_directory() {
    let home = dirs::home_dir().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let s = Snapshots::with_store(tmp.path(), &home, tmp.path().join("store"));
    assert!(s.disabled.as_deref().is_some_and(|d| d.contains("undo is off")));
}
