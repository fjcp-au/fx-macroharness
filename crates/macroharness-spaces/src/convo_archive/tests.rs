use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use super::*;

const A: &str = "2026-11-05-100000+1100-tabs";

/// a program that runs `script`
fn program(script: &str) -> (tempfile::TempDir, CommandArchiver) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake-microharness");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let archiver = CommandArchiver {
        program: path.display().to_string(),
        timeout: Duration::from_secs(10),
    };
    (dir, archiver)
}

#[test]
fn the_command_gets_the_id_and_who_asked_and_its_json_is_read() {
    let (_keep, archiver) = program(
        r#"[ "$1 $3 $5" = "--archive-agent --by --json" ] || exit 2
echo "warning" >&2
echo "{\"conversation\":\"$2\",\"archived\":\"z_archive/$4.agent\",\"mail_recipient_cleared\":true}""#,
    );
    let here = tempfile::tempdir().unwrap();
    let done = archiver.run(here.path(), A, microprotocol::agents::STARTER_FELIX).unwrap();
    assert_eq!(
        done,
        Archived {
            conversation: A.into(),
            archived: format!("z_archive/{}.agent", microprotocol::agents::STARTER_FELIX).into(),
            mail_recipient_cleared: true,
        }
    );
}

#[test]
fn a_failure_keeps_mica_s_kind_and_is_a_sentence() {
    let here = tempfile::tempdir().unwrap();
    let (_keep, archiver) =
        program(r#"echo '{"error":"locked","message":"a session holds it"}' >&2; exit 5"#);
    let refused = archiver.run(here.path(), A, "auto").unwrap_err();
    assert!(refused.locked());
    assert_eq!(
        refused.message,
        "agent not archived (locked): a session holds it"
    );

    let (_keep, archiver) =
        program(r#"echo '{"error":"not-found","message":"no agent"}' >&2; exit 3"#);
    let refused = archiver.run(here.path(), A, microprotocol::agents::STARTER_FELIX).unwrap_err();
    assert_eq!(refused.kind, "not-found");
    assert!(!refused.locked());

    let (_keep, archiver) = program("echo boom >&2; exit 1");
    let refused = archiver.run(here.path(), A, microprotocol::agents::STARTER_FELIX).unwrap_err();
    assert_eq!(refused.kind, "failed");
    assert!(refused.message.ends_with("): boom"), "{}", refused.message);

    let (_keep, archiver) = program("echo not json");
    assert!(archiver
        .run(here.path(), A, microprotocol::agents::STARTER_FELIX)
        .unwrap_err()
        .message
        .contains("unreadable"));

    let (_keep, archiver) = program(r#"echo '{"conversation":"x"}'"#);
    assert!(archiver
        .run(here.path(), A, microprotocol::agents::STARTER_FELIX)
        .unwrap_err()
        .message
        .contains("named no place"));
}

#[test]
fn a_command_that_hangs_is_killed_at_the_timeout() {
    let here = tempfile::tempdir().unwrap();
    let (_keep, mut archiver) = program("sleep 30");
    archiver.timeout = Duration::from_millis(200);
    let refused = archiver.run(here.path(), A, microprotocol::agents::STARTER_FELIX).unwrap_err();
    assert_eq!(refused.kind, "timeout");
}

#[test]
fn a_missing_program_is_a_refusal() {
    let here = tempfile::tempdir().unwrap();
    let archiver = CommandArchiver {
        program: here.path().join("nowhere").display().to_string(),
        timeout: Duration::from_secs(1),
    };
    let refused = archiver.run(here.path(), A, microprotocol::agents::STARTER_FELIX).unwrap_err();
    assert!(refused.message.starts_with("can't run"), "{}", refused.message);
}

#[test]
fn a_sweep_gets_the_days_and_reads_what_was_deleted_and_what_failed() {
    let here = tempfile::tempdir().unwrap();
    let (_keep, archiver) = program(
        r#"[ "$1 $2 $3" = "--sweep-archive 30 --json" ] || exit 2
echo '{"deleted":["z_archive/a.agent","z_archive/b.agent"],"failed":[]}'"#,
    );
    let swept = archiver.sweep_one(here.path(), 30).unwrap();
    assert_eq!(swept.deleted, ["z_archive/a.agent", "z_archive/b.agent"]);
    assert!(swept.failed.is_empty());

    let (_keep, archiver) = program(
        r#"echo '{"deleted":[],"failed":[{"agent":"z_archive/c.agent","message":"in use"}]}'; exit 1"#,
    );
    let swept = archiver.sweep_one(here.path(), 7).unwrap();
    assert!(swept.deleted.is_empty());
    assert_eq!(swept.failed, [("z_archive/c.agent".into(), "in use".into())]);
}

#[test]
fn a_sweep_s_usage_error_or_unreadable_answer_is_a_refusal() {
    let here = tempfile::tempdir().unwrap();
    let (_keep, archiver) =
        program(r#"echo '{"error":"usage","message":"DAYS must be 1 or more"}' >&2; exit 2"#);
    let refused = archiver.sweep_one(here.path(), 1).unwrap_err();
    assert_eq!(refused.kind, "usage");
    assert_eq!(
        refused.message,
        "archive not swept (usage): DAYS must be 1 or more"
    );

    let (_keep, archiver) = program("echo not json");
    let refused = archiver.sweep_one(here.path(), 1).unwrap_err();
    assert!(refused.message.contains("unreadable"), "{}", refused.message);

    let (_keep, archiver) = program("echo boom >&2; exit 1");
    let refused = archiver.sweep_one(here.path(), 1).unwrap_err();
    assert!(refused.message.ends_with("): boom"), "{}", refused.message);
}

#[test]
fn a_sweep_reports_each_microspace_in_order() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (_keep, mut archiver) = program(r#"echo "{\"deleted\":[\"$(basename "$PWD")\"]}""#);
    let (tx, rx) = std::sync::mpsc::channel();
    archiver.sweep(
        vec![one.path().into(), two.path().into()],
        30,
        Box::new(move |swept| tx.send(swept).unwrap()),
    );
    let swept = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let names: Vec<_> = swept
        .iter()
        .map(|(dir, result)| (dir.clone(), result.clone().unwrap().deleted))
        .collect();
    let name = |dir: &tempfile::TempDir| dir.path().file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(
        names,
        [
            (one.path().to_path_buf(), vec![name(&one)]),
            (two.path().to_path_buf(), vec![name(&two)]),
        ]
    );
}

#[test]
fn what_a_command_says_is_read_from_its_last_json_line_or_refused() {
    assert!(parse_swept("not json\n").unwrap_err().contains("unreadable"));
    assert!(parse_swept(r#"{"failed":[]}"#).unwrap_err().contains("no deletions"));
    // a failure with no text for its agent or message reads as empty ones
    let swept = parse_swept("a warning\n{\"deleted\":[\"x\"],\"failed\":[{\"agent\":\"y\"}]}\n").unwrap();
    assert_eq!(swept.deleted, ["x"]);
    assert_eq!(swept.failed, [("y".to_owned(), String::new())]);
    assert!(parse_archived("").unwrap_err().contains("unreadable"));
    assert!(parse_archived(r#"{"archived":"z"}"#).unwrap_err().contains("no agent"));
    assert!(parse_archived(r#"{"conversation":"c"}"#).unwrap_err().contains("no place"));
    let archived = parse_archived(r#"{"conversation":"c","archived":"z","mail_recipient_cleared":true}"#).unwrap();
    assert!(archived.mail_recipient_cleared);
}
