//! The human's confirmed start, restart and wake lift an agent's stop
//! (`lift_stop`, item 101150): the mark goes, audited with the request, and
//! what waited goes to the agent; without it, the stop holds as before.

use macroharness_sessions::viewer::Remembered;
use microprotocol::file_session::About;

use super::audit::{entries, of_kind};
use super::files::conversation;
use super::mail::listed;
use super::starting::answer;
use super::stopping::{rig_with, running};
use super::*;

const BOSS: &str = "2026-11-13-080000+1100";
const TABS: &str = "2026-11-13-100000+1100";
const NOTES: &str = "2026-11-13-120000+1100";

/// the stop marks the state file keeps, by stamp
fn kept_stamps(rig: &Rig) -> Vec<String> {
    Remembered::read(rig.root.path())
        .unwrap()
        .stops
        .into_iter()
        .map(|kept| kept.stamp)
        .collect()
}

/// `boss` stops the agent `name`, and is told it did
fn boss_stops(boss: &Fake, name: &str) {
    boss.says(json!({"type":"stop-after-turn","req":"st","agent":name}));
    assert_eq!(answer(boss, "st")["ok"], true);
}

/// the audit's `agent-carry-on` rows: (target, by, via, request)
fn carry_ons(dir: &Path) -> Vec<(String, String, String, String)> {
    of_kind(&entries(dir), "harness")
        .iter()
        .filter(|entry| entry["event"] == "agent-carry-on")
        .map(|entry| {
            let field = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
            (field("target"), field("by"), field("via"), field("request"))
        })
        .collect()
}

/// `a` starts the agent of `stamp` in `ms`, with `lift_stop` as given;
/// the new session's id
fn start_agent(a: &Watcher, stamp: &str, lift_stop: bool) -> String {
    a.send(
        json!({"type":"start","req":"r","kind":"agent","location":"ms",
        "payload":{"conversation":stamp},"lift_stop":lift_stop}),
    );
    let Outbound::Started { session, .. } =
        a.until(|line| matches!(line, Outbound::Started { .. }))
    else {
        unreachable!()
    };
    session
}

#[test]
fn a_confirmed_start_lifts_an_agents_stop_audits_it_and_takes_its_mail_once() {
    let audit = tempfile::tempdir().unwrap();
    let audit_dir = audit.path().to_owned();
    let rig = rig_with(move |settings| {
        settings.mail_prompts = true;
        settings.mail_timing.settle = Duration::ZERO;
        settings.audit_dir = Some(audit_dir);
    });
    let (_, boss) = running(&rig, BOSS, "boss");
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    boss_stops(&boss, "notes");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(NOTES))], None);
    a.settle();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        rig.spawned(),
        2,
        "boss and the mover: the stop holds the mail"
    );

    let session = start_agent(&a, NOTES, true);
    a.settle();
    assert!(kept_stamps(&rig).is_empty(), "{:?}", kept_stamps(&rig));
    // its mail waits for the session the human started, and starts no other
    thread::sleep(Duration::from_millis(200));
    a.settle();
    assert_eq!(rig.spawned(), 3, "only the human's start");
    let summary = listed(&a, &session);
    assert_eq!(summary["mail"], 1, "{summary}");
    assert!(summary.get("stop").is_none(), "{summary}");
    rig.shutdown();

    assert_eq!(
        carry_ons(audit.path()),
        [(
            "ms/notes".to_owned(),
            microprotocol::agents::STARTER_FELIX.to_owned(),
            "mac-transcript".to_owned(),
            "start".to_owned()
        )]
    );
}

#[test]
fn a_start_without_lift_stop_keeps_the_stop() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    boss_stops(&boss, "notes");
    let a = rig.client();

    let session = start_agent(&a, NOTES, false);
    // the listing finds its stop by the stamp its MICA announces
    rig.fake(1)
        .says(json!({"type":"conversation-changed","id":"notes","stamp":NOTES}));
    a.settle();
    assert_eq!(kept_stamps(&rig), [NOTES]);
    assert_eq!(listed(&a, &session)["stop"]["by"], format!("ms/{BOSS}"));
}

#[test]
fn a_confirmed_start_of_a_new_agent_or_one_with_no_stop_changes_nothing() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    conversation(rig.root.path(), &format!("{TABS}-tabs"), &About::Folder);
    boss_stops(&boss, "notes");
    let a = rig.client();

    start_agent(&a, TABS, true);
    a.send(json!({"type":"start","req":"n","kind":"agent","location":"ms","lift_stop":true}));
    a.until(|line| matches!(line, Outbound::Started { req: Some(req), .. } if req == "n"));
    a.settle();
    assert_eq!(kept_stamps(&rig), [NOTES], "another agent's stop stays");
}

#[test]
fn a_confirmed_restart_lifts_the_stop_as_it_arrives_and_the_new_session_takes_its_mail() {
    let audit = tempfile::tempdir().unwrap();
    let audit_dir = audit.path().to_owned();
    let rig = rig_with(move |settings| {
        settings.mail_prompts = true;
        settings.mail_timing.settle = Duration::ZERO;
        settings.audit_dir = Some(audit_dir);
    });
    let (_, boss) = running(&rig, BOSS, "boss");
    let (session, tabs) = running(&rig, TABS, "tabs");
    tabs.says(prompt());
    let a = rig.client();
    a.settle();
    boss_stops(&boss, "tabs");
    // mail for it while it is stopped: held
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    a.settle();
    thread::sleep(Duration::from_millis(100));
    let spawned = rig.spawned();
    assert!(tabs.received().is_empty(), "{:?}", tabs.received());

    // an unconfirmed restart keeps it
    a.send(json!({"type":"restart-agent","req":"r1","session":session}));
    a.settle();
    assert_eq!(kept_stamps(&rig), [TABS]);

    a.send(json!({"type":"restart-agent","req":"r2","session":session,"lift_stop":true}));
    a.settle();
    assert!(
        kept_stamps(&rig).is_empty(),
        "lifted before the old MICA exits"
    );
    tabs.events.exited(Some(0));
    let Outbound::SessionStarted { session: new, .. } =
        a.until(|line| matches!(line, Outbound::SessionStarted { .. }))
    else {
        unreachable!()
    };
    a.settle();
    let summary = listed(&a, &new);
    assert!(summary.get("stop").is_none(), "{summary}");
    assert_eq!(summary["mail"], 1, "the new session takes its mail: {summary}");
    assert_eq!(rig.spawned(), spawned + 1, "only the restart's MICA");
    rig.shutdown();

    let rows = carry_ons(audit.path());
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].3, "restart", "{rows:?}");
}

#[test]
fn a_confirmed_wake_lifts_the_stop_and_an_unconfirmed_one_keeps_it() {
    let audit = tempfile::tempdir().unwrap();
    let audit_dir = audit.path().to_owned();
    let rig = rig_with(move |settings| settings.audit_dir = Some(audit_dir));
    let (_, boss) = running(&rig, BOSS, "boss");
    let (session, tabs) = running(&rig, TABS, "tabs");
    tabs.says(json!({"type":"hello","protocol":2,"version":"t","features":["unpause"]}));
    let asleep = || {
        tabs.says(json!({"type":"title","activity":"away"}));
        tabs.says(prompt());
    };
    asleep();
    let a = rig.client();
    a.settle();
    assert_eq!(listed(&a, &session)["state"], "paused");
    boss_stops(&boss, "tabs");

    a.send(json!({"type":"unpause","req":"u1","session":session}));
    assert!(matches!(
        a.until(|line| matches!(line, Outbound::Unpaused { .. } | Outbound::Error { .. })),
        Outbound::Unpaused { .. }
    ));
    a.settle();
    assert_eq!(kept_stamps(&rig), [TABS]);

    asleep();
    a.settle();
    a.send(json!({"type":"unpause","req":"u2","session":session,"lift_stop":true}));
    assert!(matches!(
        a.until(|line| matches!(line, Outbound::Unpaused { .. } | Outbound::Error { .. })),
        Outbound::Unpaused { .. }
    ));
    a.settle();
    assert!(kept_stamps(&rig).is_empty());
    assert!(listed(&a, &session).get("stop").is_none());
    rig.shutdown();

    let rows = carry_ons(audit.path());
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].3, "wake", "{rows:?}");
}

#[test]
fn a_refused_wake_lifts_nothing() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    let (session, tabs) = running(&rig, TABS, "tabs");
    tabs.says(prompt());
    let a = rig.client();
    a.settle();
    boss_stops(&boss, "tabs");

    // it isn't asleep: refused, and the stop stays
    a.send(json!({"type":"unpause","req":"u","session":session,"lift_stop":true}));
    assert!(a.error().starts_with("it isn't asleep"));
    a.settle();
    assert_eq!(kept_stamps(&rig), [TABS]);
}
