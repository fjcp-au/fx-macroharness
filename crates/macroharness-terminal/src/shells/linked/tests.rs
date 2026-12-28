//! The shells fed from the shell link (122005), driven frame by frame.

use super::*;

/// a session's shells, none open yet, with watcher 7 its starter
fn started(root: &std::path::Path) -> Shells {
    Shells::new(root, Some(7))
}

fn opened(shell: &str, cwd: &str, sandboxed: bool) -> String {
    json!({"type": "shell-opened", "shell": shell, "cwd": cwd, "sandboxed": sandboxed}).to_string()
}

/// the shells, linked, with shell `1` the toolbox's, in the root
fn linked(root: &std::path::Path) -> Shells {
    let mut shells = started(root);
    let cwd = shells.real_root.display().to_string();
    shells.link_up(&opened("1", &cwd, true));
    shells
}

fn sent(told: &Told) -> Vec<LinkDown> {
    told.to_link
        .iter()
        .map(|line| serde_json::from_str(line).expect("a link frame"))
        .collect()
}

fn kinds(told: &Told) -> Vec<String> {
    told.to_watchers
        .iter()
        .map(|delivery| delivery.payload["type"].as_str().unwrap_or("").to_owned())
        .collect()
}

/// MICA's `shell` gate was answered `eof`, once
fn eof(told: &Told) -> bool {
    match told.to_mica.as_slice() {
        [line] => matches!(serde_json::from_str(line), Ok(GateReply::Eof)),
        _ => false,
    }
}

#[test]
fn before_any_shell_opened_a_reset_or_a_stray_close_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = started(root.path());
    for frame in [
        json!({"type": "shells-reset"}).to_string(),
        json!({"type": "shell-closed", "shell": "1"}).to_string(),
    ] {
        let told = shells.link_up(&frame);
        assert!(told.notes.is_empty() && told.to_mica.is_empty(), "{told:?}");
    }
    assert!(shells.summary().is_empty());
    // a watcher's open goes down the link: maha opens no shell itself
    let open = json!({"type": "shell-open", "sandboxed": true});
    let told = shells.input(7, &open).expect("a frame");
    assert_eq!(told.to_link.len(), 1, "{:?}", told.to_link);
}

#[test]
fn each_shell_opened_is_listed_in_order_and_a_reset_clears_them() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = started(root.path());
    let told = shells.link_up(&opened("1", "/x", true));
    let summary = shells.summary();
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].name, "1");
    assert!(summary[0].sandboxed && summary[0].worker.is_some());
    // the controller's size, and everyone else's
    assert_eq!(kinds(&told), ["shell-size", "shell-size"]);
    let size = terminal::DEFAULT_SIZE;
    assert_eq!(
        sent(&told),
        [LinkDown::Resize {
            shell: "1".into(),
            rows: size.rows,
            cols: size.cols
        }]
    );
    // the next are listed in order, `!` last
    shells.link_up(&opened("!", "/x", false));
    shells.link_up(&opened("2", "/x", true));
    let names: Vec<String> = shells.summary().into_iter().map(|info| info.name).collect();
    assert_eq!(names, ["1", "2", "!"]);
    // a reset clears them
    shells.link_up(&json!({"type": "shells-reset"}).to_string());
    assert!(shells.summary().is_empty());
}

#[test]
fn output_goes_to_every_watcher_and_ticks_the_shells_worker() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let data = STANDARD.encode("hi\r\n");
    let frame = json!({"type": "shell-output", "shell": "1", "data": data}).to_string();
    let told = shells.link_up(&frame);
    assert_eq!(kinds(&told), ["shell-output"]);
    assert_eq!(told.to_watchers[0].payload["data"], data.as_str());
    assert_eq!(told.wrote, [shells.summary()[0].worker.clone().unwrap()]);
    // the toolbox's worker id, once it gives one, is the shell's
    let info = json!({"type": "shell-info", "shell": "1", "info": {
        "name": "1", "sandboxed": true, "busy": true, "worker": "w9", "status": "running"
    }});
    shells.link_up(&info.to_string());
    let summary = shells.summary();
    assert!(summary[0].busy);
    assert_eq!(summary[0].worker.as_deref(), Some("w9"));
}

#[test]
fn the_humans_line_goes_down_and_is_answered_at_its_done() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("sub")).unwrap();
    let mut shells = linked(root.path());
    let cwd = shells.real_root.display().to_string();
    let told = shells.gate(&json!({"command": "echo hi", "shared": true}));
    let [LinkDown::Line {
        shell,
        id,
        command,
        origin,
        stdin,
        cwd: at,
    }] = <[LinkDown; 1]>::try_from(sent(&told)).expect("one line down")
    else {
        panic!("a shell-line");
    };
    assert_eq!((shell.as_str(), command.as_str()), ("1", "echo hi"));
    assert_eq!(
        (origin, stdin, at),
        (Origin::HumanShared, Stdin::Terminal, cwd.clone())
    );
    assert_eq!(shells.gate_shell().as_deref(), Some("1"));
    let row = json!({"type": "shell-command", "shell": "1", "id": id, "command": "echo hi",
                     "origin": "human-shared"});
    let told = shells.link_up(&row.to_string());
    assert_eq!(kinds(&told), ["shell-command"]);
    let data = STANDARD.encode("hi\r\n");
    shells.link_up(&json!({"type": "shell-output", "shell": "1", "data": data}).to_string());
    let done = json!({"type": "shell-done", "shell": "1", "id": id, "status": 0,
                      "duration_ms": 5, "cwd": format!("{cwd}/sub")});
    let told = shells.link_up(&done.to_string());
    assert_eq!(kinds(&told), ["shell-done"]);
    assert_eq!(told.to_watchers[0].payload["cwd"], "sub");
    let [answer] = told.to_mica.as_slice() else {
        panic!("one answer: {:?}", told.to_mica);
    };
    let Ok(GateReply::Shell {
        output, code, cwd, ..
    }) = serde_json::from_str(answer)
    else {
        panic!("a shell answer: {answer}");
    };
    assert_eq!(
        (output.trim(), code, cwd.as_deref()),
        ("hi", 0, Some("sub"))
    );
    assert!(shells.gate_shell().is_none());
}

#[test]
fn a_ctrl_c_to_the_humans_line_goes_down_as_its_stop() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    assert!(shells.interrupt_gate().is_none(), "no line runs yet");
    let told = shells.gate(&json!({"command": "sleep 9"}));
    let [LinkDown::Line { shell, id, .. }] =
        <[LinkDown; 1]>::try_from(sent(&told)).expect("one line down")
    else {
        panic!("a shell-line");
    };
    let ctrl_c = shells.interrupt_gate().expect("a line runs");
    assert_eq!(sent(&ctrl_c), [LinkDown::Stop { shell, id }]);
    assert!(ctrl_c.to_mica.is_empty(), "MICA waits for its done");
}

#[test]
fn a_frame_that_cant_be_read_is_a_note_and_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let before = shells.summary();
    for frame in ["not json", r#"{"type": "shell-output", "shell": 1}"#] {
        let told = shells.link_up(frame);
        assert!(told.to_watchers.is_empty() && told.to_link.is_empty());
        let [note] = told.notes.as_slice() else {
            panic!("one note: {:?}", told.notes);
        };
        assert!(note.contains("can't read"), "{note}");
    }
    assert_eq!(shells.summary(), before);
}

/// 042156: output that draws nothing (the toolbox's marks, cursor and title sequences) still
/// goes to the watchers but ticks no worker, so it doesn't spin the cog; output that shows does
#[test]
fn output_that_shows_nothing_is_sent_on_but_ticks_no_worker() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let worker = shells.summary()[0].worker.clone().unwrap();
    let mut told_by = |text: &str| {
        let data = STANDARD.encode(text);
        let frame = json!({"type": "shell-output", "shell": "1", "data": data}).to_string();
        let told = shells.link_up(&frame);
        assert_eq!(kinds(&told), ["shell-output"], "{text:?} is still sent on");
        told.wrote
    };
    // control only: a mark (BEL and ST ended), a cursor move, a colour, a lone bell
    for silent in [
        "\x1b]MARK;kind=stderr\x07",
        "\x1b]0;title\x1b\\",
        "\x1b[2K\x1b[1A\x1b[0m",
        "\x07",
        "\x1b]MARK;kind=stdout\x07\x1b]MARK;kind=stderr\x07",
    ] {
        assert!(told_by(silent).is_empty(), "{silent:?} ticked");
    }
    // text shows, with or without control sequences around it; so do a line break and a redraw
    for shown in [
        "hi",
        "\x1b]MARK;kind=stdout\x07hi\r\n",
        "\x1b[31mred\x1b[0m",
        "\r\n",
        "\r",
        "50%\r",
    ] {
        assert_eq!(told_by(shown), [worker.clone()], "{shown:?} didn't tick");
    }
}

#[test]
fn shell_info_gives_the_shell_the_toolboxs_worker_id() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let mahas = shells.summary()[0].worker.clone().expect("maha's own id");
    let info = |worker: Option<&str>| {
        let mut info = json!({"name": "1", "sandboxed": true, "busy": false});
        if let Some(worker) = worker {
            info["worker"] = worker.into();
        }
        json!({"type": "shell-info", "shell": "1", "info": info}).to_string()
    };
    shells.link_up(&info(Some("w9")));
    assert_ne!(mahas, "w9");
    assert_eq!(shells.summary()[0].worker.as_deref(), Some("w9"));
    // output now ticks the toolbox's id
    let data = STANDARD.encode("x");
    let frame = json!({"type": "shell-output", "shell": "1", "data": data}).to_string();
    let told = shells.link_up(&frame);
    assert_eq!(told.wrote, ["w9"]);
    // an info without an id keeps the one it has
    shells.link_up(&info(None));
    assert_eq!(shells.summary()[0].worker.as_deref(), Some("w9"));
}

#[test]
fn a_sleeping_shell_info_reaches_the_summary_intact() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let wakes = "2026-12-05T00:35:00+08:00";
    let command = json!({
        "id": "c1", "text": "sleep 300", "origin": "agent", "state": "background",
        "started": "2026-12-05T00:30:00+08:00", "wakes": wakes,
    });
    let info = json!({
        "name": "1", "sandboxed": true, "busy": true, "worker": "w9",
        "status": "sleeping", "command": command,
    });
    shells.link_up(&json!({"type": "shell-info", "shell": "1", "info": info}).to_string());
    let summary = shells.summary();
    assert_eq!(summary[0].status, Some(WorkerStatus::Sleeping));
    let held = summary[0].command.as_ref().expect("the sleeping command");
    assert_eq!(held.wakes.as_deref(), Some(wakes));
    assert_eq!(held.state, wire::CommandState::Background);
    // and on the wire to the watchers it still says so, not `unknown`
    let out = serde_json::to_value(&summary[0]).unwrap();
    assert_eq!(out["status"], "sleeping");
    assert_eq!(out["command"]["wakes"], wakes);
}

#[test]
fn a_reset_after_shells_were_held_tells_the_watchers_they_were_lost() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let reset = json!({"type": "shells-reset"}).to_string();
    let told = shells.link_up(&reset);
    let [note] = told.notes.as_slice() else {
        panic!("one note: {:?}", told.notes);
    };
    assert!(note.contains("restarted"), "{note}");
    // a second, with nothing held, says nothing
    let told = shells.link_up(&reset);
    assert!(told.notes.is_empty());
}

#[test]
fn the_humans_line_is_eof_when_its_shell_closes_or_the_link_ends() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    shells.gate(&json!({"command": "sleep 9"}));
    let ctrl_c = shells.interrupt_gate().expect("a line runs");
    assert!(matches!(sent(&ctrl_c).as_slice(), [LinkDown::Stop { .. }]));
    let told = shells.link_up(&json!({"type": "shell-closed", "shell": "1"}).to_string());
    assert!(eof(&told), "{:?}", told.to_mica);
    assert!(shells.summary().is_empty());
    // a line for a shell that isn't open runs nowhere
    let told = shells.gate(&json!({"command": "ls"}));
    assert!(told.to_link.is_empty() && eof(&told));
    // the link's end: the line waiting is answered, and every shell goes
    let cwd = shells.real_root.display().to_string();
    shells.link_up(&opened("1", &cwd, true));
    shells.gate(&json!({"command": "sleep 9"}));
    assert!(eof(&shells.link_closed()));
    assert!(shells.summary().is_empty());
}

#[test]
fn a_watchers_frames_go_down_the_link() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let data = STANDARD.encode("ls\r");
    let mut input = |payload: Value| shells.input(7, &payload);
    let told = input(json!({"type": "shell-input", "shell": "1", "data": data})).unwrap();
    assert_eq!(
        sent(&told),
        [LinkDown::Input {
            shell: "1".into(),
            data
        }]
    );
    let resize = json!({"type": "shell-resize", "shell": "1", "rows": 30, "cols": 100});
    let told = input(resize).unwrap();
    assert_eq!(
        sent(&told),
        [LinkDown::Resize {
            shell: "1".into(),
            rows: 30,
            cols: 100
        }]
    );
    let told = input(json!({"type": "shell-open", "sandboxed": true})).unwrap();
    let [LinkDown::Open {
        sandboxed: true,
        rows: Some(30),
        cols: Some(100),
        ..
    }] = sent(&told).as_slice()
    else {
        panic!("an open at the shells' size: {:?}", told.to_link);
    };
    assert!(input(json!({"type": "shell-close", "shell": "1"})).is_err());
    assert!(
        input(json!({"type": "shell-close", "shell": "2"})).is_err(),
        "not open"
    );
    assert!(input(json!({"type": "shell-input", "shell": "2", "data": ""})).is_err());
    // a stop goes down only for an open shell, with nothing back
    let told = input(json!({"type": "shell-stop", "shell": "1", "id": "h4"})).unwrap();
    assert_eq!(sent(&told).len(), 1);
    let told = input(json!({"type": "shell-stop", "shell": "5", "id": "h4"})).unwrap();
    assert!(told.to_link.is_empty());
    // the unsandboxed shell, once open, is refused a second open
    let cwd = shells.real_root.display().to_string();
    shells.link_up(&opened("!", &cwd, false));
    let mut input = |payload: Value| shells.input(7, &payload);
    let told = input(json!({"type": "shell-close", "shell": "!"})).unwrap();
    assert!(matches!(sent(&told).as_slice(), [LinkDown::Close { .. }]));
    assert!(input(json!({"type": "shell-open", "sandboxed": false})).is_err());
}

#[test]
fn a_late_watcher_catches_up_on_the_toolboxs_shells() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let caught: Vec<String> = shells
        .catch_up(8)
        .into_iter()
        .map(|payload| payload["type"].as_str().unwrap_or("").to_owned())
        .collect();
    assert!(caught.contains(&"shell-size".to_owned()), "{caught:?}");
    assert!(
        caught.iter().all(|kind| kind.starts_with("shell-")),
        "{caught:?}"
    );
    shells.detached(7);
    assert!(!shells.handover().is_empty(), "the size goes to watcher 8");
}

#[test]
fn a_watcher_takes_control_of_a_shell_down_the_link() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = linked(root.path());
    let mut input = |payload: Value| shells.input(7, &payload);
    // with a new size it goes down, with the shell's own size
    let told = input(json!({"type": "shell-take-control", "shell": "1", "rows": 20, "cols": 70}))
        .unwrap();
    let down = sent(&told);
    let [LinkDown::TakeControl { shell, rows, cols }] = down.as_slice() else {
        panic!("a take-control goes down: {:?}", told.to_link);
    };
    assert_eq!(shell, "1");
    assert_eq!((*rows, *cols), (Some(20), Some(70)));
    // with the size it has, nothing goes down
    let told = input(json!({"type": "shell-take-control", "shell": "1", "rows": 20, "cols": 70}))
        .unwrap();
    assert!(told.to_link.is_empty());
    assert!(input(json!({"type": "shell-take-control", "shell": "9"})).is_err());
}
