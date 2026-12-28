use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;
use std::time::Duration;

use super::*;

const STAMP: &str = "2026-12-02-170000+0800";

/// a program that runs `script`
fn program(script: &str) -> (tempfile::TempDir, CommandCopier) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake-microharness");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let copier = CommandCopier {
        program: path.display().to_string(),
        timeout: Duration::from_secs(10),
    };
    (dir, copier)
}

#[test]
fn the_command_gets_the_path_and_prints_the_new_stamp() {
    let (_keep, copier) = program(&format!(
        r#"[ "$1" = --new-agent-from-copy ] && [ "$2" = docs/Untitled.agent ] && echo {STAMP}"#
    ));
    let here = tempfile::tempdir().unwrap();
    assert_eq!(
        copier.run(here.path(), "docs/Untitled.agent"),
        Made::Done(STAMP.to_owned())
    );
}

#[test]
fn it_runs_in_the_microspace() {
    let (_keep, copier) = program("pwd -P");
    let here = tempfile::tempdir().unwrap();
    let real = here.path().canonicalize().unwrap();
    assert_eq!(
        copier.run(here.path(), "a.agent"),
        Made::Done(real.display().to_string())
    );
}

#[test]
fn exit_three_is_locked_and_one_a_refusal_with_micas_text() {
    let (_keep, locked) = program("echo 'fx-microharness: error: a.agent is active in another window' >&2; exit 3");
    let (_keep2, refused) = program("echo 'fx-microharness: error: a.agent is no agent package' >&2; exit 1");
    let here = tempfile::tempdir().unwrap();
    assert_eq!(
        locked.run(here.path(), "a.agent"),
        Made::Locked("fx-microharness: error: a.agent is active in another window".to_owned())
    );
    assert_eq!(
        refused.run(here.path(), "a.agent"),
        Made::Refused("fx-microharness: error: a.agent is no agent package".to_owned())
    );
}

#[test]
fn a_silent_success_or_failure_is_a_refusal() {
    assert!(matches!(outcome(Some(0), "\n", "", "exit status: 0"), Made::Refused(_)));
    assert_eq!(
        outcome(Some(2), "", "", "exit status: 2"),
        Made::Refused("no new agent (exit status: 2)".to_owned())
    );
    assert_eq!(
        outcome(Some(3), "", "", "exit status: 3"),
        Made::Locked("another live session holds the package".to_owned())
    );
}

#[test]
fn a_missing_program_is_a_refusal() {
    let copier = CommandCopier {
        program: "/nonexistent/fx-microharness".into(),
        timeout: Duration::from_secs(1),
    };
    let here = tempfile::tempdir().unwrap();
    assert!(matches!(copier.run(here.path(), "a.agent"), Made::Refused(text) if text.starts_with("can't run")));
}

#[test]
fn the_copier_answers_off_the_callers_thread() {
    let (_keep, mut copier) = program(&format!("echo {STAMP}"));
    let here = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    copier.make(
        here.path().to_owned(),
        "a.agent".into(),
        Box::new(move |made| tx.send(made).unwrap()),
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        Made::Done(STAMP.to_owned())
    );
}

#[test]
fn a_command_that_hangs_is_killed_at_the_timeout() {
    let (_keep, mut copier) = program("exec sleep 30");
    copier.timeout = Duration::from_millis(200);
    let here = tempfile::tempdir().unwrap();
    let Made::Refused(text) = copier.run(here.path(), "a.agent") else {
        panic!("not refused")
    };
    assert!(text.starts_with("no new agent (timeout)"), "{text}");
}
