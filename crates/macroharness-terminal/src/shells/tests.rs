//! A folder session's shells, alone: their order, the places they report,
//! the watchers, and the agent's calls that still reach maha

use serde_json::json;

use super::*;

#[test]
fn shells_are_listed_sandboxed_first_then_the_unsandboxed_one() {
    let mut names = vec!["!", "3", "1", "2"];
    names.sort_by(|a, b| order(a).cmp(&order(b)));
    assert_eq!(names, ["1", "2", "3", "!"]);
}

#[test]
fn a_place_is_inside_the_microspace_or_outside_it() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("docs")).unwrap();
    let real = root.path().canonicalize().unwrap();
    let docs = root.path().join("docs");
    assert_eq!(
        place(&real, root.path(), docs.to_str().unwrap()),
        (Some("docs".into()), None)
    );
    assert_eq!(
        place(&real, root.path(), root.path().to_str().unwrap()),
        (Some(".".into()), None)
    );
    assert_eq!(place(&real, root.path(), "/"), (None, Some("/".into())));
}

#[test]
fn a_session_with_no_starter_gives_a_new_shell_to_the_latest_watcher() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = Shells::new(root.path(), None);
    assert!(shells.recent.is_empty());
    shells.catch_up(4);
    shells.catch_up(5);
    shells.touch(4);
    assert_eq!(shells.recent, [5, 4]);
    shells.detached(4);
    assert_eq!(shells.recent, [5]);
    assert!(shells.handover().is_empty(), "no shell is open");
}

#[test]
fn the_agents_own_shell_calls_are_refused_failed_as_its_toolbox_answers_them() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = Shells::new(root.path(), Some(7));
    for kind in ["shell-run", "shell-wait", "shell-interrupt"] {
        let told = shells.refuse_call(&json!({"type": kind, "call": "c1", "command": "ls"}));
        let answer: Value = serde_json::from_str(&told.to_mica[0]).unwrap();
        assert_eq!(answer["type"], "shell-refused", "{kind}");
        assert_eq!(answer["call"], "c1");
        assert_eq!(answer["reason"], "failed");
        assert_eq!(answer["detail"], REFUSED);
    }
    let told = shells.refuse_call(&json!({"type": "shell-run", "command": "ls"}));
    assert!(told.to_mica.is_empty() && told.notes.len() == 1, "no call to answer");
}

#[test]
fn a_remote_clients_line_never_runs_in_the_unsandboxed_shell() {
    let root = tempfile::tempdir().unwrap();
    let mut shells = Shells::new(root.path(), Some(7));
    shells.choose(&json!({"text": "$ ls", "shell": "!"}), true);
    let told = shells.gate(&json!({"command": "ls", "shared": false}));
    assert!(matches!(
        serde_json::from_str(&told.to_mica[0]),
        Ok(GateReply::Eof)
    ));
    assert!(told.to_link.is_empty(), "nothing goes down the link");
    assert!(told.notes[0].contains("remote client"));
}
