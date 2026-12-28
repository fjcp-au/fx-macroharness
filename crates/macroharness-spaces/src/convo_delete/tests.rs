use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;
use std::time::Duration;

use super::*;

const A: &str = "2026-11-05-100000+1100-tabs";
const B: &str = "2026-11-01-100000+1100";

fn convos() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for id in [A, B] {
        fs::create_dir_all(dir.path().join(id)).unwrap();
    }
    dir
}

#[test]
fn a_name_a_stamp_or_a_prefix_resolves_when_it_is_unique() {
    let dir = convos();
    assert_eq!(resolve(dir.path(), A).unwrap(), A);
    assert_eq!(resolve(dir.path(), "2026-11-05-100000+1100").unwrap(), A);
    assert_eq!(resolve(dir.path(), "2026-11-05").unwrap(), A);
    assert_eq!(resolve(dir.path(), B).unwrap(), B);
    assert!(resolve(dir.path(), "2026-11")
        .unwrap_err()
        .contains("more than one"));
    assert!(resolve(dir.path(), "nope")
        .unwrap_err()
        .contains("no conversation"));
    assert!(resolve(dir.path(), "")
        .unwrap_err()
        .contains("no conversation"));
}

/// a program that runs `script`
fn program(script: &str) -> (tempfile::TempDir, CommandDeleter) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake-microharness");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let deleter = CommandDeleter {
        program: path.display().to_string(),
        timeout: Duration::from_secs(10),
    };
    (dir, deleter)
}

#[test]
fn the_command_gets_the_id_and_its_json_is_read() {
    let (_keep, deleter) = program(
        r#"echo "{\"deleted\":\"$2\",\"bin\":\"/home/user/.Trash/$2\",\"mail_recipient_cleared\":true}""#,
    );
    let here = tempfile::tempdir().unwrap();
    let done = deleter.run(here.path(), A).unwrap();
    assert_eq!(
        done,
        Deleted {
            deleted: A.into(),
            bin: Some(format!("/home/user/.Trash/{A}")),
            mail_recipient_cleared: true
        }
    );

    // off macOS MICA removes it, and says `bin` null
    let (_keep, deleter) =
        program(r#"echo "{\"deleted\":\"$2\",\"bin\":null,\"mail_recipient_cleared\":false}""#);
    assert_eq!(deleter.run(here.path(), A).unwrap().bin, None);
}

#[test]
fn a_failure_is_a_sentence() {
    let here = tempfile::tempdir().unwrap();
    let (_keep, deleter) =
        program(r#"echo '{"error":"locked","message":"a session holds it"}' >&2; exit 5"#);
    assert_eq!(
        deleter.run(here.path(), A).unwrap_err(),
        "agent not moved to the Bin (locked): a session holds it"
    );

    let (_keep, deleter) = program("echo boom >&2; exit 1");
    let error = deleter.run(here.path(), A).unwrap_err();
    assert!(error.ends_with("): boom"), "{error}");

    let (_keep, deleter) = program("echo not json");
    assert!(deleter
        .run(here.path(), A)
        .unwrap_err()
        .contains("unreadable"));
    let (_keep, deleter) = program("echo '{}'");
    assert!(deleter
        .run(here.path(), A)
        .unwrap_err()
        .contains("named no conversation"));

    let missing = CommandDeleter {
        program: "/nonexistent/fx".into(),
        timeout: Duration::from_secs(10),
    };
    assert!(missing
        .run(here.path(), A)
        .unwrap_err()
        .contains("can't run"));
}

#[test]
fn a_command_that_hangs_is_killed_at_the_timeout() {
    let (_keep, mut deleter) = program("sleep 30");
    deleter.timeout = Duration::from_millis(150);
    let here = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let error = deleter.run(here.path(), A).unwrap_err();
    assert!(
        error.starts_with("agent not moved to the Bin (timeout):"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn the_trait_answers_from_another_thread() {
    let (_keep, mut deleter) = program(r#"echo "{\"deleted\":\"$2\"}""#);
    let here = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    deleter.delete(
        here.path().to_owned(),
        A.into(),
        Box::new(move |result| tx.send(result).unwrap()),
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(),
        Deleted {
            deleted: A.into(),
            bin: None,
            mail_recipient_cleared: false
        }
    );
}

#[test]
fn the_default_names_a_program() {
    assert!(CommandDeleter::default()
        .program
        .ends_with(CommandDeleter::PROGRAM));
}

#[test]
fn an_agent_in_an_agents_store_resolves() {
    let root = tempfile::tempdir().unwrap();
    for id in [A, B] {
        fs::create_dir_all(root.path().join(".microspace/agents").join(id)).unwrap();
    }
    let store = crate::conversations::directory(root.path());
    assert_eq!(store, root.path().join(".microspace/agents"));
    assert_eq!(resolve(&store, "2026-11-05").unwrap(), A);
    assert_eq!(resolve(&store, B).unwrap(), B);
}

#[test]
fn a_package_resolves_to_its_id_and_its_stamp_is_read_from_its_files() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(".microspace/agents").join(B)).unwrap();
    let package = root.path().join("tabs.agent-test");
    fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = serde_json::json!({"format":"fx-agent","version":1,"stamp":"2026-11-05-100000+1100","name":"Tabs"});
    fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let store = crate::conversations::directory(root.path());
    for asked in ["tabs.agent-test", "2026-11-05-100000+1100", "2026-11-05", "tabs"] {
        assert_eq!(resolve(&store, asked).unwrap(), "tabs.agent-test", "asked by {asked}");
    }
    assert_eq!(resolve(&store, B).unwrap(), B);
    assert_eq!(
        crate::conversations::stamp_in(&store, "tabs.agent-test"),
        "2026-11-05-100000+1100"
    );
    assert_eq!(crate::conversations::stamp_in(&store, B), B);
}
