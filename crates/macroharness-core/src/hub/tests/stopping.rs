//! Stopping an agent after its turn through the hub (`hub::stopping`):
//! a client's and a MICA's `stop-after-turn` and `carry-on`, the mark in
//! the summary and the state file, and the lines it holds.

use macroharness_sessions::viewer::{Remembered, RememberedStop};
use microprotocol::agents::{Stop, StopState, HARNESS_FEATURE_AGENT_STOP};
use microprotocol::file_session::About;

use super::audit::{entries, of_kind};
use super::files::conversation;
use super::mail::listed;
use super::starting::answer;
use super::*;

const BOSS: &str = "2026-11-13-080000+1100";
const TABS: &str = "2026-11-13-100000+1100";
const NOTES: &str = "2026-11-13-120000+1100";
const PLANS: &str = "2026-11-13-130000+1100";

/// a rig over a macrospace that keeps state, its summaries never held back
fn rig() -> Rig {
    rig_with(|_| {})
}

/// as `rig`, with `more` settings
pub(super) fn rig_with(more: impl FnOnce(&mut Settings)) -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/test-state")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    Rig::over(root, |settings| {
        settings.summary_interval = Duration::ZERO;
        settings.stop_timeout = Duration::from_millis(50);
        more(settings);
    })
}

/// the marks kept in the state file
fn kept(rig: &Rig) -> Vec<RememberedStop> {
    Remembered::read(rig.root.path()).unwrap().stops
}

/// a folder agent of `ms`, running in a session of its own
pub(super) fn running(rig: &Rig, stamp: &str, name: &str) -> (String, Fake) {
    conversation(rig.root.path(), &format!("{stamp}-{name}"), &About::Folder);
    let (session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":name,"stamp":stamp}));
    (session, mica)
}

fn line(text: &str) -> String {
    json!({"type":"line","text":text}).to_string()
}

#[test]
fn an_agent_is_offered_agent_stop_in_its_harness_line() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let harness: Value = serde_json::from_str(&boss.received_all()[0]).unwrap();
    let features = harness["features"].as_array().unwrap();
    assert!(features.contains(&json!(HARNESS_FEATURE_AGENT_STOP)), "{harness}");
}

#[test]
fn a_working_agent_stops_at_its_prompt_and_its_queued_line_waits_for_carry_on() {
    let rig = rig();
    let (session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    tabs.says(json!({"type":"title","activity":"working"}));
    a.send(json!({"type":"queue","session":session,"text":"and tabs"}));
    a.settle();

    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    let stop = listed(&a, &session)["stop"].clone();
    assert_eq!(stop["state"], "pending", "{stop}");
    assert_eq!(stop["by"], microprotocol::agents::STARTER_FELIX, "{stop}");
    assert!(stop["at"].as_str().is_some_and(|at| !at.is_empty()), "{stop}");

    // its turn ends: stopped, and the line queued before the stop waits
    tabs.says(prompt());
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");
    assert!(tabs.received().is_empty(), "{:?}", tabs.received());

    a.send(json!({"type":"carry-on","agent":"ms/tabs"}));
    wait_for("the queued line", || !tabs.received().is_empty());
    assert_eq!(tabs.received(), [line("and tabs")]);
    a.settle();
    assert!(listed(&a, &session).get("stop").is_none());
}

#[test]
fn a_micas_stop_is_answered_by_its_session_and_only_its_stopper_carries_it_on() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (session, tabs) = running(&rig, TABS, "tabs");
    let (_, notes) = running(&rig, NOTES, "notes");
    tabs.says(prompt());
    let a = rig.client();
    a.settle();

    // the line's own `by` is never the stopper
    boss.says(json!({"type":"stop-after-turn","req":"t1","agent":"tabs","by":microprotocol::agents::STARTER_FELIX}));
    let said = answer(&boss, "t1");
    assert_eq!(said["type"], "stop-answer", "{said}");
    assert_eq!(said["ok"], true, "{said}");
    let stop = listed(&a, &session)["stop"].clone();
    assert_eq!(stop["state"], "stopped", "an idle agent stops at once: {stop}");
    assert_eq!(stop["by"], format!("ms/{BOSS}"), "{stop}");

    // a repeat is ok, and keeps the first stopper
    notes.says(json!({"type":"stop-after-turn","req":"t2","agent":"ms/tabs"}));
    assert_eq!(answer(&notes, "t2")["ok"], true);
    assert_eq!(listed(&a, &session)["stop"]["by"], format!("ms/{BOSS}"));

    // another agent may not lift it
    notes.says(json!({"type":"carry-on","req":"t3","agent":"tabs"}));
    let said = answer(&notes, "t3");
    assert_eq!(said["ok"], false, "{said}");
    assert!(said["detail"].as_str().unwrap().contains("stopped by"), "{said}");
    assert!(listed(&a, &session).get("stop").is_some());

    // its stopper may; then there is none to lift
    boss.says(json!({"type":"carry-on","req":"t4","agent":"tabs"}));
    assert_eq!(answer(&boss, "t4")["ok"], true);
    a.settle();
    assert!(listed(&a, &session).get("stop").is_none());
    boss.says(json!({"type":"carry-on","req":"t5","agent":"tabs"}));
    let said = answer(&boss, "t5");
    assert_eq!(said["ok"], false, "{said}");
    assert!(said["detail"].as_str().unwrap().contains("no stop"), "{said}");
}

#[test]
fn humans_stop_over_an_agents_makes_the_mark_his() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (session, tabs) = running(&rig, TABS, "tabs");
    tabs.says(prompt());
    let a = rig.client();
    a.settle();
    boss.says(json!({"type":"stop-after-turn","req":"t1","agent":"tabs"}));
    assert_eq!(answer(&boss, "t1")["ok"], true);
    assert_eq!(listed(&a, &session)["stop"]["by"], format!("ms/{BOSS}"));

    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    let stop = listed(&a, &session)["stop"].clone();
    assert_eq!(stop["by"], microprotocol::agents::STARTER_FELIX, "{stop}");
    assert_eq!(stop["state"], "stopped", "{stop}");

    // so its first stopper may no longer lift it
    boss.says(json!({"type":"carry-on","req":"t2","agent":"tabs"}));
    assert_eq!(answer(&boss, "t2")["ok"], false);
    assert!(listed(&a, &session).get("stop").is_some());
}

#[test]
fn a_deleted_inactive_agent_loses_its_mark() {
    let rig = rig();
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let a = rig.client();
    a.send(json!({"type":"stop-after-turn","agent":"ms/notes"}));
    a.settle();
    assert_eq!(Remembered::read(rig.root.path()).unwrap().stops.len(), 1);

    a.send(json!({"type":"delete-conversation","location":"ms","conversation":NOTES}));
    wait_for("the mark to go", || {
        Remembered::read(rig.root.path()).unwrap().stops.is_empty()
    });
}

#[test]
fn a_pending_mark_on_an_agent_no_session_runs_is_stopped_on_relaunch() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/test-state")).unwrap();
    conversation(root.path(), &format!("{NOTES}-notes"), &About::Folder);
    conversation(root.path(), &format!("{BOSS}-boss"), &About::Folder);
    let kept = Remembered {
        stops: vec![RememberedStop {
            microspace: "ms".into(),
            stamp: NOTES.into(),
            stop: Stop {
                state: StopState::Pending,
                by: microprotocol::agents::STARTER_FELIX.into(),
                at: "2026-11-29 10:00:00+11:00".into(),
                cause: String::new(),
            },
        }],
        ..Remembered::default()
    };
    kept.save(root.path()).unwrap();
    let rig = Rig::over(root, |settings| settings.summary_interval = Duration::ZERO);

    // another stop stores the marks as the hub has them
    let a = rig.client();
    a.send(json!({"type":"stop-after-turn","agent":"ms/boss"}));
    a.settle();
    let kept = Remembered::read(rig.root.path()).unwrap();
    let notes = kept.stops.iter().find(|kept| kept.stamp == NOTES).unwrap();
    assert_eq!(notes.stop.state, StopState::Stopped, "{kept:?}");
}

#[test]
fn an_agent_may_stop_itself() {
    let rig = rig();
    let (session, boss) = running(&rig, BOSS, "boss");
    let a = rig.client();
    a.settle();
    boss.says(json!({"type":"stop-after-turn","req":"t1","agent":"boss"}));
    assert_eq!(answer(&boss, "t1")["ok"], true);
    assert_eq!(listed(&a, &session)["stop"]["state"], "pending");
    boss.says(prompt());
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");
}

#[test]
fn a_line_human_queues_to_a_stopped_agent_carries_it_on() {
    let rig = rig();
    let (session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    tabs.says(prompt());
    a.settle();
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");

    a.send(json!({"type":"queue","session":session,"text":"go on"}));
    wait_for("the line", || !tabs.received().is_empty());
    assert_eq!(tabs.received(), [line("go on")]);
    a.settle();
    assert!(listed(&a, &session).get("stop").is_none());
}

#[test]
fn an_inactive_agents_mark_is_stopped_at_once_and_kept_in_the_state_file() {
    let rig = rig();
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let a = rig.client();
    a.send(json!({"type":"stop-after-turn","agent":"ms/notes"}));
    a.settle();
    let kept = Remembered::read(rig.root.path()).unwrap();
    assert_eq!(kept.stops.len(), 1, "{kept:?}");
    assert_eq!(kept.stops[0].stamp, NOTES);
    assert_eq!(kept.stops[0].stop.state, StopState::Stopped);
    assert_eq!(kept.stops[0].stop.by, microprotocol::agents::STARTER_FELIX);

    a.send(json!({"type":"carry-on","agent":"ms/notes"}));
    a.settle();
    let kept = Remembered::read(rig.root.path()).unwrap();
    assert!(kept.stops.is_empty(), "{kept:?}");
}

/// the agent of `stamp` in `ms`, as a `conversations` listing gives it, in
/// its wire form
pub(super) fn in_the_listing(client: &Watcher, stamp: &str) -> Value {
    client.send(json!({"type":"conversations","location":"ms"}));
    let Outbound::Conversations { items, .. } =
        client.until(|line| matches!(line, Outbound::Conversations { .. }))
    else {
        unreachable!()
    };
    let info = items.into_iter().find(|info| info.stamp == stamp).unwrap();
    serde_json::to_value(info).unwrap()
}

#[test]
fn an_inactive_agents_stop_is_in_the_listing_until_it_carries_on() {
    let rig = rig();
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    conversation(rig.root.path(), &format!("{BOSS}-boss"), &About::Folder);
    let a = rig.client();
    a.send(json!({"type":"stop-after-turn","agent":"ms/notes"}));
    a.settle();

    let notes = in_the_listing(&a, NOTES);
    assert_eq!(notes["stop"]["state"], "stopped", "{notes}");
    assert_eq!(notes["stop"]["by"], microprotocol::agents::STARTER_FELIX, "{notes}");
    assert!(notes["stop"]["at"].is_string(), "{notes}");
    let boss = in_the_listing(&a, BOSS);
    assert!(boss.get("stop").is_none(), "an agent with no mark: {boss}");

    a.send(json!({"type":"carry-on","agent":"ms/notes"}));
    a.settle();
    let notes = in_the_listing(&a, NOTES);
    assert!(notes.get("stop").is_none(), "carried on: {notes}");
}

#[test]
fn a_running_agents_stop_is_in_the_listing_too() {
    let rig = rig();
    let (_session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    tabs.says(prompt());
    a.settle();
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    let listed = in_the_listing(&a, TABS);
    assert_eq!(listed["stop"]["state"], "stopped", "{listed}");
}

#[test]
fn stops_and_carry_ons_are_audited_with_who_asked_and_how() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = rig_with(move |settings| settings.audit_dir = Some(audit));
    let (_, boss) = running(&rig, BOSS, "boss");
    let (session, tabs) = running(&rig, TABS, "tabs");
    tabs.says(prompt());
    let a = rig.client();
    a.attach(&session);
    a.settle();
    boss.says(json!({"type":"stop-after-turn","req":"t1","agent":"tabs"}));
    assert_eq!(answer(&boss, "t1")["ok"], true);
    boss.says(json!({"type":"carry-on","req":"t2","agent":"tabs"}));
    assert_eq!(answer(&boss, "t2")["ok"], true);
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    // The human's line answers its open `prompt` gate
    a.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"hello"}}));
    a.settle();
    rig.shutdown();

    let all = entries(dir.path());
    let seen: Vec<(String, String, String, String)> = of_kind(&all, "harness")
        .iter()
        .filter(|entry| entry["event"].as_str().is_some_and(|event| event.starts_with("agent-")))
        .map(|entry| {
            let field = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
            (field("event"), field("target"), field("by"), field("via"))
        })
        .collect();
    let boss_by = format!("ms/{BOSS}");
    let row = |event: &str, by: &str, via: &str| {
        (event.to_owned(), "ms/tabs".to_owned(), by.to_owned(), via.to_owned())
    };
    assert_eq!(
        seen,
        [
            row("agent-stop", &boss_by, "agent"),
            row("agent-carry-on", &boss_by, "agent"),
            row("agent-stop", microprotocol::agents::STARTER_FELIX, "mac-transcript"),
            row("agent-carry-on", microprotocol::agents::STARTER_FELIX, "mac-transcript"),
        ],
        "{all:?}"
    );
}

#[test]
fn a_mark_that_goes_without_a_carry_on_is_audited_with_why() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = rig_with(move |settings| settings.audit_dir = Some(audit));
    let (session, tabs) = running(&rig, TABS, "tabs");
    tabs.says(prompt());
    let (boss_session, boss) = running(&rig, BOSS, "boss");
    boss.says(prompt());
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    conversation(rig.root.path(), &format!("{PLANS}-plans"), &About::Folder);
    let a = rig.client();
    a.settle();
    for agent in ["ms/tabs", "ms/boss", "ms/notes", "ms/plans"] {
        a.send(json!({"type":"stop-after-turn","agent":agent}));
    }
    a.settle();
    assert_eq!(kept(&rig).len(), 4);
    a.send(json!({"type":"stop","session":session}));
    wait_for("the stopped session's mark to go", || kept(&rig).len() == 3);
    a.send(json!({"type":"stop-agent","req":"r","session":boss_session}));
    wait_for("the Stop Now mark to go", || kept(&rig).len() == 2);
    a.send(json!({"type":"delete-conversation","location":"ms","conversation":NOTES}));
    wait_for("the deleted agent's mark to go", || kept(&rig).len() == 1);
    a.send(json!({"type":"archive-conversation","req":"z","location":"ms","conversation":PLANS}));
    wait_for("the archived agent's mark to go", || kept(&rig).is_empty());
    rig.shutdown();

    let all = entries(dir.path());
    let seen: Vec<(String, String, String)> = of_kind(&all, "harness")
        .iter()
        .filter(|entry| entry["event"] == "agent-stop-dropped")
        .map(|entry| {
            let field = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
            (field("target"), field("by"), field("reason"))
        })
        .collect();
    let row = |target: &str, reason: &str| {
        (target.to_owned(), microprotocol::agents::STARTER_FELIX.to_owned(), reason.to_owned())
    };
    assert_eq!(
        seen,
        [
            row("ms/tabs", "a Stop ended its session"),
            row("ms/boss", "Stop Now"),
            // gone from disk: its stamp stands for its name
            row(&format!("ms/{NOTES}"), "its conversation was deleted"),
            row("ms/plans", "its conversation was archived"),
        ],
        "{all:?}"
    );
}

#[test]
fn a_save_with_fewer_stop_marks_than_the_file_held_is_logged() {
    use super::super::stopping::stops_shrink_line;
    assert_eq!(stops_shrink_line(2, 2), None);
    assert_eq!(stops_shrink_line(0, 1), None);
    assert_eq!(
        stops_shrink_line(3, 1).as_deref(),
        Some("stop: the state file held 3 stop marks; this save writes 1")
    );
}

#[test]
fn a_stop_of_its_session_drops_a_folder_agents_mark() {
    let rig = rig();
    let (session, tabs) = running(&rig, TABS, "tabs");
    tabs.says(prompt());
    let a = rig.client();
    a.settle();
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    assert_eq!(kept(&rig).len(), 1);
    a.send(json!({"type":"stop","session":session}));
    wait_for("the mark to go", || kept(&rig).is_empty());
}

#[test]
fn an_inactive_agent_on_a_file_is_stopped_at_once() {
    let rig = rig();
    let about = About::File {
        path: "c.md".into(),
        file_id: None,
        orphaned: false,
        hash: None,
        candidates: Vec::new(),
    };
    conversation(rig.root.path(), &format!("{NOTES}-c"), &about);
    let a = rig.client();
    a.send(json!({"type":"stop-after-turn","agent":"ms/c"}));
    a.settle();
    let kept = kept(&rig);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!((kept[0].stamp.as_str(), kept[0].stop.state), (NOTES, StopState::Stopped));
}

#[test]
fn mail_for_a_stopped_agent_starts_nothing_until_it_carries_on() {
    let rig = rig_with(|settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    });
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let a = rig.client();
    a.send(json!({"type":"stop-after-turn","agent":"ms/notes"}));
    a.settle();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(NOTES))], None);
    a.settle();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(rig.spawned(), 1, "only the mover");

    a.send(json!({"type":"carry-on","agent":"ms/notes"}));
    wait_for("its session for the mail", || rig.spawned() == 2);
}

#[test]
fn on_carry_on_the_emergency_line_goes_before_the_queued_one() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    let (session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    tabs.says(json!({"type":"title","activity":"working"}));
    a.send(json!({"type":"queue","session":session,"text":"and tabs"}));
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.send(json!({"type":"emergency-on","all":true}));
    a.settle();
    tabs.says(prompt());
    a.settle();
    assert!(tabs.received().is_empty(), "the stop holds both: {:?}", tabs.received());

    a.send(json!({"type":"carry-on","agent":"ms/tabs"}));
    wait_for("the emergency line", || !tabs.received().is_empty());
    let sent = tabs.received();
    assert!(sent[0].contains("/emergency-on"), "{sent:?}");
    tabs.says(prompt());
    wait_for("the queued line", || tabs.received().contains(&line("and tabs")));
}

#[test]
fn a_clients_request_for_no_such_agent_changes_nothing() {
    let rig = rig();
    let a = rig.client();
    a.send(json!({"type":"stop-after-turn","agent":"ms/nobody"}));
    a.send(json!({"type":"carry-on","agent":"nobody"}));
    a.settle();
    assert!(Remembered::read(rig.root.path()).unwrap().stops.is_empty());
}

#[test]
fn the_log_names_the_source_of_the_last_line_sent() {
    use super::super::line_source;
    let said = |value: Value, watcher: bool| line_source(&value.to_string(), watcher);
    let harness = json!({"type":"line","origin":"harness"});
    let command = json!({"type":"line","origin":"harness","by":"ms/boss"});
    assert_eq!(said(command, false), "command");
    assert_eq!(said(harness, false), "harness");
    assert_eq!(said(json!({"type":"line","origin":"agent"}), false), "task");
    assert_eq!(said(json!({"type":"line"}), true), "watcher");
    assert_eq!(said(json!({"type":"line"}), false), "mail or schedule");
    assert_eq!(said(json!({"type":"urgent-mail"}), false), "urgent-mail");
    assert_eq!(line_source("{", false), "unknown");
}

#[test]
fn a_change_to_a_mark_is_logged_with_what_changed() {
    let key = ("ms".to_owned(), NOTES.to_owned());
    assert_eq!(
        super::super::stopping::stop_line(&key, "lifted by the human"),
        format!("stop: ms's agent {NOTES} lifted by the human")
    );
}

/// the carry-on audit rows written so far
fn carry_ons(dir: &std::path::Path) -> usize {
    of_kind(&entries(dir), "harness")
        .iter()
        .filter(|entry| entry["event"] == "agent-carry-on")
        .count()
}

#[test]
fn a_stopped_agent_seen_in_a_turn_without_humans_line_keeps_its_stop() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = rig_with(move |settings| settings.audit_dir = Some(audit));
    let (session, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    tabs.says(prompt());
    a.settle();
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");

    // a turn no line of the human's started, its `prompt` gate closed: an
    // approval, then a question
    let gates = [
        json!({"type":"approve","command":"run-shell: ls","detail":""}),
        json!({"type":"reply","request":"which?"}),
    ];
    for gate in gates {
        tabs.says(prompt());
        a.settle();
        assert_eq!(listed(&a, &session)["stop"]["state"], "stopped", "at its prompt");
        tabs.says(gate.clone());
        a.settle();
        let stop = listed(&a, &session)["stop"].clone();
        assert_eq!(stop["state"], "pending", "{gate}: {stop}");
    }
    // the turn ends: it stops again, and was never carried on
    tabs.says(prompt());
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");
    rig.shutdown();
    assert_eq!(carry_ons(dir.path()), 0);
}

#[test]
fn another_agents_line_lifts_no_stop() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = rig_with(move |settings| settings.audit_dir = Some(audit));
    let (tabs_session, tabs) = running(&rig, TABS, "tabs");
    let (boss_session, boss) = running(&rig, BOSS, "boss");
    let (notes_session, notes) = running(&rig, NOTES, "notes");
    let a = rig.client();
    a.attach(&notes_session);
    for mica in [&tabs, &boss, &notes] {
        mica.says(prompt());
    }
    a.settle();
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.send(json!({"type":"stop-after-turn","agent":"ms/boss"}));
    a.settle();

    a.send(json!({"type":"queue","session":notes_session,"text":"and notes"}));
    a.settle();
    for mica in [&tabs, &boss] {
        mica.says(json!({"type":"approve","command":"run-shell: ls","detail":""}));
    }
    notes.says(json!({"type":"title","activity":"working"}));
    a.settle();
    for session in [&tabs_session, &boss_session] {
        let stop = listed(&a, session)["stop"].clone();
        assert_eq!(stop["state"], "pending", "{stop}");
    }
    rig.shutdown();
    assert_eq!(carry_ons(dir.path()), 0);
}

#[test]
fn a_line_answering_the_prompt_gate_lifts_the_stop_and_a_refused_one_lifts_nothing() {
    let rig = rig();
    let (session, tabs) = running(&rig, TABS, "tabs");
    let (boss_session, _boss) = running(&rig, BOSS, "boss");
    let a = rig.client();
    let b = rig.client();
    a.attach(&session);
    a.settle();
    a.attach(&boss_session);
    tabs.says(prompt());
    a.settle();
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.send(json!({"type":"stop-after-turn","agent":"ms/boss"}));
    a.settle();

    // a client that doesn't watch it is refused
    b.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"hi"}}));
    b.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");
    // no `prompt` gate open (boss has not reached its prompt): a line
    // answers no gate, and the mark stays
    a.send(json!({"type":"input","session":boss_session,"payload":{"type":"line","text":"hi"}}));
    a.settle();
    assert_eq!(listed(&a, &boss_session)["stop"]["state"], "pending");

    // a line answering tabs's `prompt` gate lifts it
    a.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"hi"}}));
    a.settle();
    assert!(listed(&a, &session).get("stop").is_none_or(Value::is_null));
}
