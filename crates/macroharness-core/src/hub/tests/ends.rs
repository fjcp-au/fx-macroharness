//! An agent's last end and its fail count through the hub (`hub::ends`):
//! the status an inactive agent lists with, the state file's `ends`, and
//! mail that starts a failed agent no more than `MAX_FAILS` times; what
//! resets the count, and the ends that write nothing.

use macroharness_sessions::viewer::{End, Remembered, RememberedEnd, RememberedStop};
use microprotocol::agents::{Stop, StopState};
use microprotocol::file_session::About;

use super::files::conversation;
use super::stopping::{in_the_listing, rig_with, running};
use super::*;

const BOSS: &str = "2026-11-13-080000+1100";
const NOTES: &str = "2026-11-13-120000+1100";

/// a rig whose mail starts agents at once
fn rig() -> Rig {
    rig_with(|settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    })
}

/// as `rig`, over a state file that already keeps `ends` and `stops`
fn rig_keeping(ends: Vec<RememberedEnd>, stops: Vec<RememberedStop>) -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/test-state")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    Remembered {
        ends,
        stops,
        ..Remembered::default()
    }
    .save(root.path())
    .unwrap();
    Rig::over(root, |settings| {
        settings.summary_interval = Duration::ZERO;
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    })
}

fn failed(stamp: &str, fails: u32) -> RememberedEnd {
    RememberedEnd {
        microspace: "ms".into(),
        stamp: stamp.into(),
        end: Some(End::Failed),
        fails,
    }
}

/// the end kept in the state file for `stamp`
fn kept(rig: &Rig, stamp: &str) -> Option<RememberedEnd> {
    let kept = Remembered::read(rig.root.path()).unwrap();
    kept.ends.into_iter().find(|kept| kept.stamp == stamp)
}

/// the fail count kept for `stamp` (0 when none is kept)
fn fails(rig: &Rig, stamp: &str) -> u32 {
    kept(rig, stamp).map_or(0, |kept| kept.fails)
}

/// the end kept for `stamp`
fn end(rig: &Rig, stamp: &str) -> Option<End> {
    kept(rig, stamp).and_then(|kept| kept.end)
}

/// notes, kept as failed `count` times, started by mail (counted once
/// more): its session and its fake, its conversation announced
fn mail_started(rig: &Rig, a: &Watcher, count: u32) -> (String, Fake) {
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let mover = rig.mover(a);
    rig.report(&mover, &[("m1.md", Some(NOTES))], None);
    wait_for("its session for the mail", || rig.spawned() == 2);
    let notes = rig.fake(1);
    notes.says(json!({"type":"conversation-changed","id":"notes","stamp":NOTES}));
    a.settle();
    assert_eq!(fails(rig, NOTES), count + 1, "mail's start is counted");
    (notes.events.session().to_owned(), notes)
}

#[test]
fn an_agent_that_exits_by_itself_lists_as_exited_or_failed_until_it_starts() {
    let rig = rig();
    let a = rig.client();
    let (_, notes) = running(&rig, NOTES, "notes");
    let (_, boss) = running(&rig, BOSS, "boss");
    a.settle();
    assert!(in_the_listing(&a, NOTES).get("status").is_none(), "a running agent has none");

    notes.events.exited(Some(0));
    boss.events.exited(Some(1));
    a.settle();
    assert_eq!(in_the_listing(&a, NOTES)["status"], "exited");
    assert_eq!(in_the_listing(&a, BOSS)["status"], "failed");
    assert_eq!(kept(&rig, NOTES).unwrap().end, Some(End::Exited));
    assert_eq!(kept(&rig, BOSS).unwrap().end, Some(End::Failed));

    // a start clears it
    let (_, boss) = rig.start(&a);
    boss.says(json!({"type":"conversation-changed","id":"boss","stamp":BOSS}));
    a.settle();
    assert_eq!(kept(&rig, BOSS), None);
    assert!(in_the_listing(&a, BOSS).get("status").is_none());
}

#[test]
fn a_stopped_agent_lists_as_stopped_and_with_mail_as_stopped_has_mail() {
    let rig = rig();
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    conversation(rig.root.path(), &format!("{BOSS}-boss"), &About::Folder);
    let a = rig.client();
    assert_eq!(in_the_listing(&a, BOSS)["status"], "inactive");
    a.send(json!({"type":"stop-after-turn","agent":"ms/notes"}));
    a.settle();
    let notes = in_the_listing(&a, NOTES);
    assert_eq!(notes["status"], "stopped", "{notes}");
    assert!(notes.get("mail").is_none(), "{notes}");

    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(NOTES))], None);
    a.settle();
    let notes = in_the_listing(&a, NOTES);
    assert_eq!(notes["status"], "stopped-has-mail", "{notes}");
    assert_eq!(notes["mail"], 1, "{notes}");
}

#[test]
fn failed_wins_over_a_stop() {
    let stop = RememberedStop {
        microspace: "ms".into(),
        stamp: NOTES.into(),
        stop: Stop {
            state: StopState::Stopped,
            by: microprotocol::agents::STARTER_FELIX.into(),
            at: "2026-11-29 10:00:00+11:00".into(),
                cause: String::new(),
        },
    };
    let rig = rig_keeping(vec![failed(NOTES, 1)], vec![stop]);
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let a = rig.client();
    assert_eq!(in_the_listing(&a, NOTES)["status"], "failed");
}

#[test]
fn mail_starts_a_failed_agent_no_more_than_ten_times() {
    let rig = rig_keeping(vec![failed(NOTES, 10), failed(BOSS, 9)], vec![]);
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    conversation(rig.root.path(), &format!("{BOSS}-boss"), &About::Folder);
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(NOTES)), ("m2.md", Some(BOSS))], None);
    wait_for("boss's session", || rig.spawned() == 2);
    a.settle();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(rig.spawned(), 2, "nothing for notes: it has failed ten times");
    assert_eq!(rig.fake(1).launch.args[0], format!("{BOSS}-boss"));
    // boss's tenth start is counted
    assert_eq!(kept(&rig, BOSS).unwrap().fails, 10);
    assert_eq!(kept(&rig, NOTES).unwrap().fails, 10);
}

#[test]
fn humans_carry_on_resets_the_fail_count_and_mail_starts_it_again() {
    let rig = rig_keeping(vec![failed(NOTES, 10)], vec![]);
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let a = rig.client();
    let mover = rig.mover(&a);
    a.send(json!({"type":"stop-after-turn","agent":"ms/notes"}));
    a.send(json!({"type":"carry-on","agent":"ms/notes"}));
    a.settle();
    assert_eq!(kept(&rig, NOTES).unwrap().fails, 0);

    rig.report(&mover, &[("m1.md", Some(NOTES))], None);
    wait_for("its session for the mail", || rig.spawned() == 2);
}

#[test]
fn a_finished_turn_resets_the_fail_count() {
    let rig = rig_keeping(vec![failed(NOTES, 5)], vec![]);
    let a = rig.client();
    let (_, notes) = mail_started(&rig, &a, 5);
    notes.says(json!({"type":"title","activity":"working"}));
    a.settle();
    assert_eq!(fails(&rig, NOTES), 6, "a turn begun is not one finished");
    notes.says(json!({"type":"title","activity":"idle"}));
    a.settle();
    assert_eq!(fails(&rig, NOTES), 0);
}

#[test]
fn humans_restart_resets_the_fail_count() {
    let rig = rig_keeping(vec![failed(NOTES, 5)], vec![]);
    let a = rig.client();
    let (session, notes) = mail_started(&rig, &a, 5);
    a.attach(&session);
    a.send(json!({"type":"restart-agent","req":"r","session":session}));
    a.settle();
    notes.events.exited(Some(0));
    wait_for("the new MICA", || rig.spawned() == 3);
    a.settle();
    assert_eq!(fails(&rig, NOTES), 0);
}

#[test]
fn stop_now_and_stop_agent_write_no_end() {
    let rig = rig_keeping(vec![failed(NOTES, 1), failed(BOSS, 1)], vec![]);
    let a = rig.client();
    let (notes_session, notes) = running(&rig, NOTES, "notes");
    let (boss_session, boss) = running(&rig, BOSS, "boss");
    a.settle();
    a.attach(&notes_session);
    a.settle();
    a.attach(&boss_session);
    a.settle();
    assert_eq!(kept(&rig, NOTES), None, "The human's start clears it");
    a.send(json!({"type":"stop","session":notes_session}));
    a.send(json!({"type":"stop-agent","req":"r","session":boss_session}));
    a.settle();
    // however they exit, the harness ended them: no end is kept
    notes.events.exited(Some(1));
    boss.events.exited(Some(1));
    a.settle();
    for stamp in [NOTES, BOSS] {
        assert_eq!(in_the_listing(&a, stamp)["status"], "inactive", "{stamp}");
        assert_eq!(end(&rig, stamp), None, "{stamp}");
    }
}

#[test]
fn humans_start_resets_the_fail_count() {
    let rig = rig_keeping(vec![failed(NOTES, 10)], vec![]);
    let a = rig.client();
    running(&rig, NOTES, "notes");
    a.settle();
    assert_eq!(kept(&rig, NOTES), None);
}
