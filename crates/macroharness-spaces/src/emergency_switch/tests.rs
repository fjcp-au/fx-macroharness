use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;
use std::time::Duration;

use super::*;

const STAMP: &str = "2026-11-28-140000+1100";

/// a program that runs `script`
fn program(script: &str) -> (tempfile::TempDir, CommandSwitcher) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake-microharness");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let switcher = CommandSwitcher {
        program: path.display().to_string(),
        timeout: Duration::from_secs(10),
    };
    (dir, switcher)
}

#[test]
fn the_command_gets_the_flag_target_and_asker_and_its_result_is_read() {
    let (_keep, switcher) = program(
        r#"[ "$1 $2 $4 $6" = "--emergency-on --agent --by --json" ] || exit 2
printf '{"agent":"%s","outcome":"switched","detail":"%s"}\n' "$3" "$5""#,
    );
    let here = tempfile::tempdir().unwrap();
    let got = switcher.run(here.path(), STAMP, true, microprotocol::agents::STARTER_FELIX);
    assert_eq!(
        (got.agent.as_str(), got.outcome),
        (STAMP, Outcome::Switched),
        "{got:?}"
    );
    assert_eq!(got.detail, microprotocol::agents::STARTER_FELIX);
}

#[test]
fn off_is_the_other_flag_and_it_runs_in_the_microspace() {
    let (_keep, switcher) = program(
        r#"[ "$1" = --emergency-off ] || exit 2
printf '{"agent":"%s","outcome":"already","detail":"%s"}\n' "$3" "$(pwd -P)""#,
    );
    let here = tempfile::tempdir().unwrap();
    let real = here.path().canonicalize().unwrap();
    let got = switcher.run(here.path(), STAMP, false, "ms/agent");
    assert_eq!(got.outcome, Outcome::Already);
    assert_eq!(got.detail, real.display().to_string());
}

#[test]
fn a_held_agent_is_not_switched() {
    let (_keep, switcher) = program(
        r#"echo '{"agent":"x","outcome":"refused","detail":"a session runs this agent"}'; exit 5"#,
    );
    let here = tempfile::tempdir().unwrap();
    let got = switcher.run(here.path(), STAMP, true, microprotocol::agents::STARTER_FELIX);
    assert_eq!(got.outcome, Outcome::NotSwitched);
    assert_eq!(got.detail, "a session runs this agent");
}

#[test]
fn a_plain_refusal_carries_micas_text() {
    let got = outcome(
        STAMP,
        Some(1),
        "",
        "fx-microharness: no agent matching 'x'\n",
    );
    assert_eq!(
        (got.agent.as_str(), got.outcome),
        (STAMP, Outcome::NotSwitched)
    );
    assert_eq!(got.detail, "fx-microharness: no agent matching 'x'");
    let got = outcome(STAMP, Some(5), "", "");
    assert_eq!(got.outcome, Outcome::NotSwitched);
}

#[test]
fn an_older_mica_is_refused_never_switched() {
    for (code, stdout) in [
        (Some(2), ""),
        (Some(0), ""),
        (Some(0), "Switched."),
        (None, ""),
    ] {
        let got = outcome(
            STAMP,
            code,
            stdout,
            "error: unexpected argument '--emergency-on'",
        );
        assert_eq!(got.outcome, Outcome::Refused, "{code:?} {stdout:?}");
        assert_eq!(got.detail, UPDATE_MICA);
    }
}

#[test]
fn a_missing_program_is_a_refusal_and_a_hung_one_is_left_at_the_timeout() {
    let missing = CommandSwitcher {
        program: "/nonexistent/fx-microharness".into(),
        timeout: Duration::from_secs(1),
    };
    let here = tempfile::tempdir().unwrap();
    let got = missing.run(here.path(), STAMP, true, microprotocol::agents::STARTER_FELIX);
    assert_eq!(got.outcome, Outcome::Refused);
    assert!(got.detail.contains("can't run"), "{got:?}");
    let (_keep, mut hung) = program("sleep 30");
    hung.timeout = Duration::from_millis(200);
    let got = hung.run(here.path(), STAMP, true, microprotocol::agents::STARTER_FELIX);
    assert_eq!(got.outcome, Outcome::NotSwitched);
    assert!(got.detail.contains("more than"), "{got:?}");
}

#[test]
fn the_switcher_answers_off_the_callers_thread() {
    let (_keep, mut switcher) = program(r#"echo "{\"agent\":\"$3\",\"outcome\":\"switched\"}""#);
    let here = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    switcher.switch(
        here.path().to_owned(),
        STAMP.into(),
        true,
        microprotocol::agents::STARTER_FELIX.into(),
        Box::new(move |result| tx.send(result).unwrap()),
    );
    let got = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        (got.agent.as_str(), got.outcome),
        (STAMP, Outcome::Switched)
    );
}
