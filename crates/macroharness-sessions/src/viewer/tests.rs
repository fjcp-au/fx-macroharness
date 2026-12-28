use super::*;
use std::fs;

fn microspace(root: &Path, at: &str) {
    fs::create_dir_all(root.join(at).join(".microspace")).unwrap();
}

#[test]
fn a_file_is_named_by_its_real_path_inside_the_location_and_no_link_is_followed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("ms/docs")).unwrap();
    fs::write(root.join("ms/docs/a.md"), "").unwrap();
    std::os::unix::fs::symlink(root.join("ms/docs"), root.join("ms/alias")).unwrap();

    let at = |path: &str| file(KIND, &root.join("ms"), &json!({ "path": path }));
    let real = root.join("ms/docs/a.md");
    assert_eq!(at("docs/a.md").unwrap(), real);
    assert_eq!(at("./docs/../docs/a.md").unwrap(), real);
    let linked = at("alias/a.md").unwrap_err();
    assert!(linked.contains("is a link (to "), "{linked}");
    // not there yet: still a path
    assert_eq!(at("docs/later.md").unwrap(), root.join("ms/docs/later.md"));
    for refused in ["", ".", "..", "../x", "/etc/hosts", "docs", "nowhere/a.md"] {
        assert!(at(refused).is_err(), "{refused}");
    }
    // a bad payload names its kind
    let bad = file("editor", &root, &json!({})).unwrap_err();
    assert!(bad.starts_with("bad editor start payload"), "{bad}");
}

#[test]
fn a_files_microspace_is_the_outermost_folder_with_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    microspace(&root, "");
    microspace(&root, "a/ms");
    microspace(&root, "a/ms/inner");
    fs::create_dir_all(root.join("plain")).unwrap();

    let of = |path: &str| microspace_of(&root, &root.join(path));
    assert_eq!(of("a/ms/x.md"), Some(root.join("a/ms")));
    assert_eq!(of("a/ms/inner/deep/x.md"), Some(root.join("a/ms")));
    // the root is a macrospace, never a microspace
    assert_eq!(of("x.md"), None);
    assert_eq!(of("a/x.md"), None);
    assert_eq!(of("plain/x.md"), None);
    assert_eq!(microspace_of(&root, Path::new("/etc/hosts")), None);

    assert_eq!(
        relative(&root, &root.join("a/ms/x.md")).as_deref(),
        Some("a/ms/x.md")
    );
    assert_eq!(relative(&root, &root), None);
    assert_eq!(relative(&root, Path::new("/etc/hosts")), None);
}

#[test]
fn the_process_is_the_toolboxes_open_file_viewer_at_the_microspace_root() {
    let launch = launch(Path::new("/m/ms"), "docs/a.md", "fx-microtoolbox", "info");
    assert_eq!(launch.program, "fx-microtoolbox");
    assert_eq!(
        launch.args,
        ["--open-file-viewer", "docs/a.md", "--microspace", "/m/ms"]
    );
    assert_eq!(launch.dir, Path::new("/m/ms"));
    assert_eq!(launch.pty, None);
}

#[test]
fn frames_are_routed_by_the_harnesss_tag() {
    let mut viewer = Viewer::new("docs/a.md", "ms");
    assert_eq!(
        viewer.summary(),
        Some(json!({"path":"docs/a.md","microspace":"ms"}))
    );

    // up: the watcher's id, then its own tag
    let up = |viewer: &mut Viewer, from, payload: Value| -> Value {
        let forward = viewer.input(from, &payload).unwrap();
        assert!(forward.resolved.is_none() && forward.deliveries.is_empty());
        serde_json::from_str(&forward.line.unwrap()).unwrap()
    };
    assert_eq!(
        up(&mut viewer, 7, json!({"type":"viewer-refresh"})),
        json!({"type":"viewer-refresh","tag":"7"})
    );
    assert_eq!(
        up(&mut viewer, 7, json!({"type":"viewer-refresh","tag":null})),
        json!({"type":"viewer-refresh","tag":"7"})
    );
    assert_eq!(
        up(
            &mut viewer,
            12,
            json!({"type":"viewer-resource-request","id":"r1","path":"../a/b.png","tag":"x/y"})
        ),
        json!({"type":"viewer-resource-request","id":"r1","path":"../a/b.png","tag":"12/x/y"})
    );
    assert_eq!(
        up(
            &mut viewer,
            12,
            json!({"type":"viewer-link-request","id":"w1","target":"z/AAA.md","tag":"c2"})
        ),
        json!({"type":"viewer-link-request","id":"w1","target":"z/AAA.md","tag":"12/c2"})
    );
    assert!(viewer.input(7, &json!({"type":"viewer-write"})).is_err());
    assert!(viewer
        .input(7, &json!({"type":"viewer-refresh","tag":{}}))
        .is_err());

    // down: to the watcher the tag names, its own tag restored
    let down = |viewer: &mut Viewer, payload: Value| {
        let mut outcome = viewer.output(payload);
        assert!(outcome.to_instance.is_empty());
        assert_eq!(outcome.deliveries.len(), 1);
        let delivery = outcome.deliveries.remove(0);
        (delivery.to, delivery.payload)
    };
    assert_eq!(
        down(
            &mut viewer,
            json!({"type":"viewer-state","state":"ok","tag":"7"})
        ),
        (Route::Only(7), json!({"type":"viewer-state","state":"ok"}))
    );
    assert_eq!(
        down(
            &mut viewer,
            json!({"type":"viewer-resource","id":"r1","data":"","tag":"12/x/y"})
        ),
        (
            Route::Only(12),
            json!({"type":"viewer-resource","id":"r1","data":"","tag":"x/y"})
        )
    );
    for everyone in [
        json!({"type":"viewer-state","state":"too-large","detail":{"size":1,"cap":0}}),
        json!({"type":"viewer-state","state":"error","tag":"theirs"}),
        json!({"type":"viewer-content","seq":2,"tag":7}),
        json!({"type":"something-newer"}),
    ] {
        assert_eq!(down(&mut viewer, everyone.clone()), (Route::All, everyone));
    }
    assert_eq!(
        viewer.summary(),
        Some(json!({"path":"docs/a.md","microspace":"ms","state":"error"}))
    );

    assert_eq!(viewer.attached(7), Catchup::default());
    assert!(viewer.detached(7).is_empty());
}

#[test]
fn the_open_viewers_and_editors_are_kept_in_the_macrospaces_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let remembered = Remembered {
        viewers: vec!["ms/docs/a.md".into(), "ms/b.svg".into()],
        editors: vec!["ms/docs/a.md".into()],
        agents: vec![],
        stops: vec![],
        ends: vec![],
        alive: None,
    };
    // no `.macrospace/`: nothing is written, and nothing is remembered
    remembered.save(root).unwrap();
    assert!(!root.join(".macrospace").exists());
    assert_eq!(Remembered::read(root).unwrap(), Remembered::default());

    fs::create_dir_all(root.join(".macrospace")).unwrap();
    remembered.save(root).unwrap();
    assert_eq!(
        Remembered::file(root),
        root.join(".macrospace/harness.local.json")
    );
    assert_eq!(Remembered::read(root).unwrap(), remembered);
    let names: Vec<_> = fs::read_dir(root.join(".macrospace"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["harness.local.json"], "nothing left beside it");

    // editors are written only when there are some
    fs::write(Remembered::file(root), r#"{"viewers":["ms/b.svg"]}"#).unwrap();
    assert_eq!(Remembered::read(root).unwrap().viewers, ["ms/b.svg"]);
    assert!(Remembered::read(root).unwrap().editors.is_empty());
    fs::write(Remembered::file(root), "{}").unwrap();
    assert_eq!(Remembered::read(root).unwrap(), Remembered::default());
}

#[test]
fn a_file_that_is_not_the_current_format_is_an_error_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".macrospace")).unwrap();
    let file = Remembered::file(root);
    for text in [
        "not json",
        r#"["ms/a.md"]"#,
        // a key it doesn't know: an older or newer format
        r#"{"viewers":[],"open":["ms/a.md"]}"#,
        // the phones of a file from before `secrets/credentials.json`
        r#"{"devices":[{"token":"ab","environment":"sandbox","name":"x"}]}"#,
        r#"{"viewers":"ms/a.md"}"#,
        // a value in the wrong place: the reason doesn't quote it
        r#"{"devices":[{"token":"fa4e70ce","environment":"fa4e70ce"}]}"#,
    ] {
        fs::write(&file, text).unwrap();
        let err = Remembered::read(root).unwrap_err();
        assert!(
            err.starts_with(&file.display().to_string()),
            "{text}: {err}"
        );
        assert!(
            !err.contains("fa4e70ce") && !err.contains("ms/a.md"),
            "{err}"
        );
    }
}

/// a state file planted as a link is replaced, never written through; a
/// `.macrospace` that is a link is no folder to keep it in
#[test]
fn saving_never_writes_through_a_link() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    let target = outside.path().join("target.json");
    fs::write(&target, "keep\n").unwrap();
    let remembered = Remembered {
        viewers: vec!["ms/b.svg".into()],
        ..Remembered::default()
    };

    fs::create_dir_all(root.join(".macrospace")).unwrap();
    symlink(&target, Remembered::file(root)).unwrap();
    remembered.save(root).unwrap();
    assert!(fs::symlink_metadata(Remembered::file(root)).unwrap().is_file());
    assert_eq!(Remembered::read(root).unwrap(), remembered);
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep\n");

    let other = tempfile::tempdir().unwrap();
    symlink(outside.path(), other.path().join(".macrospace")).unwrap();
    remembered.save(other.path()).unwrap();
    assert!(!outside.path().join("harness.local.json").exists());
}

/// the ends are kept as words, a count of 0 and a cleared end left out
#[test]
fn an_agents_last_end_and_fail_count_are_kept() {
    let remembered = Remembered {
        ends: vec![
            RememberedEnd {
                microspace: "ms".into(),
                stamp: "2026-12-01-100000+1100".into(),
                end: Some(End::Failed),
                fails: 3,
            },
            RememberedEnd {
                microspace: "ms".into(),
                stamp: "2026-12-01-110000+1100".into(),
                end: Some(End::Exited),
                fails: 0,
            },
        ],
        ..Remembered::default()
    };
    let text = serde_json::to_value(&remembered).unwrap();
    assert_eq!(
        text["ends"],
        serde_json::json!([
            {"microspace":"ms","stamp":"2026-12-01-100000+1100","end":"failed","fails":3},
            {"microspace":"ms","stamp":"2026-12-01-110000+1100","end":"exited"},
        ])
    );
    let back: Remembered = serde_json::from_value(text).unwrap();
    assert_eq!(back, remembered);
    // a file from before ends has none
    let old: Remembered = serde_json::from_str(r#"{"viewers":[]}"#).unwrap();
    assert!(old.ends.is_empty());
}

#[test]
fn the_launch_carries_the_harnesss_log_level() {
    let launch = launch(Path::new("/ms"), "a.md", "toolbox", "debug");
    assert_eq!(launch.env, vec![("FX_LOG_LEVEL".to_owned(), "debug".to_owned())]);
}

#[test]
fn a_log_line_parses_into_its_level_and_text() {
    let line = "2026-12-13T15:00:00.000+08:00 info pid 7 viewer: watcher started";
    assert_eq!(parse_log_line(line), Some(("info", "viewer: watcher started")));
    let agent = "2026-12-13T15:00:00.000+08:00 error pid 7 agent arch/x viewer: died";
    assert_eq!(parse_log_line(agent), Some(("error", "viewer: died")));
    assert_eq!(parse_log_line("thread 'main' panicked at x: y"), None);
    assert_eq!(parse_log_line("2026-12-13 loud pid 7 viewer: x"), None);
}
