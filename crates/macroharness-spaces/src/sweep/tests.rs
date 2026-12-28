use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::slice::from_ref;

use microharness_convos::lock::{Acquired, Lock};

use super::*;

const OLD: &str = "2026-10-01-100000+1100";
const HELD: &str = "2026-10-02-100000+1100";
const NEW: &str = "2026-11-15-100000+1100";

/// `path` (a file or a folder), last touched `days` ago
fn aged(path: &Path, days: u64) {
    let then = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    File::open(path).unwrap().set_modified(then).unwrap();
}

/// a file of `text` at `relative` in `root`, its folders made
fn file(root: &Path, relative: &str, text: &str, days: u64) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    aged(&path, days);
}

/// a microspace with its tmp folders: a conversation's old, held and new
/// ones, an old and a new loose entry, and the old files that keep `tmp/` in
/// git
fn microspace(root: &Path) -> PathBuf {
    let ms = root.join("ms");
    for stamp in [OLD, HELD, NEW] {
        fs::create_dir_all(ms.join(".microspace/convos").join(stamp)).unwrap();
    }
    file(&ms, &format!("tmp/{OLD}/work.txt"), "12345", 10);
    file(&ms, &format!("tmp/{HELD}/work.txt"), "held", 10);
    file(&ms, &format!("tmp/{NEW}/work.txt"), "new", 1);
    file(&ms, "tmp/old-notes/a.txt", "abc", 10);
    file(&ms, "tmp/new-notes/a.txt", "abc", 1);
    file(&ms, "tmp/.gitkeep", "", 30);
    file(&ms, "tmp/.gitignore", "*", 30);
    // a build folder is fair game: only the two names above are kept
    file(&ms, "tmp/old-build/obj", "xxxxxxxx", 30);
    // the folders, after their files (which touched them)
    for (relative, days) in [
        (format!("tmp/{OLD}"), 10),
        (format!("tmp/{HELD}"), 10),
        (format!("tmp/{NEW}"), 1),
        ("tmp/old-notes".to_owned(), 10),
        ("tmp/new-notes".to_owned(), 1),
        ("tmp/old-build".to_owned(), 30),
        ("tmp".to_owned(), 1),
    ] {
        aged(&ms.join(relative), days);
    }
    ms
}

fn hold(ms: &Path, stamp: &str) -> Lock {
    match Lock::acquire(&ms.join(".microspace/convos").join(stamp)).unwrap() {
        Acquired::Held(lock) => lock,
        Acquired::Busy => panic!("busy"),
    }
}

#[test]
fn a_dry_run_logs_what_would_go_and_removes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    let _lock = hold(&ms, HELD);
    let lines = run(from_ref(&ms), Mode::DryRun, MAX_AGE, SystemTime::now());
    let text = lines.join("\n");
    assert!(
        text.contains(&format!(
            "would remove {} (5 B)",
            ms.join("tmp").join(OLD).display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "would remove {} (3 B)",
            ms.join("tmp/old-notes").display()
        )),
        "{text}"
    );
    assert!(text.contains("(dry run)"), "{text}");
    assert!(!text.contains(".gitkeep"), "{text}");
    assert!(!text.contains(".gitignore"), "{text}");
    assert!(
        text.contains(&format!(
            "would remove {} (8 B)",
            ms.join("tmp/old-build").display()
        )),
        "{text}"
    );
    assert!(!text.contains(HELD), "{text}");
    assert!(!text.contains(NEW), "{text}");
    assert!(ms.join("tmp").join(OLD).exists());
    assert!(ms.join("tmp/old-notes").exists());
}

#[test]
fn delete_removes_the_old_and_spares_the_held_the_recent_and_the_git_files() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    let _lock = hold(&ms, HELD);
    let lines = run(from_ref(&ms), Mode::Delete, MAX_AGE, SystemTime::now());
    let text = lines.join("\n");
    assert!(
        text.contains(&format!(
            "removed {} (5 B)",
            ms.join("tmp").join(OLD).display()
        )),
        "{text}"
    );
    assert!(!text.contains("would remove"), "{text}");
    assert!(!text.contains("dry run"), "{text}");
    assert!(!ms.join("tmp").join(OLD).exists());
    assert!(!ms.join("tmp/old-notes").exists());
    assert!(ms.join("tmp").join(HELD).exists(), "a held conversation's");
    assert!(ms.join("tmp").join(NEW).exists(), "a recent one");
    assert!(ms.join("tmp/new-notes").exists());
    assert!(!ms.join("tmp/old-build").exists(), "a build folder goes");
    assert!(ms.join("tmp/.gitkeep").exists());
    assert!(ms.join("tmp/.gitignore").exists());
}

#[test]
fn a_folder_without_a_microspace_is_never_swept() {
    let root = tempfile::tempdir().unwrap();
    let plain = root.path().join("plain");
    file(&plain, "tmp/old/a.txt", "abc", 30);
    aged(&plain.join("tmp/old"), 30);
    let lines = run(from_ref(&plain), Mode::Delete, MAX_AGE, SystemTime::now());
    assert!(lines.is_empty());
    assert!(plain.join("tmp/old/a.txt").exists());
}

#[test]
fn off_sweeps_nothing_and_says_nothing() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    assert!(run(from_ref(&ms), Mode::Off, MAX_AGE, SystemTime::now()).is_empty());
    assert!(ms.join("tmp").join(OLD).exists());
}

#[test]
fn a_microspace_with_nothing_old_says_nothing() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path().join("ms");
    fs::create_dir_all(ms.join(".microspace")).unwrap();
    file(&ms, "tmp/fresh/a.txt", "abc", 0);
    assert!(run(&[ms], Mode::DryRun, MAX_AGE, SystemTime::now()).is_empty());
}

#[test]
fn the_modes_parse_by_their_names() {
    assert_eq!(Mode::parse("off"), Some(Mode::Off));
    assert_eq!(Mode::parse("dry-run"), Some(Mode::DryRun));
    assert_eq!(Mode::parse("delete"), Some(Mode::Delete));
    assert_eq!(Mode::parse("on"), None);
    assert_eq!(Mode::default(), Mode::DryRun);
    for mode in [Mode::Off, Mode::DryRun, Mode::Delete] {
        assert_eq!(Mode::parse(mode.name()), Some(mode));
    }
}

#[test]
fn a_dry_runs_record_has_every_path_and_a_summary() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    let _lock = hold(&ms, HELD);
    let swept = run_recorded(from_ref(&ms), Mode::DryRun, MAX_AGE, SystemTime::now());
    let text = swept.record.join("\n");
    assert!(
        text.contains(&format!(
            "would remove {} (5 B)",
            ms.join("tmp").join(OLD).display()
        )),
        "{text}"
    );
    assert!(
        text.contains("(dry run): would remove 3 (16 B), kept 5, failed 0"),
        "{text}"
    );
    assert!(
        ms.join("tmp").join(OLD).exists(),
        "a dry run removes nothing"
    );
}

#[test]
fn a_deletes_record_says_removed_and_the_next_sweep_finds_nothing_old() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    let _lock = hold(&ms, HELD);
    let swept = run_recorded(from_ref(&ms), Mode::Delete, MAX_AGE, SystemTime::now());
    let text = swept.record.join("\n");
    assert!(
        text.contains(&format!(
            "removed {} (5 B)",
            ms.join("tmp").join(OLD).display()
        )),
        "{text}"
    );
    assert!(!text.contains("would remove"), "{text}");
    assert!(
        text.contains(": removed 3 (16 B), kept 5, failed 0"),
        "{text}"
    );
    assert!(!ms.join("tmp").join(OLD).exists());
    // nothing is left to go
    let swept = run_recorded(from_ref(&ms), Mode::Delete, MAX_AGE, SystemTime::now());
    let again = swept.record.join("\n");
    assert!(!again.contains(OLD), "{again}");
    assert!(
        again.contains(": removed 0 (0 B), kept 5, failed 0"),
        "{again}"
    );
}

#[test]
fn the_record_has_a_summary_where_the_log_says_nothing() {
    let root = tempfile::tempdir().unwrap();
    let ms = root.path().join("ms");
    fs::create_dir_all(ms.join(".microspace")).unwrap();
    file(&ms, "tmp/fresh/a.txt", "abc", 0);
    let swept = run_recorded(from_ref(&ms), Mode::DryRun, MAX_AGE, SystemTime::now());
    assert!(swept.lines.is_empty());
    assert_eq!(swept.record.len(), 1, "{:?}", swept.record);
    assert!(
        swept.record[0].ends_with("(dry run): would remove 0 (0 B), kept 1, failed 0"),
        "{:?}",
        swept.record
    );
}

#[test]
fn sizes_are_summed_through_handles_and_shown_in_units() {
    let root = tempfile::tempdir().unwrap();
    let tmp = root.path().join("tmp");
    file(&tmp, "a/one", "12", 0);
    file(&tmp, "a/b/two", "345", 0);
    file(root.path(), "outside/big", "0123456789", 0);
    std::os::unix::fs::symlink(root.path().join("outside"), tmp.join("a/b/out")).unwrap();
    std::os::unix::fs::symlink(root.path().join("outside"), tmp.join("l")).unwrap();
    let paths = ["a", "a/one", "missing", "l"].map(|name| tmp.join(name));
    let sized = sizes(&tmp, &paths);
    let link_len = root.path().join("outside").as_os_str().len() as u64;
    assert_eq!(sized[0].bytes, 5 + link_len, "a link inside counts as itself, never what it leads to");
    assert_eq!(sized[0].link, None);
    assert_eq!(sized[1].bytes, 0, "only top-level names are sized");
    assert_eq!(sized[2].bytes, 0);
    assert_eq!(sized[3].link, Some(root.path().join("outside")));
    assert_eq!(sized[3].bytes, link_len);
    assert_eq!(human(0), "0 B");
    assert_eq!(human(1023), "1023 B");
    assert_eq!(human(1536), "1.5 KB");
    assert_eq!(human(12 * 1024 * 1024), "12.0 MB");
}

/// a link at `at` to `target`, itself last touched `days` ago
fn old_link(target: &Path, at: &Path, days: u64) {
    std::os::unix::fs::symlink(target, at).unwrap();
    let then = rustix::fs::Timespec {
        tv_sec: (SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60))
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
        tv_nsec: 0,
    };
    let times = rustix::fs::Timestamps { last_access: then, last_modification: then };
    rustix::fs::utimensat(rustix::fs::CWD, at, &times, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).unwrap();
}

/// a folder outside the microspace, with an old file in it that must survive
fn precious(root: &Path) -> PathBuf {
    let outside = root.join("outside");
    file(&outside, "precious.txt", "keep me", 30);
    aged(&outside, 30);
    outside
}

#[test]
fn a_tmp_linked_inside_the_root_is_refused_and_deletes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    file(&ms, "docs/design.md", "old", 30);
    aged(&ms.join("docs"), 30);
    fs::rename(ms.join("tmp"), ms.join("was-tmp")).unwrap();
    std::os::unix::fs::symlink(ms.join("docs"), ms.join("tmp")).unwrap();
    for mode in [Mode::DryRun, Mode::Delete] {
        let swept = run_recorded(from_ref(&ms), mode, MAX_AGE, SystemTime::now());
        let text = swept.lines.join("\n");
        assert!(ms.join("docs/design.md").exists(), "{text}");
        // one failure, with where it leads (the microspace's warning repeats the first)
        let failures: Vec<_> = swept.lines.iter().filter(|line| line.starts_with("tmp sweep: can't remove ")).collect();
        assert_eq!(failures.len(), 1, "said once: {text}");
        assert!(failures[0].contains("is a link to"), "{text}");
        assert!(text.contains("can't remove 1 path, the first"), "{text}");
        assert!(text.contains(&ms.join("docs").display().to_string()), "{text}");
        assert!(text.contains("failed 1"), "{text}");
        assert!(swept.record.join("\n").contains("is a link to"));
    }
}

#[test]
fn a_link_swapped_in_between_open_and_removal_deletes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    let outside = precious(root.path());
    let target = outside.clone();
    BETWEEN.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move |dir: &Path| {
            let at = dir.join("tmp/old-notes");
            fs::remove_dir_all(&at).unwrap();
            old_link(&target, &at, 30);
        }));
    });
    let lines = run(from_ref(&ms), Mode::Delete, MAX_AGE, SystemTime::now());
    BETWEEN.with(|hook| *hook.borrow_mut() = None);
    let text = lines.join("\n");
    assert!(outside.join("precious.txt").exists(), "{text}");
    assert!(fs::symlink_metadata(ms.join("tmp/old-notes")).is_err(), "the link itself is unlinked");
    assert!(text.contains("a link was unlinked, its target left alone"), "{text}");
    assert!(text.contains(&format!("led to {}", outside.display())), "{text}");
    assert!(text.contains("links unlinked 1"), "{text}");
}

#[test]
fn a_linked_microspace_root_is_swept_through_its_realpath() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    let via = root.path().join("via");
    std::os::unix::fs::symlink(&ms, &via).unwrap();
    let lines = run(from_ref(&via), Mode::Delete, MAX_AGE, SystemTime::now());
    let text = lines.join("\n");
    assert!(!ms.join("tmp").join(OLD).exists(), "{text}");
    assert!(!ms.join("tmp/old-notes").exists(), "{text}");
    assert!(ms.join("tmp").join(NEW).exists());
    assert!(ms.join("tmp/.gitkeep").exists());
    assert!(text.contains(&format!("removed {} (5 B)", via.join("tmp").join(OLD).display())), "{text}");
    assert!(!text.contains("failed 1"), "{text}");
}

#[test]
fn macos_own_links_are_never_followed() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    for name in ["etc", "var", "tmp"] {
        old_link(&Path::new("/").join(name), &ms.join("tmp").join(format!("to-{name}")), 30);
    }
    let dry = run(from_ref(&ms), Mode::DryRun, MAX_AGE, SystemTime::now()).join("\n");
    assert!(dry.contains("to-etc (a link to /etc: unlinked, not followed)"), "{dry}");
    let text = run(from_ref(&ms), Mode::Delete, MAX_AGE, SystemTime::now()).join("\n");
    for name in ["etc", "var", "tmp"] {
        assert!(fs::symlink_metadata(ms.join("tmp").join(format!("to-{name}"))).is_err(), "{text}");
        assert!(text.contains(&format!("led to /{name}")), "{text}");
    }
    assert!(Path::new("/etc/hosts").exists());
    assert!(text.contains("links unlinked 3"), "{text}");
    // the whole `tmp/` a link to one of them: refused, nothing made or removed
    let other = microspace(&root.path().join("other"));
    fs::remove_dir_all(other.join("tmp")).unwrap();
    std::os::unix::fs::symlink("/etc", other.join("tmp")).unwrap();
    let text = run(from_ref(&other), Mode::Delete, MAX_AGE, SystemTime::now()).join("\n");
    assert!(text.contains("is a link to /etc"), "{text}");
    assert!(text.contains("removed 0"), "{text}");
}

#[test]
fn a_link_named_like_a_stamp_is_unlinked_not_followed() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    let outside = precious(root.path());
    let stamp = "2026-09-01-100000+1100";
    fs::create_dir_all(ms.join(".microspace/convos").join(stamp)).unwrap();
    old_link(&outside, &ms.join("tmp").join(stamp), 30);
    let text = run(from_ref(&ms), Mode::Delete, MAX_AGE, SystemTime::now()).join("\n");
    assert!(outside.join("precious.txt").exists(), "{text}");
    assert!(fs::symlink_metadata(ms.join("tmp").join(stamp)).is_err(), "{text}");
    assert!(text.contains(&format!("led to {}", outside.display())), "{text}");
}

#[test]
fn a_name_with_control_characters_is_logged_escaped() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    file(&ms, "tmp/evil\u{1b}[2Jname", "x", 30);
    let text = run(from_ref(&ms), Mode::DryRun, MAX_AGE, SystemTime::now()).join("\n");
    assert!(!text.contains('\u{1b}'), "{text}");
    assert!(text.contains("evil\\u{1b}[2Jname"), "{text}");
}

#[test]
fn a_reason_has_its_controls_separators_and_bidi_escaped_but_not_its_escapes() {
    let reason = "a\u{1b}b\u{2028}c\u{202e}d\u{2066}e \\' \"f\"";
    let escaped = controls_escaped(reason);
    assert_eq!(escaped, "a\\u{1b}b\\u{2028}c\\u{202e}d\\u{2066}e \\' \"f\"");
}

#[test]
fn only_an_entry_directly_in_tmp_is_sized() {
    let root = tempfile::tempdir().unwrap();
    let tmp = root.path().join("tmp");
    file(&tmp, "a", "12345", 0);
    file(root.path(), "elsewhere/a", "1", 0);
    let sized = sizes(&tmp, &[tmp.join("a"), root.path().join("elsewhere/a")]);
    assert_eq!(sized[0].bytes, 5);
    assert_eq!(sized[1].bytes, 0, "not its top-level namesake");
}

#[test]
fn an_agents_store_is_read_as_the_convos_one_is() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    fs::rename(ms.join(".microspace/convos"), ms.join(".microspace/agents")).unwrap();
    let _lock = match Lock::acquire(&ms.join(".microspace/agents").join(HELD)).unwrap() {
        Acquired::Held(lock) => lock,
        Acquired::Busy => panic!("busy"),
    };
    run(from_ref(&ms), Mode::Delete, MAX_AGE, SystemTime::now());
    assert!(!ms.join("tmp").join(OLD).exists());
    assert!(ms.join("tmp").join(HELD).exists(), "a held agent's");
    assert!(ms.join("tmp").join(NEW).exists());
}

/// `tmp/<name>/inner/a.txt`, a month old, with `inner` read-only: the file can't be removed
fn locked(ms: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    file(ms, &format!("tmp/{name}/inner/a.txt"), "x", 30);
    let inner = ms.join("tmp").join(name).join("inner");
    aged(&inner, 30);
    aged(&ms.join("tmp").join(name), 30);
    fs::set_permissions(&inner, fs::Permissions::from_mode(0o555)).unwrap();
    inner
}

/// the folders `locked` made read-only, writable again when it drops (a panic too), before their temp
/// folder goes: no read-only folder is left behind
struct Unlock(Vec<PathBuf>);

impl Drop for Unlock {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        for inner in &self.0 {
            let _ = fs::set_permissions(inner, fs::Permissions::from_mode(0o755));
        }
    }
}

#[test]
fn the_paths_that_cant_go_are_one_warning_per_microspace_and_each_path_is_debug() {
    let root = tempfile::tempdir().unwrap();
    let ms = microspace(root.path());
    let _lock = hold(&ms, HELD);
    // declared after `root`, so it drops first
    let _unlock = Unlock(
        ["locked-1", "locked-2", "locked-3"]
            .iter()
            .map(|name| locked(&ms, name))
            .collect(),
    );
    let swept = run_recorded(from_ref(&ms), Mode::Delete, MAX_AGE, SystemTime::now());
    let at = |wanted: Level| -> Vec<&String> {
        swept.record.iter().filter(|line| level(line) == wanted).collect()
    };
    let failures: Vec<_> = swept
        .record
        .iter()
        .filter(|line| line.starts_with("tmp sweep: can't remove "))
        .collect();
    assert!(failures.len() >= 3, "{:?}", swept.record);
    let warnings = at(Level::Warn);
    assert_eq!(warnings.len(), 1, "{:?}", swept.record);
    assert!(
        warnings[0].contains(&format!("can't remove {} paths", failures.len())),
        "{warnings:?}"
    );
    assert!(warnings[0].contains(&ms.display().to_string()), "{warnings:?}");
    for line in failures {
        assert_eq!(level(line), Level::Debug, "{line}");
    }
    let removed = format!("tmp sweep: removed {}", ms.join("tmp").join(OLD).display());
    let removed = swept.record.iter().find(|line| line.starts_with(&removed)).unwrap();
    assert_eq!(level(removed), Level::Debug);
    let summary = swept.record.last().unwrap();
    assert!(summary.starts_with("tmp sweep of "), "{summary}");
    assert_eq!(level(summary), Level::Info);
    // the summary stays the last of the log's lines (the chore's detail)
    assert_eq!(swept.lines.last(), Some(summary));
}

#[test]
fn the_start_the_end_a_dry_runs_paths_and_the_links_are_at_their_levels() {
    assert_eq!(level("tmp sweep started, mode delete"), Level::Info);
    assert_eq!(level("tmp sweep finished"), Level::Info);
    // what a dry run would remove is its point: shown at info
    assert_eq!(level("tmp sweep: would remove /ms/tmp/x (3 B)"), Level::Info);
    assert_eq!(
        level("tmp sweep: a link was unlinked, its target left alone: /ms/tmp/x led to /etc"),
        Level::Info
    );
}
