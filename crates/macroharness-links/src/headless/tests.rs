use super::*;

fn settings(state: &Path, root: &Path) -> Settings {
    let mut settings = Settings::new(root);
    settings.state_dir = state.to_path_buf();
    // no automatic archive or sweep (they'd run the installed MICA)
    settings.auto_archive = false;
    settings.archive_keep_days = 0;
    settings
}

fn running() -> Running {
    Running {
        pid: 4242,
        port: 5151,
        token: "ab".repeat(32),
        root: "/home/user/space".into(),
        started: 1_800_000_000,
        harness: "1.2.3".into(),
        protocol: 1,
        host: Some(json!({"id": "h1", "name": "laptop"})),
    }
}

#[test]
fn key_names_the_root_and_tells_roots_apart() {
    let a = key(Path::new("/home/user/My Space"));
    assert!(a.starts_with("My-Space-"), "{a}");
    assert_eq!(a, key(Path::new("/home/user/My Space")));
    assert_ne!(a, key(Path::new("/home/other/My Space")));
    assert!(key(Path::new("/")).starts_with('-'));
    let long = key(Path::new(&format!("/x/{}", "n".repeat(100))));
    assert!(long.len() < 60, "{long}");
}

#[test]
fn paths_sit_in_a_directory_of_their_own_under_the_state_dir() {
    let paths = Paths::new(Path::new("/state"), Path::new("/a/b"));
    let key = key(Path::new("/a/b"));
    assert_eq!(paths.dir, Path::new("/state/macroharness/headless"));
    for (path, ext) in [(&paths.state, "json"), (&paths.lock, "lock"), (&paths.log, "log")] {
        assert_eq!(
            *path,
            Path::new(&format!("/state/macroharness/headless/{key}.{ext}"))
        );
    }
    // where 1.151.0 and before kept them
    assert_eq!(
        paths.old.state,
        Path::new(&format!("/state/macroharness/{key}.json"))
    );
    assert_eq!(
        paths.old.lock,
        Path::new(&format!("/state/macroharness/{key}.lock"))
    );
}

#[test]
fn the_headless_directory_is_private_and_holds_only_its_files() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    ensure_dir(&paths.dir).unwrap();
    let _lock = Lock::acquire(&paths.lock).unwrap().unwrap();
    write_state(&paths, &running()).unwrap();
    assert_eq!(
        fs::metadata(&paths.dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let mut names: Vec<String> = fs::read_dir(&paths.dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let key = key(Path::new("/a/b"));
    assert_eq!(names, [format!("{key}.json"), format!("{key}.lock")]);
}

/// a harness an older binary started: its lock held and its state written
/// in `macroharness/` itself
fn old_harness(paths: &Paths) -> Lock {
    ensure_dir(paths.old.lock.parent().unwrap()).unwrap();
    let lock = Lock::acquire(&paths.old.lock).unwrap().unwrap();
    let mut old = paths.clone();
    old.state = paths.old.state.clone();
    write_state(&old, &running()).unwrap();
    lock
}

#[test]
fn status_and_refuse_find_a_harness_an_older_binary_started() {
    let temp = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let settings = settings(temp.path(), root.path());
    let paths = Paths::of(&settings);
    let _lock = old_harness(&paths);

    assert_eq!(status(&settings), Ok(Some(running())));
    let refused = refuse_if_held(&settings).unwrap_err();
    assert!(refused.contains("pid 4242"), "{refused}");
}

#[test]
fn serve_refuses_a_root_an_older_binary_holds() {
    let temp = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let settings = settings(temp.path(), root.path());
    let paths = Paths::of(&settings);
    let _lock = old_harness(&paths);

    let err = serve(
        settings,
        Box::new(macroharness_process::ProcessSpawner),
        None,
        |_| panic!("not ready"),
    )
    .unwrap_err();
    match err {
        Error::Held(Some(held)) => assert_eq!(held.pid, 4242),
        other => panic!("{other:?}"),
    }
}

#[test]
fn running_round_trips_through_its_line() {
    let running = running();
    let line = running.to_line();
    assert!(!line.contains('\n'));
    assert_eq!(Running::parse(&line), Some(running.clone()));

    let mut bare = running;
    bare.host = None;
    assert_eq!(Running::parse(&bare.to_line()), Some(bare));
}

#[test]
fn running_skips_unknown_fields_and_refuses_what_is_not_a_state() {
    let mut value = running().to_value();
    value["later"] = json!(true);
    assert_eq!(Running::parse(&value.to_string()), Some(running()));

    assert_eq!(Running::parse("not json"), None);
    assert_eq!(Running::parse("{}"), None);
    let mut other = running().to_value();
    other["format"] = json!("something-else");
    assert_eq!(Running::parse(&other.to_string()), None);
    let mut missing = running().to_value();
    missing.as_object_mut().unwrap().remove("port");
    assert_eq!(Running::parse(&missing.to_string()), None);
    let mut big = running().to_value();
    big["port"] = json!(70_000);
    assert_eq!(Running::parse(&big.to_string()), None);
}

#[test]
fn tokens_are_64_hex_digits_and_new_each_time() {
    let a = new_token().unwrap();
    let b = new_token().unwrap();
    assert_eq!(a.len(), 64);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}

#[test]
fn the_directory_is_private() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("a").join("macroharness");
    ensure_dir(&dir).unwrap();
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn a_lock_excludes_the_next_until_dropped() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("x.lock");
    assert!(!is_held(&path).unwrap(), "no file, no holder");

    let lock = Lock::acquire(&path).unwrap().expect("first takes it");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(is_held(&path).unwrap());
    assert!(Lock::acquire(&path).unwrap().is_none());

    drop(lock);
    assert!(!is_held(&path).unwrap());
    assert!(Lock::acquire(&path).unwrap().is_some());
}

#[test]
fn the_state_is_written_whole_and_private() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    ensure_dir(&paths.dir).unwrap();
    assert_eq!(read_state(&paths), None);

    write_state(&paths, &running()).unwrap();
    assert_eq!(read_state(&paths), Some(running()));
    assert_eq!(
        fs::metadata(&paths.state).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!paths.state.with_extension("json.tmp").exists());

    let mut later = running();
    later.port = 6000;
    write_state(&paths, &later).unwrap();
    assert_eq!(read_state(&paths), Some(later));
}

#[test]
fn status_is_none_when_no_lock_is_held_even_with_a_stale_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let settings = settings(temp.path(), root.path());
    let paths = Paths::of(&settings);
    assert_eq!(status(&settings), Ok(None));

    ensure_dir(&paths.dir).unwrap();
    write_state(&paths, &running()).unwrap();
    assert_eq!(
        status(&settings),
        Ok(None),
        "a dead harness's state is stale"
    );
    assert_eq!(refuse_if_held(&settings), Ok(()));
    assert_eq!(stop(&settings), Ok(false));
}

#[test]
fn status_names_the_holder_and_refuse_says_who() {
    let temp = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let settings = settings(temp.path(), root.path());
    let paths = Paths::of(&settings);
    ensure_dir(&paths.dir).unwrap();
    let _lock = Lock::acquire(&paths.lock).unwrap().unwrap();
    write_state(&paths, &running()).unwrap();

    assert_eq!(status(&settings), Ok(Some(running())));
    let refused = refuse_if_held(&settings).unwrap_err();
    assert!(refused.contains("pid 4242"), "{refused}");
    assert!(refused.contains("port 5151"), "{refused}");
}

#[test]
fn status_gives_up_on_a_holder_that_writes_no_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    ensure_dir(&paths.dir).unwrap();
    let _lock = Lock::acquire(&paths.lock).unwrap().unwrap();
    let err = status_in(&paths, Duration::from_millis(100)).unwrap_err();
    assert!(err.contains("no state"), "{err}");
}

#[test]
fn serve_refuses_a_root_that_is_held() {
    let temp = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let settings = settings(temp.path(), root.path());
    let paths = Paths::of(&settings);
    ensure_dir(&paths.dir).unwrap();
    let _lock = Lock::acquire(&paths.lock).unwrap().unwrap();
    write_state(&paths, &running()).unwrap();

    let err = serve(
        settings,
        Box::new(macroharness_process::ProcessSpawner),
        None,
        |_| panic!("not ready"),
    )
    .unwrap_err();
    match err {
        Error::Held(Some(held)) => assert_eq!(held.pid, 4242),
        other => panic!("{other:?}"),
    }
    assert!(Error::Held(Some(Box::new(running())))
        .to_string()
        .contains("pid 4242"));
    assert!(Error::Held(None).to_string().contains("already serves"));
    assert_eq!(Error::Failed("x".into()).to_string(), "x");
}

/// a shell's script as the "harness" `detach_in` starts
fn sh(script: &str) -> Vec<std::ffi::OsString> {
    vec!["-c".into(), script.into()]
}

fn sh_exe() -> &'static Path {
    Path::new("/bin/sh")
}

#[test]
fn detach_returns_the_harness_that_runs_and_starts_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    ensure_dir(&paths.dir).unwrap();
    let _lock = Lock::acquire(&paths.lock).unwrap().unwrap();
    write_state(&paths, &running()).unwrap();
    // (a program that isn't there: it is never started)
    let found = detach::detach_in(
        &paths,
        Path::new("/nonexistent/fx-macroharness"),
        &[],
        Duration::from_secs(1),
    );
    assert_eq!(found, Ok(running()));
    assert!(!paths.log.exists(), "no log for a start that didn't happen");
}

#[test]
fn detach_starts_one_and_returns_its_own_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    // a stale state, which isn't the child's pid
    ensure_dir(&paths.dir).unwrap();
    write_state(&paths, &running()).unwrap();
    // the child writes the state line with its own pid, as a harness does
    let line = running().to_line().replace("\"pid\":4242", "\"pid\":'$$'");
    assert!(line.contains("'$$'"), "{line}");
    let script = format!(
        "echo started >&2; printf '%s\\n' '{line}' > '{}'; exec sleep 2",
        paths.state.display()
    );
    let found = detach::detach_in(&paths, sh_exe(), &sh(&script), Duration::from_secs(10)).unwrap();
    assert_eq!(found.port, 5151);
    assert_ne!(found.pid, 4242, "not the stale one");
    // its stderr went to the log, which only its owner reads
    assert_eq!(fs::read_to_string(&paths.log).unwrap(), "started\n");
    assert_eq!(
        fs::metadata(&paths.log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // SAFETY: kill on the child just started
    unsafe { libc::kill(i32::try_from(found.pid).unwrap(), libc::SIGTERM) };
}

#[test]
fn detach_reports_a_harness_that_ends_with_what_it_logged_this_time() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    ensure_dir(&paths.dir).unwrap();
    fs::write(&paths.log, "an earlier run's line\n").unwrap();
    let err = detach::detach_in(
        &paths,
        sh_exe(),
        &sh("echo boom >&2; exit 2"),
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert!(err.contains("exit 2"), "{err}");
    assert!(err.contains("boom"), "{err}");
    assert!(!err.contains("earlier"), "{err}");

    let err =
        detach::detach_in(&paths, sh_exe(), &sh("exit 1"), Duration::from_secs(10)).unwrap_err();
    assert!(err.contains("it said nothing"), "{err}");
}

#[test]
fn detach_that_loses_the_race_returns_the_winner() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    ensure_dir(&paths.dir).unwrap();
    // the winner takes the lock only after this one looked, as a second `--detach` would
    let lock_path = paths.lock.clone();
    let state_paths = paths.clone();
    let winner = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        let lock = Lock::acquire(&lock_path).unwrap().unwrap();
        write_state(&state_paths, &running()).unwrap();
        thread::sleep(Duration::from_secs(2));
        drop(lock);
    });
    let found = detach::detach_in(
        &paths,
        sh_exe(),
        &sh("sleep 0.5; echo held >&2; exit 3"),
        Duration::from_secs(10),
    );
    assert_eq!(found, Ok(running()));
    winner.join().unwrap();
}

#[test]
fn detach_that_waits_too_long_leaves_the_child_and_says_where_to_look() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    let err = detach::detach_in(
        &paths,
        sh_exe(),
        &sh("exec sleep 1"),
        Duration::from_millis(200),
    )
    .unwrap_err();
    assert!(err.contains("may still be starting"), "{err}");
    assert!(err.contains(&paths.log.display().to_string()), "{err}");
}

#[test]
fn detach_names_a_program_that_cant_start() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::new(temp.path(), Path::new("/a/b"));
    let err = detach::detach_in(
        &paths,
        Path::new("/nonexistent/fx-macroharness"),
        &[],
        Duration::from_secs(1),
    )
    .unwrap_err();
    assert!(
        err.contains("can't start /nonexistent/fx-macroharness"),
        "{err}"
    );
}

#[test]
fn a_log_over_the_limit_is_moved_aside_once_and_a_new_one_begun() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("k.log");
    let old = temp.path().join("k.log.1");
    let (_, from) = detach::open_log(&path).unwrap();
    assert_eq!(from, 0);

    fs::write(&path, vec![b'a'; usize::try_from(LOG_LIMIT).unwrap()]).unwrap();
    let (_, from) = detach::open_log(&path).unwrap();
    assert!(!old.exists(), "at the limit, not over it");
    assert_eq!(from, LOG_LIMIT);

    fs::write(&path, vec![b'b'; usize::try_from(LOG_LIMIT).unwrap() + 1]).unwrap();
    let (_, from) = detach::open_log(&path).unwrap();
    assert_eq!(from, 0);
    assert_eq!(fs::metadata(&old).unwrap().len(), LOG_LIMIT + 1);

    // one old copy: the next replaces it
    fs::write(&path, vec![b'c'; usize::try_from(LOG_LIMIT).unwrap() + 2]).unwrap();
    detach::open_log(&path).unwrap();
    assert_eq!(fs::metadata(&old).unwrap().len(), LOG_LIMIT + 2);
}

#[test]
fn the_tail_is_the_last_lines_from_where_this_run_began() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("k.log");
    let lines: Vec<String> = (1..=30).map(|n| format!("line {n}")).collect();
    fs::write(&path, format!("old\n{}\n", lines.join("\n"))).unwrap();
    let text = detach::tail(&path, 4);
    assert_eq!(text.lines().count(), 20);
    assert!(text.starts_with("line 11"), "{text}");
    assert!(text.ends_with("line 30"), "{text}");
    assert!(detach::tail(&temp.path().join("none.log"), 0).contains("said nothing"));
}
