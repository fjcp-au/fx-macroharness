//! The automatic archive through the hub (`hub::auto_archive`): the timer
//! archives an agent that ended an hour ago, by `auto`, and leaves alone one
//! not ended, one starred and one with a stop mark; the sweep runs at the
//! start and again each period, with the days, and logs what it did; off,
//! neither runs. With mail: one with unhandled mail is skipped, one with
//! kept mail has it archived first (audited), and one keeping another
//! agent's mail is skipped with it unmoved; mail that comes for it while its
//! kept mail moves keeps it.

use std::path::Path;

use super::mail::{listed, ran};
use super::*;
use macroharness_spaces::convo_archive::{Refused, Swept};

/// the mail recipient, which reads and keeps mail addressed to an agent
/// that is gone
const OTHER: &str = "2026-11-05-140000+1100-other";
const GONE: &str = "2026-11-01-090000+1100-gone";

const TABS: &str = "2026-11-05-100000+1100-tabs";
const NOTES: &str = "2026-11-05-110000+1100-notes";
const STARRED: &str = "2026-11-05-120000+1100-starred";
const LIVE: &str = "2026-11-05-130000+1100-live";
/// long over an hour ago
const ENDED_AT: &str = "2026-11-05T12:00:00+11:00";

/// an agent of `ms`, its `meta.json` with `more` added
fn agent(root: &Path, id: &str, more: Value) {
    let dir = root.join("ms/.microspace/convos").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = json!({"format":"mica-conversation-meta","version":2,"name":id,"last-active":"2026-11-05T10:00:00+11:00"});
    for (key, value) in more.as_object().unwrap() {
        meta[key] = value.clone();
    }
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
}

fn ended() -> Value {
    json!({"ended":{"at":ENDED_AT}})
}

/// the ids archived so far
fn archived(rig: &Rig) -> Vec<String> {
    rig.archiver.calls().into_iter().map(|(_, id, _)| id).collect()
}

/// the log has a line with `text`, within a few seconds
fn logged(rig: &Rig, text: &str) -> bool {
    let until = Instant::now() + WAIT;
    while Instant::now() < until {
        if rig.log.lock().unwrap().iter().any(|line| line.contains(text)) {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

#[test]
fn an_agent_that_ended_an_hour_ago_is_archived_by_auto_and_the_rest_are_left_alone() {
    let root = tempfile::tempdir().unwrap();
    agent(root.path(), TABS, ended());
    agent(root.path(), NOTES, ended());
    agent(root.path(), STARRED, json!({"ended":{"at":ENDED_AT},"starred":true}));
    agent(root.path(), LIVE, json!({}));
    let rig = Rig::over(root, |settings| {
        settings.auto_archive = true;
        settings.archive_every = Duration::from_secs(1);
    });
    // a stop mark, before the first look
    let a = rig.client();
    a.send(json!({"type":"stop-after-turn","agent":"ms/notes"}));
    a.settle();

    wait_for("the archive", || !archived(&rig).is_empty());
    let (microspace, id, by) = rig.archiver.calls()[0].clone();
    assert_eq!(
        (microspace, id.as_str(), by.as_str()),
        (rig.root.path().join("ms"), TABS, "auto")
    );
    assert!(
        logged(&rig, &format!("auto archive: ms: {TABS} archived to ")),
        "{:?}",
        rig.log.lock().unwrap()
    );
    // another look, and still only tabs (the fake leaves it in place)
    thread::sleep(Duration::from_millis(1200));
    assert!(archived(&rig).iter().all(|id| id == TABS), "{:?}", archived(&rig));
}

/// a look finds two due: the second's archive starts only when the
/// first's is over, and looks meanwhile add nothing
#[test]
fn the_agents_due_are_archived_one_at_a_time() {
    let root = tempfile::tempdir().unwrap();
    agent(root.path(), TABS, json!({}));
    agent(root.path(), NOTES, json!({}));
    let rig = Rig::over(root, |settings| {
        settings.auto_archive = true;
        settings.archive_every = Duration::from_millis(300);
    });
    // held before either is due, so no look can beat it
    rig.archiver.hold.store(true, std::sync::atomic::Ordering::SeqCst);
    agent(rig.root.path(), TABS, ended());
    agent(rig.root.path(), NOTES, ended());

    wait_for("the first archive", || !archived(&rig).is_empty());
    thread::sleep(Duration::from_millis(800));
    let first = archived(&rig);
    assert_eq!(first.len(), 1, "{first:?}");
    rig.archiver
        .release(Ok(super::archive::archived(&first[0], false)));
    wait_for("the second archive", || archived(&rig).len() == 2);
    let both: BTreeSet<String> = archived(&rig).into_iter().collect();
    assert_eq!(both, BTreeSet::from([TABS.to_owned(), NOTES.to_owned()]));
}

#[test]
fn a_refusal_is_logged_but_not_a_locked_one() {
    let root = tempfile::tempdir().unwrap();
    agent(root.path(), TABS, ended());
    let rig = Rig::over(root, |settings| {
        settings.auto_archive = true;
        settings.archive_every = Duration::from_millis(200);
    });
    *rig.archiver.outcome.lock().unwrap() = Some(Err(Refused {
        kind: "locked".into(),
        message: "another live session holds the agent".into(),
    }));
    wait_for("the archive", || !archived(&rig).is_empty());
    *rig.archiver.outcome.lock().unwrap() = Some(Err(Refused {
        kind: "io".into(),
        message: "can't move it: disk full".into(),
    }));
    assert!(logged(&rig, "auto archive: ms: can't move it: disk full"));
    let lines = rig.log.lock().unwrap().clone();
    assert!(
        !lines.iter().any(|line| line.contains("holds the agent")),
        "{lines:?}"
    );
}

#[test]
fn the_sweep_runs_at_the_start_and_each_period_with_the_days_and_logs() {
    let rig = Rig::with(|settings| {
        settings.archive_keep_days = 30;
        settings.archive_sweep_every = Duration::from_millis(200);
    });
    wait_for("the first sweep", || !rig.archiver.sweeps.lock().unwrap().is_empty());
    assert_eq!(
        rig.archiver.sweeps.lock().unwrap()[0],
        (vec![rig.root.path().join("ms")], 30)
    );
    *rig.archiver.swept.lock().unwrap() = Some(Ok(Swept {
        deleted: vec![TABS.into()],
        failed: vec![(NOTES.into(), "busy".into())],
    }));
    let ms = rig.root.path().join("ms");
    let ms = ms.display();
    assert!(logged(&rig, &format!("archive sweep: {ms}: deleted {TABS}")));
    assert!(logged(&rig, &format!("archive sweep: {ms}: can't delete {NOTES}: busy")));
    *rig.archiver.swept.lock().unwrap() = Some(Err(Refused {
        kind: "failed".into(),
        message: "archive not swept: boom".into(),
    }));
    assert!(logged(&rig, &format!("archive sweep: {ms}: archive not swept: boom")));
}

/// what MICA says when its conversation is `id`
fn changed(id: &str) -> Value {
    json!({"type":"conversation-changed","id":&id[23..],"stamp":&id[..22]})
}

/// three agents, each run in turn and ended: tabs leaves its mail `m1`
/// unread; notes reads and keeps its `m2`; other, the recipient, reads and
/// keeps `m3`, addressed to an agent that is gone. `before` runs on the rig
/// before the `ended` marks are written, so the timer acts only then; the
/// mail mover comes back with the rig
fn mail_rig(audit: &Path, before: impl FnOnce(&Rig)) -> (Rig, Fake) {
    let root = tempfile::tempdir().unwrap();
    for id in [TABS, NOTES, OTHER] {
        agent(root.path(), id, json!({}));
    }
    let audit = audit.to_owned();
    let rig = Rig::over(root, move |settings| {
        settings.audit_dir = Some(audit);
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
        // no agent started again for its mail while the test runs
        settings.mail_timing.backoff = vec![Duration::from_secs(60)];
        settings.auto_archive = true;
        settings.archive_every = Duration::from_millis(200);
    });
    let a = rig.client();
    let mover = rig.mover(&a);
    let mut inbox: Vec<(&str, Option<&str>)> = Vec::new();
    for (id, message, to, reads) in [
        (TABS, "m1", TABS, false),
        (NOTES, "m2", NOTES, true),
        (OTHER, "m3", GONE, true),
    ] {
        let (session, mica) = rig.start(&a);
        mica.says(changed(id));
        a.event();
        inbox.push((message, Some(to)));
        rig.report(&mover, &inbox, Some(OTHER));
        wait_for("the mail posted", || listed(&a, &session)["mail"] == json!(1));
        if reads {
            ran(&mica, &format!("fx-macromail read -m {message}"));
            thread::sleep(Duration::from_millis(200));
        }
        mica.events.exited(Some(0));
        a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
    }
    before(&rig);
    for id in [TABS, NOTES, OTHER] {
        agent(rig.root.path(), id, ended());
    }
    (rig, mover)
}

#[test]
fn kept_mail_is_archived_first_and_audited_and_unhandled_or_anothers_mail_keeps_the_agent() {
    let log = tempfile::tempdir().unwrap();
    let (rig, _mover) = mail_rig(log.path(), |_| {});

    wait_for("the archive", || !archived(&rig).is_empty());
    // the kept mail went first, and only notes's own
    assert_eq!(
        rig.recipients.archived_mail()[0],
        (rig.root.path().join("ms"), vec!["m2".to_owned()])
    );
    assert_eq!(archived(&rig)[0], NOTES);
    assert!(logged(&rig, &format!("auto archive: ms: {NOTES}: kept mail: archived m2")));
    // more looks: tabs (m1 unread) and other (m3 another's) stay
    thread::sleep(Duration::from_millis(800));
    assert!(archived(&rig).iter().all(|id| id == NOTES), "{:?}", archived(&rig));
    assert!(
        rig.recipients
            .archived_mail()
            .iter()
            .all(|(_, ids)| ids == &["m2"]),
        "{:?}",
        rig.recipients.archived_mail()
    );

    rig.shutdown();
    let chores: Vec<Value> = super::audit::entries(log.path())
        .into_iter()
        .filter(|entry| entry["what"] == "kept-mail")
        .collect();
    assert_eq!(
        (&chores[0]["kind"], &chores[0]["ok"], &chores[0]["detail"]),
        (
            &json!("harness"),
            &json!(true),
            &json!(format!("ms: {NOTES}: kept mail: archived m2"))
        )
    );
}

#[test]
fn kept_mail_that_cant_be_archived_keeps_the_agent_and_is_audited() {
    let log = tempfile::tempdir().unwrap();
    let (rig, _mover) = mail_rig(log.path(), |rig| {
        rig.recipients.refuse_mail.lock().unwrap().insert("m2".into());
    });

    wait_for("the move", || !rig.recipients.archived_mail().is_empty());
    assert!(logged(
        &rig,
        &format!("auto archive: ms: {NOTES}: kept mail: can't archive m2: can't archive m2")
    ));
    thread::sleep(Duration::from_millis(500));
    assert!(archived(&rig).is_empty(), "{:?}", archived(&rig));

    rig.shutdown();
    let chore = super::audit::entries(log.path())
        .into_iter()
        .find(|entry| entry["what"] == "kept-mail")
        .unwrap();
    assert_eq!(chore["ok"], json!(false));
}

#[test]
fn mail_that_comes_while_kept_mail_moves_keeps_the_agent() {
    let log = tempfile::tempdir().unwrap();
    let (rig, mover) = mail_rig(log.path(), |rig| {
        *rig.recipients.hold_mail.lock().unwrap() = true;
    });

    wait_for("the move", || rig.recipients.holds_mail());
    // m4 comes for notes while m2 moves
    rig.report(&mover, &[("m1", Some(TABS)), ("m3", Some(GONE)), ("m4", Some(NOTES))], Some(OTHER));
    thread::sleep(Duration::from_millis(200));
    rig.recipients.release_mail();

    wait_for("the log", || {
        logged(&rig, &format!("auto archive: ms: {NOTES}: mail came during the move, kept"))
    });
    thread::sleep(Duration::from_millis(300));
    assert!(archived(&rig).is_empty(), "{:?}", archived(&rig));
}

#[test]
fn off_neither_runs() {
    let root = tempfile::tempdir().unwrap();
    agent(root.path(), TABS, ended());
    let rig = Rig::over(root, |settings| {
        settings.auto_archive = false;
        settings.archive_every = Duration::from_millis(50);
        settings.archive_keep_days = 0;
        settings.archive_sweep_every = Duration::from_millis(50);
    });
    rig.client().settle();
    thread::sleep(Duration::from_millis(300));
    assert!(rig.archiver.calls().is_empty());
    assert!(rig.archiver.sweeps.lock().unwrap().is_empty());
}
