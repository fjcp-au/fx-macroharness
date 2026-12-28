//! The tmp sweeps through the hub (`hub::sweep`, over `macroharness_spaces::sweep`): at
//! the start, over the microspaces under the root, logged line by line; the
//! mode says whether anything is deleted; off, nothing runs.

use std::fs::File;
use std::sync::Arc;
use std::time::SystemTime;

use super::*;
use macroharness_spaces::sweep::Mode;

/// a root with a microspace, `ms`, and a loose tmp entry `old` there that
/// nothing has touched for a month
fn root() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("ms/tmp/old");
    std::fs::create_dir_all(root.path().join("ms/.microspace")).unwrap();
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("a.txt"), "abc").unwrap();
    let then = SystemTime::now() - Duration::from_secs(30 * 24 * 60 * 60);
    File::open(old.join("a.txt"))
        .unwrap()
        .set_modified(then)
        .unwrap();
    File::open(&old).unwrap().set_modified(then).unwrap();
    root
}

/// a hub over `root` sweeping as `mode` says; what it logs; the hub's thread
fn sweeping(root: &Path, mode: Mode) -> (HubHandle, Arc<Mutex<Vec<String>>>, JoinHandle<()>) {
    let mut settings = Settings::new(root);
    settings.user_config = root.join("no-user-config");
    settings.state_dir = root.join("state");
    settings.tmp_sweep = mode;
    let lines = Arc::new(Mutex::new(Vec::new()));
    let seen = lines.clone();
    let (hub, handle) = Hub::new(settings, Box::new(FakeSpawner::default()));
    let hub = hub.with_sweep_log(Arc::new(move |line| {
        seen.lock().unwrap().push(line.to_owned());
    }));
    (handle, lines, thread::spawn(move || hub.run()))
}

/// the log has a line with `text`, within a few seconds
fn logged(lines: &Mutex<Vec<String>>, text: &str) -> bool {
    for _ in 0..200 {
        if lines.lock().unwrap().iter().any(|line| line.contains(text)) {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

#[test]
fn a_dry_run_at_the_start_logs_and_deletes_nothing() {
    let root = root();
    let (handle, lines, hub) = sweeping(root.path(), Mode::DryRun);
    assert!(
        logged(&lines, "would remove"),
        "{:?}",
        lines.lock().unwrap()
    );
    assert!(logged(&lines, "tmp sweep finished"), "{:?}", lines.lock().unwrap());
    assert!(root.path().join("ms/tmp/old/a.txt").exists());
    let text = lines.lock().unwrap().join("\n");
    assert!(text.contains("tmp sweep started, mode dry-run\n"), "{text}");
    assert!(
        text.contains("(dry run): would remove 1 (3 B), kept 0, failed 0\n"),
        "{text}"
    );
    assert!(text.contains("0, failed 0\ntmp sweep finished"), "{text}");
    handle.shutdown();
    hub.join().unwrap();
}

#[test]
fn delete_at_the_start_removes_what_is_old() {
    let root = root();
    let (handle, lines, hub) = sweeping(root.path(), Mode::Delete);
    assert!(logged(&lines, "tmp sweep finished"), "{:?}", lines.lock().unwrap());
    assert!(!root.path().join("ms/tmp/old").exists());
    let text = lines.lock().unwrap().join("\n");
    assert!(text.contains("tmp sweep started, mode delete\n"), "{text}");
    assert!(text.contains("removed "), "{text}");
    assert!(!text.contains("would remove"), "{text}");
    assert!(
        text.contains(": removed 1 (3 B), kept 0, failed 0"),
        "{text}"
    );
    handle.shutdown();
    hub.join().unwrap();
}

#[test]
fn off_runs_no_sweep() {
    let root = root();
    let (handle, lines, hub) = sweeping(root.path(), Mode::Off);
    // a round trip: the hub has started
    let client = Watcher(handle.connect());
    client.next();
    handle.shutdown();
    hub.join().unwrap();
    assert!(lines.lock().unwrap().is_empty());
    assert!(root.path().join("ms/tmp/old/a.txt").exists());
}
