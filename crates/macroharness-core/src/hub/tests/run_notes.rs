//! The harness's notes to its agents through the hub (the suite's design repo's
//! `docs/2026-11-29-startup-shutdown-notes-design.md`): the run file, the
//! start-up note to the last run's live agents only, the quit note to the
//! agents at work, and the account note on a switch; each only to a MICA
//! whose `hello` names `harness-event`.

use super::super::run_notes::{RunAgent, RunFile, QUIT_NOTE};
use super::viewer::sent_up;
use super::*;

const TABS: &str = "2026-11-05-100000+1100-tabs";
const NOTES: &str = "2026-11-06-100000+1100-notes";
const DOCS: &str = "2026-11-07-100000+1100-docs";

/// a conversation's stamp: the first part of its id
fn stamp(id: &str) -> &str {
    &id[..22]
}

/// MICA says hello, naming `features`
fn hello(mica: &Fake, features: &[&str]) {
    mica.says(json!({"type":"hello","protocol":2,"version":"3.70.0","features":features}));
}

/// MICA announces its conversation
fn announce(mica: &Fake, id: &str) {
    mica.says(json!({"type":"conversation-changed","id":&id[23..],"stamp":stamp(id)}));
}

/// the notes the harness sent this MICA, in order
fn notes(mica: &Fake) -> Vec<String> {
    sent_up(mica)
        .iter()
        .filter(|line| line["type"] == "harness-event")
        .map(|line| line["text"].as_str().unwrap().to_owned())
        .collect()
}

/// a macrospace root, with the last run's file when there is one
fn root_after(last: Option<RunFile>) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    if let Some(last) = last {
        last.save(root.path()).unwrap();
    }
    root
}

/// the last run's file, with `live` agents of `ms`
fn last_run(live: &[&str], quit_at: Option<&str>) -> RunFile {
    RunFile {
        started: "2026-11-29 09:00:00+08:00".into(),
        live: live
            .iter()
            .map(|id| RunAgent {
                microspace: "ms".into(),
                stamp: stamp(id).into(),
            })
            .collect(),
        quit_at: quit_at.map(str::to_owned),
        ..RunFile::default()
    }
}

/// this run's live stamps, as its file keeps them
fn live_stamps(rig: &Rig) -> Vec<String> {
    RunFile::read(rig.root.path())
        .map(|run| run.live.into_iter().map(|agent| agent.stamp).collect())
        .unwrap_or_default()
}

#[test]
fn with_no_last_run_file_no_note_and_this_runs_file_follows_the_agents() {
    let rig = Rig::over(root_after(None), |_| {});
    let human = rig.client();
    let (_session, mica) = rig.start(&human);
    hello(&mica, &["harness-event"]);
    announce(&mica, TABS);
    wait_for("the agent live", || live_stamps(&rig) == [stamp(TABS)]);
    let run = RunFile::read(rig.root.path()).unwrap();
    assert!(!run.started.is_empty());
    assert_eq!(run.quit_at, None);
    assert!(notes(&mica).is_empty());
}

#[test]
fn after_a_quit_the_note_goes_once_to_the_last_runs_live_agents_that_hear_it() {
    let last = last_run(&[TABS, NOTES], Some("2026-11-29 17:46:12+08:00"));
    let rig = Rig::over(root_after(Some(last)), |_| {});
    let human = rig.client();
    let (_tabs, tabs) = rig.start(&human);
    let (_notes, older) = rig.start(&human);
    let (_docs, docs) = rig.start(&human);
    // the stamp known before the hello, and after it
    announce(&tabs, TABS);
    hello(&tabs, &["harness-event"]);
    hello(&older, &["place"]);
    announce(&older, NOTES);
    hello(&docs, &["harness-event"]);
    announce(&docs, DOCS);
    wait_for("all three live", || live_stamps(&rig).len() == 3);
    wait_for("the note", || notes(&tabs).len() == 1);
    let note = &notes(&tabs)[0];
    assert!(note.starts_with("FXMacroscope started at "), "{note}");
    assert!(note.ends_with(", after a quit at 17:46+08:00"), "{note}");
    // once only, however many lines follow
    tabs.says(prompt());
    announce(&tabs, TABS);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(notes(&tabs).len(), 1);
    assert!(notes(&older).is_empty(), "its MICA can't hear one");
    assert!(notes(&docs).is_empty(), "not live in the last run");
}

#[test]
fn after_a_crash_the_note_says_an_unexpected_stop() {
    let rig = Rig::over(root_after(Some(last_run(&[TABS], None))), |_| {});
    let human = rig.client();
    let (_session, mica) = rig.start(&human);
    hello(&mica, &["harness-event"]);
    announce(&mica, TABS);
    wait_for("the note", || notes(&mica).len() == 1);
    let note = &notes(&mica)[0];
    assert!(note.starts_with("FXMacroscope started at "), "{note}");
    assert!(note.ends_with(", after an unexpected stop"), "{note}");
}

#[test]
fn a_quit_tells_the_agents_at_work_and_leaves_every_one_it_ends_live() {
    let rig = Rig::over(root_after(None), |_| {});
    let human = rig.client();
    let (_tabs, tabs) = rig.start(&human);
    let (_notes, idle) = rig.start(&human);
    hello(&tabs, &["harness-event"]);
    tabs.says(json!({"type":"title","activity":"working"}));
    announce(&tabs, TABS);
    hello(&idle, &["harness-event"]);
    announce(&idle, NOTES);
    wait_for("both live", || live_stamps(&rig).len() == 2);
    let root = rig.shutdown_keeping_root();
    assert_eq!(notes(&tabs), [QUIT_NOTE]);
    assert!(notes(&idle).is_empty(), "not at work");
    let run = RunFile::read(root.path()).unwrap();
    assert!(run.quit_at.is_some());
    let stamps: Vec<&str> = run.live.iter().map(|agent| agent.stamp.as_str()).collect();
    assert_eq!(stamps, [stamp(TABS), stamp(NOTES)]);
}

#[test]
fn a_note_from_a_client_is_refused_as_the_harnesss_own() {
    let rig = Rig::over(root_after(None), |_| {});
    let human = rig.client();
    let (session, mica) = rig.start(&human);
    human.input(&session, json!({"type":"harness-event","text":"FXMacroscope is quitting now"}));
    assert!(human.error().contains("harness's own"));
    assert!(notes(&mica).is_empty());
}

#[test]
fn an_account_switch_tells_every_live_agent_once_and_the_first_read_none() {
    let rig = Rig::over(root_after(None), |settings| {
        settings.account_check = Duration::from_millis(50);
    });
    let human = rig.client();
    let (_session, mica) = rig.start(&human);
    hello(&mica, &["harness-event"]);
    announce(&mica, TABS);
    wait_for("the agent live", || live_stamps(&rig) == [stamp(TABS)]);
    // the first read, with no record: `default` active, and no note
    thread::sleep(Duration::from_millis(200));
    assert!(notes(&mica).is_empty());
    let state = rig.root.path().join("ms/.microspace/test-state");
    std::fs::create_dir_all(&state).unwrap();
    let text = json!({"active":"work","accounts":{"work":{"dir":"dir"}}}).to_string();
    std::fs::write(state.join("claude-accounts.json.partial"), text).unwrap();
    std::fs::rename(
        state.join("claude-accounts.json.partial"),
        state.join("claude-accounts.json"),
    )
    .unwrap();
    wait_for("the account note", || notes(&mica).len() == 1);
    let note = &notes(&mica)[0];
    assert!(note.starts_with("Claude account switched to work at "), "{note}");
    thread::sleep(Duration::from_millis(200));
    assert_eq!(notes(&mica).len(), 1, "one note a switch");
}
