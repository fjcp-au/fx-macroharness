use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use microprotocol_util::workdir;

use super::*;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn set(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|path| (*path).to_owned()).collect()
}

/// a folder with an empty `.git` folder: a repository to `repo_of`
fn fake_repo(path: &Path) {
    fs::create_dir_all(path.join(".git")).unwrap();
}

#[test]
fn a_read_names_each_ignored_folder_once_and_each_ignored_file() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q"]);
    fs::write(repo.join(".gitignore"), "*.log\ntarget/\n").unwrap();
    fs::create_dir_all(repo.join("target/debug")).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    for file in ["a.md", "x.log", "target/debug/big", "src/y.log", "src/main.rs"] {
        fs::write(repo.join(file), "x").unwrap();
    }
    assert_eq!(read(repo), set(&["src/y.log", "target/", "x.log"]));
}

#[test]
fn a_read_that_fails_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read(&dir.path().join("gone")), BTreeSet::new());
}

/// cs-macs-1: a repository's own `core.fsmonitor` is a command git runs for
/// `ls-files`; the read turns it off
#[test]
fn a_repositorys_own_config_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let marker = dir.path().join("ran");
    let hook = dir.path().join("monitor.sh");
    fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["config", "core.fsmonitor", hook.to_str().unwrap()]);
    fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
    fs::write(repo.join("x.log"), "x").unwrap();
    // the danger is real: a plain `ls-files` runs it
    git(&repo, &["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"]);
    assert!(marker.exists(), "a plain ls-files ran no fsmonitor");
    fs::remove_file(&marker).unwrap();
    assert_eq!(read(&repo), set(&["x.log"]));
    assert!(!marker.exists(), "the repository's fsmonitor ran");
}

#[test]
fn git_is_pointed_at_nothing_else() {
    let git = command(Path::new("/r"));
    let envs: Vec<(&OsStr, Option<&OsStr>)> = git.get_envs().collect();
    for name in POINTERS {
        assert!(envs.contains(&(OsStr::new(name), None)), "{name} kept");
    }
    assert!(envs.contains(&(OsStr::new("GIT_CONFIG_NOSYSTEM"), Some(OsStr::new("1")))));
    let args: Vec<&OsStr> = git.get_args().collect();
    assert_eq!(
        args,
        [
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
            "/r",
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory"
        ]
    );
}

#[test]
fn the_repository_is_the_nearest_folder_with_a_git() {
    let dir = tempfile::tempdir().unwrap();
    let outer = dir.path().join("outer");
    let inner = outer.join("inner");
    fs::create_dir_all(inner.join("src/deep")).unwrap();
    fake_repo(&outer);
    // a worktree's `.git` is a file
    fs::write(inner.join(".git"), "gitdir: elsewhere").unwrap();
    assert_eq!(repo_of(&inner.join("src/deep")), Some(inner.clone()));
    assert_eq!(repo_of(&inner), Some(inner));
    assert_eq!(repo_of(&outer.join("other")), Some(outer));
}

#[test]
fn keyed_from_the_macrospace_root_and_only_inside_it() {
    let root = Path::new("/m");
    let key = |path: &Path| workdir::relative(root, path);
    let ignored = set(&["target/", "x.log"]);
    assert_eq!(keyed(Path::new("/m/ms"), &ignored, key), set(&["ms/target", "ms/x.log"]));
    // a repository above the macrospace root: only what is inside it, and
    // never the root itself
    let above = set(&["m/", "m/tmp/", "other/", "y.log"]);
    assert_eq!(keyed(Path::new("/"), &above, key), set(&["tmp"]));
    // an anonymous harness keys by the absolute path
    let absolute = |path: &Path| path.to_str().map(str::to_owned);
    assert_eq!(
        keyed(Path::new("/a/notes"), &ignored, absolute),
        set(&["/a/notes/target", "/a/notes/x.log"])
    );
}

#[test]
fn a_repository_is_read_once_and_kept() {
    let mut cache = IgnoredCache::default();
    let repo = Path::new("/r");
    assert!(cache.wanted(repo));
    assert!(!cache.wanted(repo), "read twice");
    assert_eq!(cache.ignored(repo), None, "hidden before git answered");
    assert_eq!(
        cache.found(repo, 0, set(&["target/"])),
        Found {
            changed: true,
            again: false
        }
    );
    assert_eq!(cache.ignored(repo), Some(&set(&["target/"])));
    assert!(!cache.wanted(repo), "read again with no change");
}

#[test]
fn a_change_in_the_repository_reads_it_again_but_not_one_in_git_or_an_ignored_folder() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("r");
    fs::create_dir_all(repo.join("target/debug")).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    fake_repo(&repo);
    let mut cache = IgnoredCache::default();
    // a repository nobody asked about is not followed
    assert_eq!(cache.changed(&repo.join("src/a.rs")), None);
    assert!(cache.wanted(&repo));
    cache.found(&repo, 0, set(&["target/"]));
    assert_eq!(cache.changed(&repo.join(".git/index")), None);
    assert_eq!(cache.changed(&repo.join(".git")), None);
    assert_eq!(cache.changed(&repo.join("target/debug/big")), None);
    assert_eq!(cache.changed(&repo.join("target/debug")), None);
    // the ignored folder itself may go, and with it the answer
    assert_eq!(cache.changed(&repo.join("target")), Some(repo.clone()));
    // the last answer stands while the new one is read
    assert_eq!(cache.ignored(&repo), Some(&set(&["target/"])));
    // a change while it reads: read again when it answers
    assert_eq!(cache.changed(&repo.join("src/a.rs")), None);
    assert_eq!(
        cache.found(&repo, 0, set(&["target/"])),
        Found {
            changed: false,
            again: true
        }
    );
    // and again while that one reads
    assert_eq!(cache.changed(&repo.join("src/b.rs")), None, "read while reading");
    assert_eq!(
        cache.found(&repo, 0, BTreeSet::new()),
        Found {
            changed: true,
            again: true
        }
    );
    assert_eq!(
        cache.found(&repo, 0, BTreeSet::new()),
        Found {
            changed: false,
            again: false
        }
    );
    assert_eq!(cache.changed(&repo.join(".gitignore")), Some(repo.clone()));
    cache.found(&repo, 0, BTreeSet::new());
    // the repository's own patterns, the one file in `.git` that counts
    fs::create_dir_all(repo.join(".git/info")).unwrap();
    assert_eq!(cache.changed(&repo.join(".git/info/exclude")), Some(repo));
}

#[test]
fn an_answer_after_a_clear_is_dropped() {
    let mut cache = IgnoredCache::default();
    let repo = Path::new("/r");
    let before = cache.generation();
    assert!(cache.wanted(repo));
    cache.clear();
    let dropped = Found {
        changed: false,
        again: false,
    };
    assert_eq!(cache.found(repo, before, set(&["target/"])), dropped);
    assert_eq!(cache.ignored(repo), None);
    let after = cache.generation();
    assert!(cache.wanted(repo), "asked again once cleared");
    // the old read answers while the new one runs: still dropped
    assert_eq!(cache.found(repo, before, set(&["old/"])), dropped);
    assert_eq!(cache.ignored(repo), None);
    assert!(!cache.wanted(repo), "the new read still runs");
    assert!(cache.found(repo, after, set(&["target/"])).changed);
    assert_eq!(cache.ignored(repo), Some(&set(&["target/"])));
}
