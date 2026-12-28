use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;
use std::time::Duration;

use super::*;

const STAMP: &str = "2026-11-22-125933+0800";

/// a program that runs `script`
fn program(script: &str) -> (tempfile::TempDir, CommandRenamer) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake-microharness");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let renamer = CommandRenamer {
        program: path.display().to_string(),
        timeout: Duration::from_secs(10),
    };
    (dir, renamer)
}

#[test]
fn the_command_gets_the_target_and_name_and_prints_the_new_name() {
    let (_keep, renamer) = program(r#"[ "$1" = --rename-agent ] && echo "$2-$3""#);
    let here = tempfile::tempdir().unwrap();
    assert_eq!(
        renamer.run(here.path(), STAMP, "scratch"),
        Renamed::Done(format!("{STAMP}-scratch"))
    );
}

#[test]
fn it_runs_in_the_microspace() {
    let (_keep, renamer) = program("pwd -P");
    let here = tempfile::tempdir().unwrap();
    let real = here.path().canonicalize().unwrap();
    assert_eq!(
        renamer.run(here.path(), STAMP, "x"),
        Renamed::Done(real.display().to_string())
    );
}

#[test]
fn a_refusal_carries_micas_text() {
    let (_keep, renamer) =
        program(r#"echo 'the name "x" is taken by another conversation' >&2; exit 1"#);
    let here = tempfile::tempdir().unwrap();
    assert_eq!(
        renamer.run(here.path(), STAMP, "x"),
        Renamed::Refused(r#"the name "x" is taken by another conversation"#.into())
    );
}

#[test]
fn exit_three_is_locked() {
    let (_keep, renamer) = program("echo 'held by a live session' >&2; exit 3");
    let here = tempfile::tempdir().unwrap();
    assert_eq!(
        renamer.run(here.path(), STAMP, "x"),
        Renamed::Locked("held by a live session".into())
    );
}

#[test]
fn any_other_code_is_a_refusal_even_without_text() {
    assert_eq!(
        outcome(Some(2), "", "usage: ...", "exit status: 2"),
        Renamed::Refused("usage: ...".into())
    );
    assert_eq!(
        outcome(None, "", "", "signal: 9 (SIGKILL)"),
        Renamed::Refused("not renamed (signal: 9 (SIGKILL))".into())
    );
    assert_eq!(
        outcome(Some(0), "\n", "", "exit status: 0"),
        Renamed::Refused("fx-microharness --rename-agent named no conversation".into())
    );
    assert_eq!(
        outcome(Some(3), "", "", "exit status: 3"),
        Renamed::Locked("another live session holds the conversation".into())
    );
}

#[test]
fn a_missing_program_is_a_refusal() {
    let renamer = CommandRenamer {
        program: "/nonexistent/fx-microharness".into(),
        timeout: Duration::from_secs(1),
    };
    let here = tempfile::tempdir().unwrap();
    let Renamed::Refused(text) = renamer.run(here.path(), STAMP, "x") else {
        panic!("not a refusal")
    };
    assert!(text.contains("can't run"), "{text}");
}

#[test]
fn a_hung_command_is_killed_at_the_timeout() {
    let (_keep, mut renamer) = program("sleep 30");
    renamer.timeout = Duration::from_millis(200);
    let here = tempfile::tempdir().unwrap();
    let Renamed::Refused(text) = renamer.run(here.path(), STAMP, "x") else {
        panic!("not a refusal")
    };
    assert!(text.contains("timeout"), "{text}");
}

#[test]
fn the_renamer_answers_off_the_callers_thread() {
    let (_keep, mut renamer) = program(r#"echo "$2-$3""#);
    let here = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    renamer.rename(
        here.path().to_owned(),
        STAMP.into(),
        "y".into(),
        Box::new(move |result| tx.send(result).unwrap()),
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        Renamed::Done(format!("{STAMP}-y"))
    );
}

#[test]
fn more_than_a_pipe_holds_never_stalls_it() {
    // 200 KB on each stream, past a pipe's 64 KB buffer: read as written
    let (_keep, mut renamer) = program(
        "head -c 200000 /dev/zero | tr '\\0' x >&2; head -c 200000 /dev/zero | tr '\\0' y; echo; echo done",
    );
    renamer.timeout = Duration::from_secs(5);
    let here = tempfile::tempdir().unwrap();
    assert_eq!(
        renamer.run(here.path(), STAMP, "x"),
        Renamed::Done("done".into())
    );
}
