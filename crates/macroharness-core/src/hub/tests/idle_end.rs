//! The idle end through the hub (`hub::idle_end`): an agent another agent
//! started, not kept awake, idle for the hour by the book's clock, has its
//! MICA closed at the automatic archive's look, and its session ends
//! `idle`; one the human started, one kept awake, one idle too short a while
//! and one with the setting off are left alone.

use std::path::Path;
use std::time::SystemTime;

use microprotocol::agents::{AgentState, Stop, StopState};
use microprotocol::resume::RememberedAgent;
use microprotocol_util::clock::LocalTime;

use super::*;
use macroharness_sessions::viewer::{Remembered, RememberedStop};

const STAMP: &str = "2026-12-15-100000+0800";
const ID: &str = "2026-12-15-100000+0800-scout";

/// the aware local time `secs` ago, as the book keeps it
fn ago(secs: u64) -> String {
    LocalTime::at(SystemTime::now() - Duration::from_secs(secs)).ymd_hms_offset()
}

/// a root whose book remembers the agent `ID` of `ms` idle since `changed`,
/// its `meta.json` with `more` added
fn root_with(changed: String, more: Value) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/test-state")).unwrap();
    let dir = root.path().join("ms/.microspace/convos").join(ID);
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = json!({"format":"mica-conversation-meta","version":2,"name":"scout","last-active":"2026-12-15T10:00:00+08:00"});
    for (key, value) in more.as_object().unwrap() {
        meta[key] = value.clone();
    }
    write_meta(&dir, &meta);
    Remembered {
        agents: vec![RememberedAgent {
            microspace: "ms".into(),
            stamp: STAMP.into(),
            state: AgentState::Idle,
            changed: Some(changed),
            ..Default::default()
        }],
        ..Remembered::default()
    }
    .save(root.path())
    .unwrap();
    root
}

fn write_meta(dir: &Path, meta: &Value) {
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
}

/// a harness over `root` whose look runs every 200 ms
fn rig_over(root: tempfile::TempDir, after: Duration) -> Rig {
    rig_with(root, after, |_| {})
}

/// as `rig_over`, with `tweak` applied to the settings too
fn rig_with(root: tempfile::TempDir, after: Duration, tweak: impl FnOnce(&mut Settings)) -> Rig {
    Rig::over(root, move |settings| {
        settings.state_dir = settings.root.join("state");
        settings.auto_archive = true;
        settings.archive_every = Duration::from_millis(200);
        settings.end_idle_after = after;
        settings.stop_timeout = Duration::from_millis(50);
        tweak(settings);
    })
}

/// the agent runs, at its prompt
fn running_idle(rig: &Rig) -> (String, Fake) {
    let (session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":"scout","stamp":STAMP}));
    mica.says(prompt());
    (session, mica)
}

const HOUR: Duration = Duration::from_secs(60 * 60);

#[test]
fn an_agent_another_agent_started_that_sat_idle_an_hour_ends_idle() {
    let root = root_with(ago(2 * 60 * 60), json!({"starter":"ms/2026-12-14-090000+0800"}));
    let rig = rig_over(root, HOUR);
    let a = rig.client();
    let (session, mica) = running_idle(&rig);
    wait_for("its input to close", || mica.closed());
    mica.events.exited(Some(0));
    a.until(|line| *line == ending(&session, EndReason::Idle));
    a.until(|line| *line == ended(&session, EndReason::Idle, Some(0)));
    // no stop mark, and the book forgets it
    assert!(Remembered::read(rig.root.path()).unwrap().stops.is_empty());
    wait_for("the book to forget it", || {
        Remembered::read(rig.root.path()).unwrap().agents.is_empty()
    });
}

#[test]
fn an_agent_human_started_or_kept_awake_or_idle_too_short_a_while_is_left_alone() {
    let other = json!({"starter":"ms/2026-12-14-090000+0800"});
    for (changed, more, awake) in [
        (ago(2 * 60 * 60), json!({"starter":microprotocol::agents::STARTER_FELIX}), false),
        (ago(2 * 60 * 60), json!({}), false),
        (ago(2 * 60 * 60), other.clone(), true),
        (ago(10 * 60), other.clone(), false),
    ] {
        let rig = rig_over(root_with(changed, more.clone()), HOUR);
        let (_, mica) = running_idle(&rig);
        if awake {
            mica.says(json!({"type":"meta-changed","stay_awake":true}));
        }
        thread::sleep(Duration::from_millis(900));
        assert!(!mica.closed(), "{more} {awake}");
    }
}

#[test]
fn a_starred_agent_or_one_with_the_setting_off_is_left_alone() {
    let old = ago(2 * 60 * 60);
    let starter = json!({"starter":"ms/2026-12-14-090000+0800"});
    let starred = json!({"starter":"ms/2026-12-14-090000+0800","starred":true});
    for (more, after) in [(starred, HOUR), (starter, Duration::ZERO)] {
        let rig = rig_over(root_with(old.clone(), more.clone()), after);
        let (_, mica) = running_idle(&rig);
        thread::sleep(Duration::from_millis(900));
        assert!(!mica.closed(), "{more}");
    }
}

/// an old idle agent another agent started
fn due() -> tempfile::TempDir {
    root_with(ago(2 * 60 * 60), json!({"starter":"ms/2026-12-14-090000+0800"}))
}

#[test]
fn mail_routed_to_the_agent_or_its_being_the_mail_recipient_keeps_it() {
    for recipient in [false, true] {
        let rig = rig_with(due(), HOUR, |settings| {
            settings.mail_prompts = true;
            settings.mail_timing.settle = Duration::ZERO;
        });
        let a = rig.client();
        let mover = rig.mover(&a);
        let (_, mica) = running_idle(&rig);
        if recipient {
            rig.report(&mover, &[], Some(ID));
        } else {
            rig.report(&mover, &[("m1", Some(ID))], None);
        }
        thread::sleep(Duration::from_millis(900));
        assert!(!mica.closed(), "recipient {recipient}");
    }
}

#[test]
fn the_idle_end_is_audited_and_keeps_a_stop_mark() {
    let log = tempfile::tempdir().unwrap();
    let audit = log.path().to_owned();
    let root = due();
    let mut book = Remembered::read(root.path()).unwrap();
    book.stops.push(RememberedStop {
        microspace: "ms".into(),
        stamp: STAMP.into(),
        stop: Stop {
            state: StopState::Stopped,
            by: microprotocol::agents::STARTER_FELIX.into(),
            at: "2026-12-15 10:00:00+08:00".into(),
                cause: String::new(),
        },
    });
    book.save(root.path()).unwrap();
    let rig = rig_with(root, HOUR, move |settings| settings.audit_dir = Some(audit));
    let (_, mica) = running_idle(&rig);
    wait_for("its input to close", || mica.closed());
    mica.events.exited(Some(0));
    wait_for("the book to forget it", || {
        Remembered::read(rig.root.path()).unwrap().agents.is_empty()
    });
    // the stop mark it had stays
    assert_eq!(Remembered::read(rig.root.path()).unwrap().stops.len(), 1);
    rig.shutdown();
    let ended: Vec<Value> = super::audit::entries(log.path())
        .into_iter()
        .filter(|entry| entry["event"] == "ended" && entry["reason"] == "idle")
        .collect();
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert!(ended[0]["idle_minutes"].as_u64().unwrap() >= 119);
}

#[test]
fn an_agent_mid_turn_is_left_alone() {
    let root = root_with(ago(2 * 60 * 60), json!({"starter":"ms/2026-12-14-090000+0800"}));
    let rig = rig_over(root, HOUR);
    let (_, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":"scout","stamp":STAMP}));
    mica.says(json!({"type":"title","activity":"working"}));
    thread::sleep(Duration::from_millis(900));
    assert!(!mica.closed());
}

#[test]
fn mail_that_comes_after_the_end_starts_the_agent_again() {
    let rig = rig_with(due(), HOUR, |settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
        settings.mail_timing.backoff = vec![Duration::from_millis(300)];
    });
    let a = rig.client();
    let mover = rig.mover(&a);
    let (session, mica) = running_idle(&rig);
    wait_for("its input to close", || mica.closed());
    mica.events.exited(Some(0));
    a.until(|line| *line == ending(&session, EndReason::Idle));
    a.until(|line| *line == ended(&session, EndReason::Idle, Some(0)));
    // no stop time: nothing keeps mail from starting it
    assert!(Remembered::read(rig.root.path()).unwrap().stops.is_empty());
    // the mover counts too: the mover, the agent, then its start for mail
    assert_eq!(rig.spawned(), 2);
    rig.report(&mover, &[("m1.md", Some(ID))], None);
    wait_for("the agent started again", || rig.spawned() == 3);
}

#[test]
fn a_relaunched_agent_keeps_its_old_changed_when_its_first_summary_is_idle() {
    let changed = ago(2 * 60 * 60);
    // the setting is off, so the first summary alone is under test
    let rig = rig_over(root_with(changed.clone(), json!({"starter":"ms/2026-12-14-090000+0800"})), Duration::ZERO);
    let (_, mica) = running_idle(&rig);
    // the agent's first summary is `idle`, the book's state: no new clock
    thread::sleep(Duration::from_millis(500));
    assert!(!mica.closed());
    let book = Remembered::read(rig.root.path()).unwrap();
    assert_eq!(book.agents[0].changed.as_deref(), Some(changed.as_str()));
}

// ---- the refusals: each ends nothing ----------------------------------------------------

/// the look a second apart, so a test sets its refusal up before the first
fn slow(settings: &mut Settings) {
    settings.archive_every = Duration::from_secs(1);
}

/// whether the harness logged `text` within a few seconds
fn logged(rig: &Rig, text: &str) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if rig.log.lock().unwrap().iter().any(|line| line.contains(text)) {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

/// the look has run twice over the agent, and ended nothing
fn nothing_ended(rig: &Rig) {
    thread::sleep(Duration::from_millis(2500));
    let log = rig.log.lock().unwrap();
    assert!(
        !log.iter().any(|line| line.contains("idle end:") && line.contains("ended after")),
        "{log:?}"
    );
}

/// a due agent of a package folder (`ms/scout.agent-test`) holding a
/// reminder due in an hour
fn packaged_due() -> tempfile::TempDir {
    let starter = "ms/2026-12-14-090000+0800";
    let root = root_with(ago(2 * 60 * 60), json!({"starter":starter}));
    let package = root.path().join("ms/scout.agent-test");
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":STAMP,"name":"scout"});
    std::fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"starter":starter,
        "last-active":"2026-12-15T10:00:00+08:00"});
    write_meta(&package.join("conversation"), &meta);
    let in_an_hour = LocalTime::at(SystemTime::now() + HOUR).ymd_hms_offset();
    let reminder = json!({"id":"r1","prompt":"check","label":"build",
        "schedule":{"every":"2h"},"created":ago(3600),"next_due":in_an_hour});
    let file = json!({"version":1,"reminders":[reminder]});
    std::fs::write(package.join("reminders.json"), file.to_string()).unwrap();
    root
}

#[test]
fn an_agent_coming_down_already_is_not_ended_by_the_idle_end() {
    let rig = rig_with(due(), HOUR, |settings| {
        slow(settings);
        // it stays coming down for the whole look
        settings.stop_timeout = Duration::from_secs(8);
    });
    let (_, mica) = running_idle(&rig);
    mica.says(json!({"type":"restart-requested","reason":"config changed"}));
    assert!(logged(&rig, "not ended: coming down already"));
    nothing_ended(&rig);
}

#[test]
fn an_agent_being_put_to_sleep_is_not_ended() {
    let rig = rig_with(due(), HOUR, slow);
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"scout","stamp":STAMP}));
    mica.says(prompt());
    a.send(json!({"type":"pause","req":"p","session":session}));
    a.until(|line| matches!(line, Outbound::Pausing { .. }));
    // the pause's blank Enter resolves the gate, so the mid-turn check refuses
    // first; `being put to sleep` shows only in the instant between MICA's
    // answer and the next blank
    assert!(logged(&rig, "not ended: mid-turn"));
    nothing_ended(&rig);
    assert!(!mica.closed());
}

#[test]
fn an_agent_with_a_shell_command_running_is_not_ended() {
    let rig = rig_with(due(), HOUR, |settings| {
        slow(settings);
        settings.shells = true;
    });
    let (_, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":"scout","stamp":STAMP}));
    super::agent_lines::busy_shell(&rig, &mica);
    mica.says(prompt());
    assert!(logged(&rig, "not ended: a shell command is running"));
    nothing_ended(&rig);
    assert!(!mica.closed());
}

#[test]
fn an_agent_holding_a_reminder_is_not_ended() {
    let rig = rig_with(packaged_due(), HOUR, slow);
    let (_, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":"scout.agent-test","stamp":STAMP}));
    mica.says(prompt());
    assert!(logged(&rig, "not ended: a reminder is pending"));
    nothing_ended(&rig);
    assert!(!mica.closed());
}

#[test]
fn an_agent_being_renamed_is_not_ended() {
    let rig = rig_with(due(), HOUR, slow);
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":["rename-agent"]}));
    mica.says(json!({"type":"conversation-changed","id":"scout","stamp":STAMP}));
    mica.says(prompt());
    a.send(json!({"type":"rename-conversation","req":"n","location":"ms","conversation":STAMP,"name":"Later"}));
    // MICA is asked, and never answers
    wait_for("MICA to be asked", || {
        mica.received().iter().any(|line| line.contains("rename-agent"))
    });
    assert!(logged(&rig, "not ended: being archived, moved, renamed or deleted"));
    nothing_ended(&rig);
    assert!(!mica.closed());
}

// Not tested, each unreachable through the hub:
// - limited (`idle_refusal`'s first check, kept as a guard): the limit summary
//   makes the book entry Limited and resets `changed` (resuming.rs:771-773),
//   so `idle_for` skips the agent before `idle_refusal` is asked.
// - lines queued (`idle_refusal`): reachable only under a pacer hold of an
//   idle agent's mail nudge or reminder run (idle.rs:142-148, pacing.rs:288),
//   which the rig cannot hold here; the mail and reminder refusals refuse
//   that agent anyway (the queue check only runs first).
// - about to resume (`resume_holds`): a resume item exists only for a book
//   entry that was not idle; the item's session flipping the state resets
//   `changed` the same way, and `idle_for` takes only Idle or Paused entries.
// - archived, deleted, moved: each takes the session down in the same call
//   (`archive_line.rs` inserts `archive_after` with `agent_down_for_archive`),
//   so "coming down already" refuses them first; renamed stays up, and is
//   tested above.
