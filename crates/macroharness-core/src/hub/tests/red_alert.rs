//! The Red Alert command through the hub (`hub::red_alert`): a request or
//! a typed line declares, ends and lifts it; turning it on stops every
//! agent session, with a mark that stays when the alert ends.

use macroharness_sessions::viewer::Remembered;
use microprotocol::file_session::About;

use super::files::conversation;
use super::mail::listed;
use super::starting::answer;
use super::stopping::{rig_with, running as start_running};
use super::*;

const TABS: &str = "2026-11-13-100000+1100";
const NOTES: &str = "2026-11-13-120000+1100";
const IDLE: &str = "2026-11-13-140000+1100";

/// a rig whose Red Alert record is at the returned path (not written)
fn alert_rig() -> (Rig, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("red-alert.toml");
    // the folder lives as long as the test process
    std::mem::forget(dir);
    let file = path.clone();
    let rig = rig_with(move |settings| settings.red_alert_file = Some(file.clone()));
    (rig, path)
}

/// a folder agent running in a session of its own, once the hub knows its stamp (MICA's
/// `conversation-changed` comes over its own socket, so a client's round trip proves nothing)
fn running(rig: &Rig, stamp: &str, name: &str) -> (String, Fake) {
    let (session, mica) = start_running(rig, stamp, name);
    let a = rig.client();
    wait_for("the agent's conversation", || {
        listed(&a, &session)["conversation"].is_string()
    });
    (session, mica)
}

/// wait for the answer to `req`: whether it was ok, and its text
fn answered(a: &Watcher, req: &str) -> (bool, String) {
    match a.until(|line| {
        matches!(line, Outbound::RedAlertAnswer { req: Some(r), .. } if r == req)
    }) {
        Outbound::RedAlertAnswer { ok, detail, .. } => (ok, detail),
        other => panic!("{other:?}"),
    }
}

/// wait for the answer to a typed line
fn answered_typed(a: &Watcher) -> (bool, String) {
    match a.until(|line| matches!(line, Outbound::RedAlertAnswer { req: None, .. })) {
        Outbound::RedAlertAnswer { ok, detail, .. } => (ok, detail),
        other => panic!("{other:?}"),
    }
}

fn request(a: &Watcher, req: &str, action: &str, topic: &str) {
    a.send(json!({"type":"red-alert","req":req,"action":action,"topic":topic}));
}

fn marks(rig: &Rig) -> usize {
    Remembered::read(rig.root.path()).unwrap().stops.len()
}

#[test]
fn a_declare_request_is_answered_and_stops_every_agent_session() {
    let (rig, _) = alert_rig();
    let (tabs_session, _tabs) = running(&rig, TABS, "tabs");
    let (notes_session, _notes) = running(&rig, NOTES, "notes");
    let a = rig.client();
    request(&a, "r1", "declare", "the cap");
    assert_eq!(answered(&a, "r1"), (true, "Red Alert declared: the cap".into()));
    a.settle();
    for session in [&tabs_session, &notes_session] {
        let stop = listed(&a, session)["stop"].clone();
        assert_eq!(stop["state"], "stopped", "{stop}");
    }
}

#[test]
fn each_answer_says_what_happened() {
    let (rig, _) = alert_rig();
    let (_session, _tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    request(&a, "r0", "status", "");
    assert_eq!(answered(&a, "r0"), (true, "No Red Alert is on".into()));
    request(&a, "r1", "declare", "the cap");
    assert_eq!(answered(&a, "r1").1, "Red Alert declared: the cap");
    request(&a, "r2", "declare", "the queue");
    assert_eq!(answered(&a, "r2").1, "Red Alert retitled: the queue");
    request(&a, "r3", "status", "");
    let (ok, detail) = answered(&a, "r3");
    assert!(ok && detail.contains("the queue") && detail.contains("1 agents held"), "{detail}");
    request(&a, "r4", "off", "");
    assert_eq!(answered(&a, "r4").1, "Red Alert ended: 1 agents still held");
    request(&a, "r5", "off", "");
    assert_eq!(answered(&a, "r5").1, "No Red Alert is on");
}

#[test]
fn ending_the_alert_keeps_the_marks_and_let_all_go_lifts_them() {
    let (rig, _) = alert_rig();
    let (session, _tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    request(&a, "r1", "declare", "the cap");
    assert!(answered(&a, "r1").0);
    request(&a, "r2", "off", "");
    assert!(answered(&a, "r2").0);
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped", "off keeps the marks");
    request(&a, "r3", "let-all-go", "");
    assert_eq!(answered(&a, "r3").1, "Let 1 agents go");
    a.settle();
    assert!(listed(&a, &session).get("stop").is_none());
}

#[test]
fn a_retitle_keeps_builds_and_started() {
    let (rig, path) = alert_rig();
    let (_session, _tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    let record = "topic = \"the cap\"\nstarted = \"2026-12-15T22:19:00+08:00\"\nby = \"human\"\nbuilds = 3\n";
    std::fs::write(&path, record).unwrap();
    a.until(|line| matches!(line, Outbound::RedAlert { alert: Some(_) }));
    request(&a, "r1", "declare", "the queue");
    assert!(answered(&a, "r1").0);
    let now = super::super::red_alert::read(&path).unwrap();
    assert_eq!(now.topic, "the queue");
    assert_eq!(now.builds, Some(3));
    assert_eq!(now.started, "2026-12-15T22:19:00+08:00");
}

#[test]
fn a_typed_line_is_the_hubs_from_an_idle_agent_and_from_a_busy_one() {
    let (rig, _) = alert_rig();
    let (session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    // idle: an `input` line
    tabs.says(super::prompt());
    a.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"/red-alert the cap"}}));
    assert_eq!(answered_typed(&a), (true, "Red Alert declared: the cap".into()));
    // the alert took the agent down; its line was never sent
    assert!(tabs.received().is_empty(), "{:?}", tabs.received());
}

#[test]
fn a_typed_line_queued_to_a_busy_agent_is_taken_too() {
    let (rig, _) = alert_rig();
    let (session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    tabs.says(json!({"type":"title","activity":"working"}));
    a.send(json!({"type":"queue","session":session,"text":"/red-alert status"}));
    assert_eq!(answered_typed(&a), (true, "No Red Alert is on".into()));
    assert!(tabs.received().is_empty(), "{:?}", tabs.received());
}

#[test]
fn a_line_with_an_origin_passes_to_the_agent_untouched() {
    let (rig, _) = alert_rig();
    let (session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    tabs.says(super::prompt());
    a.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"/red-alert off","origin":"schedule"}}));
    wait_for("the line", || !tabs.received().is_empty());
    // the agent is at work on the first line until it is back at its prompt
    tabs.says(super::prompt());
    a.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"red alert","origin":"agent"}}));
    wait_for("the second line", || tabs.received().len() == 2);
}

#[test]
fn a_start_of_an_inactive_agent_is_held_and_marks_it() {
    let (rig, _) = alert_rig();
    conversation(rig.root.path(), &format!("{IDLE}-idle"), &About::Folder);
    let a = rig.client();
    request(&a, "r1", "declare", "the cap");
    assert!(answered(&a, "r1").0);
    assert_eq!(marks(&rig), 0);
    a.send(json!({"type":"start","req":"s","kind":"agent","location":"ms","payload":{"conversation":"idle"}}));
    a.settle();
    assert_eq!(marks(&rig), 1, "the agent is marked, not started");
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn a_line_queued_before_the_alert_is_not_sent_while_its_agent_is_marked() {
    let (rig, _) = alert_rig();
    let (session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    tabs.says(json!({"type":"title","activity":"working"}));
    a.send(json!({"type":"queue","session":session,"text":"and tabs"}));
    a.settle();
    request(&a, "r1", "declare", "the cap");
    assert!(answered(&a, "r1").0);
    tabs.says(super::prompt());
    a.settle();
    assert!(tabs.received().is_empty(), "{:?}", tabs.received());
    assert_eq!(marks(&rig), 1);
}

#[test]
fn outside_the_tree_kill_takes_a_surviving_child_and_spares_a_gone_one() {
    use microprotocol_util::process::{descendants, snapshot};
    use std::os::unix::process::CommandExt;
    // in a group of its own, as a shell's tool is
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    let tree: Vec<_> = descendants(&snapshot(), i32::try_from(std::process::id()).unwrap())
        .into_iter()
        .filter(|process| process.pid == pid)
        .collect();
    assert_eq!(tree.len(), 1, "the child is in the snapshot");
    super::super::restart::kill_tree(&tree);
    let status = child.wait().unwrap();
    assert!(!status.success(), "{status:?}");
    // a snapshot of a process that is gone kills nothing
    super::super::restart::kill_tree(&tree);
}

#[test]
fn a_micas_declare_is_answered_with_stop_answer() {
    let (rig, _) = alert_rig();
    let (_session, tabs) = running(&rig, TABS, "tabs");
    tabs.says(json!({"type":"red-alert","req":"t1","topic":"the cap"}));
    let said = answer(&tabs, "t1");
    assert_eq!(said["type"], "stop-answer", "{said}");
    assert_eq!(said["ok"], true, "{said}");
    // the declaring agent is then stopped too (its engage waited for the answer)
    let a = rig.client();
    a.settle();
    assert_eq!(listed(&a, &_session)["stop"]["state"], "stopped");
}
