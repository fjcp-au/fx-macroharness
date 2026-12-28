//! The note to the stopper (item 101150): the human lifting an agent's stop
//! tells the agent that set it, at once when a session of it hears notes,
//! else owed in the run file, across a relaunch, for seven days.

use microprotocol::file_session::About;
use microprotocol_util::clock::LocalTime;

use super::super::run_notes::{RunFile, RunNote};
use super::files::conversation;
use super::starting::answer;
use super::stopping::{rig_with, running};
use super::viewer::sent_up;
use super::*;

const BOSS: &str = "2026-11-13-080000+1100";
const TABS: &str = "2026-11-13-100000+1100";
const NOTES: &str = "2026-11-13-120000+1100";

/// MICA says hello, hearing notes or not
fn hello(mica: &Fake, hears: bool) {
    let features: &[&str] = if hears { &["harness-event"] } else { &[] };
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":features}));
}

/// the notes the harness sent this MICA, in order
fn notes(mica: &Fake) -> Vec<String> {
    sent_up(mica)
        .iter()
        .filter(|line| line["type"] == "harness-event")
        .map(|line| line["text"].as_str().unwrap().to_owned())
        .collect()
}

/// the notes the run file owes
fn owed(rig: &Rig) -> Vec<RunNote> {
    RunFile::read(rig.root.path())
        .map(|run| run.notes)
        .unwrap_or_default()
}

/// `boss` stops the agent `name`
fn boss_stops(boss: &Fake, name: &str) {
    boss.says(json!({"type":"stop-after-turn","req":"st","agent":name}));
    assert_eq!(answer(boss, "st")["ok"], true);
}

/// a note that says the human `did` it to `agent`
fn says(note: &str, did: &str, agent: &str) -> bool {
    note.starts_with(&format!("The human {did} {agent} at ")) && note.contains(", lifting your stop of ")
}

#[test]
fn a_running_stopper_that_hears_notes_is_told_of_humans_carry_on() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    hello(&boss, true);
    let (_, tabs) = running(&rig, TABS, "tabs");
    tabs.says(prompt());
    boss_stops(&boss, "tabs");
    let a = rig.client();
    a.settle();

    a.send(json!({"type":"carry-on","agent":"ms/tabs"}));
    wait_for("the note", || notes(&boss).len() == 1);
    assert!(says(&notes(&boss)[0], "carried on", "ms/tabs"), "{:?}", notes(&boss));
    assert!(notes(&tabs).is_empty());
    assert!(owed(&rig).is_empty());
}

#[test]
fn a_stopper_that_cant_hear_is_owed_the_note_until_it_can() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    hello(&boss, false);
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    boss_stops(&boss, "notes");
    let a = rig.client();
    a.settle();

    // The human's confirmed start lifts it
    a.send(
        json!({"type":"start","req":"r","kind":"agent","location":"ms",
        "payload":{"conversation":NOTES},"lift_stop":true}),
    );
    a.until(|line| matches!(line, Outbound::Started { .. }));
    a.settle();
    let kept = owed(&rig);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!((kept[0].microspace.as_str(), kept[0].stamp.as_str()), ("ms", BOSS));
    assert!(says(&kept[0].text, "started", "ms/notes"), "{kept:?}");
    assert!(notes(&boss).is_empty());

    // its MICA now hears notes: told once, and no longer owed
    hello(&boss, true);
    wait_for("the note", || notes(&boss).len() == 1);
    assert!(says(&notes(&boss)[0], "started", "ms/notes"));
    a.settle();
    assert!(owed(&rig).is_empty());
    boss.says(prompt());
    a.settle();
    assert_eq!(notes(&boss).len(), 1);
}

#[test]
fn an_owed_note_crosses_a_relaunch_and_a_stale_one_is_dropped() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/test-state")).unwrap();
    let note = |text: &str, at: &str| RunNote {
        microspace: "ms".into(),
        stamp: BOSS.into(),
        text: text.into(),
        at: at.into(),
    };
    let now = LocalTime::now().ymd_hms_offset();
    RunFile {
        started: "2026-11-01 09:00:00+11:00".into(),
        notes: vec![
            note("stale", "2026-01-01 09:00:00+11:00"),
            note("fresh", &now),
        ],
        ..RunFile::default()
    }
    .save(root.path())
    .unwrap();
    let rig = Rig::over(root, |settings| settings.summary_interval = Duration::ZERO);
    // the hub writes this run's file once it has started
    wait_for("the stale note dropped", || owed(&rig).len() == 1);
    assert_eq!(owed(&rig)[0].text, "fresh");

    let (_, boss) = running(&rig, BOSS, "boss");
    hello(&boss, true);
    wait_for("the note", || !notes(&boss).is_empty());
    assert_eq!(notes(&boss), ["fresh"]);
    rig.client().settle();
    assert!(owed(&rig).is_empty());
}

#[test]
fn humans_own_stop_and_the_stoppers_own_carry_on_send_no_note() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    hello(&boss, true);
    let (_, tabs) = running(&rig, TABS, "tabs");
    tabs.says(prompt());
    let a = rig.client();
    a.settle();

    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    a.send(json!({"type":"carry-on","agent":"ms/tabs"}));
    a.settle();
    assert!(notes(&boss).is_empty());
    assert!(notes(&tabs).is_empty());
    assert!(owed(&rig).is_empty());

    // the stopper carrying on its own stop is told nothing either
    boss_stops(&boss, "tabs");
    boss.says(json!({"type":"carry-on","req":"c","agent":"tabs"}));
    assert_eq!(answer(&boss, "c")["ok"], true);
    a.settle();
    assert!(notes(&boss).is_empty());
}
