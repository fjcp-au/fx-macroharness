//! Reminders through the hub (`hub::schedules`): the agents' `reminders.json` read and listed,
//! a MICA's `reminders-changed`, the timer on a fake clock, the agent a run starts or wakes, the
//! audit entries, a client's `reminder-cancel`, the old store's migration (and one that fails),
//! the old frames refused, an agent's deletion, archiving or rename, one overdue at launch, one
//! held back from the automatic archive, an agent with copies, an unreadable file, a package
//! moved in, the toolbox's timeout, and a run lost to a restart or a crash, or never started
//! (005252); a call reminder's short-lived run (100857) on a fake `reminder-run`: quiet, waking,
//! needing a session, dying, killed, failing to start, skipped while it goes or for a stopped
//! agent, and killed as the harness stops.

use std::sync::atomic::AtomicI64;
use std::time::SystemTime;

use microprotocol::scheduled_prompt::{format_in, parse_time, Local, ScheduledPrompt};
use microprotocol::ui_events::ORIGIN_SCHEDULE;
use microprotocol_util::audit::KIND_REMINDER;

use super::*;

const BOSS: &str = "2026-12-02-080000+1100";

/// a file agent's stamp, its package beside `docs/a.md`
const NOTES: &str = "2026-11-13-100000+1100";

/// an agent with no reminders
const IDLE: &str = "2026-12-01-090000+1100";

/// an agent whose package comes back after the start
const BACK: &str = "2026-12-01-100000+1100";

/// a fake clock: epoch seconds, started at the real time
#[derive(Clone)]
struct Clock(Arc<AtomicI64>);

impl Clock {
    fn new() -> Self {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        Self(Arc::new(AtomicI64::new(i64::try_from(now).unwrap())))
    }

    fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }

    fn as_pacing(&self) -> super::super::pacing::Clock {
        let at = self.0.clone();
        Arc::new(move || at.load(Ordering::SeqCst))
    }
}

fn rig_over(root: tempfile::TempDir, clock: &Clock) -> Rig {
    made(root, clock, None)
}

fn made(root: tempfile::TempDir, clock: &Clock, audit: Option<PathBuf>) -> Rig {
    Rig::made(
        root,
        |settings| {
            settings.summary_interval = Duration::ZERO;
            settings.audit_dir = audit;
        },
        None,
        Some(clock.as_pacing()),
    )
}

/// the `reminder` entries of the audit log in `log`: each one's event and id (read once the
/// rig is shut down)
fn reminder_audit(log: &tempfile::TempDir) -> Vec<(String, String)> {
    super::audit::of_kind(&super::audit::entries(log.path()), KIND_REMINDER)
        .iter()
        .map(|entry| {
            let field = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
            (field("event"), field("id"))
        })
        .collect()
}

/// a reminder as an agent's file holds it: every two hours, due in an hour
fn reminder(clock: &Clock, id: &str, prompt: &str) -> Value {
    json!({
        "id": id,
        "prompt": prompt,
        "label": "build",
        "schedule": {"every": "2h"},
        "created": in_hours(clock, -1),
        "next_due": in_hours(clock, 1),
    })
}

/// an agent's package at `rel` in `ms` (`boss.agent-test`, `docs/a.md.agent-test`), holding
/// `reminders`; `about` names a file agent's file (beside its package)
fn package(
    root: &Path,
    rel: &str,
    stamp: &str,
    name: &str,
    about: Option<&str>,
    reminders: &[Value],
) -> PathBuf {
    let package = root.join("ms").join(rel);
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    let mut agent = json!({"format":"fx-agent","version":1,"stamp":stamp,"name":name});
    if let Some(about) = about {
        agent["about"] = json!(about);
    }
    std::fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-12-01T10:00:00+11:00"});
    std::fs::write(package.join("conversation/meta.json"), meta.to_string()).unwrap();
    write_reminders(&package, reminders);
    package
}

/// an agent's `reminders.json`, as the toolbox writes it
fn write_reminders(package: &Path, reminders: &[Value]) {
    let file = json!({"version":1,"reminders":reminders});
    std::fs::write(package.join("reminders.json"), file.to_string()).unwrap();
}

/// a root with the folder agent `boss`'s package, holding `reminders`
fn boss_root(reminders: &[Value]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    package(root.path(), "boss.agent-test", BOSS, "boss", None, reminders);
    root
}

/// a ping and its pong: the hub's loop looks at the clock again
fn poke(watcher: &Watcher) {
    watcher.send(json!({"type":"ping","req":"poke"}));
    watcher.until(|line| matches!(line, Outbound::Pong { req } if req.as_deref() == Some("poke")));
}

/// a ping, its pong not waited for: a listing the loop sends before it stays to be read
fn nudge(watcher: &Watcher) {
    watcher.send(json!({"type":"ping","req":"nudge"}));
}

/// waits for the run the fake was sent: a `line` marked as a reminder's
fn wait_run(mica: &Fake) -> Value {
    let until = std::time::Instant::now() + WAIT;
    loop {
        let runs = sent(mica, "line");
        if let Some(run) = runs.iter().find(|line| line["origin"] == ORIGIN_SCHEDULE) {
            return run.clone();
        }
        assert!(std::time::Instant::now() < until, "{:?}", mica.received());
        thread::sleep(Duration::from_millis(10));
    }
}

/// the folder agent `boss` of `ms` (its package made already), at its prompt
fn boss(rig: &Rig) -> (String, Fake) {
    let (session, mica) = boss_working(rig);
    mica.says(at_prompt());
    (session, mica)
}

/// the folder agent `boss` of `ms`, mid-turn
fn boss_working(rig: &Rig) -> (String, Fake) {
    let (session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":"boss.agent-test","stamp":BOSS}));
    mica.says(json!({"type":"title","activity":"working"}));
    (session, mica)
}

fn at_prompt() -> Value {
    json!({"type":"prompt","percent":3,"time":"t","provider":"p","conversation":BOSS,"cache_expires_at":null})
}

/// the lines of `kind` the fake was sent
fn sent(mica: &Fake, kind: &str) -> Vec<Value> {
    mica.received()
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["type"] == kind)
        .collect()
}

/// waits for the `n`th (from 1) line of `kind` the fake was sent
fn wait_sent(mica: &Fake, kind: &str, n: usize) -> Value {
    let until = std::time::Instant::now() + WAIT;
    loop {
        if let Some(found) = sent(mica, kind).get(n - 1) {
            return found.clone();
        }
        assert!(std::time::Instant::now() < until, "{:?}", mica.received());
        thread::sleep(Duration::from_millis(10));
    }
}

/// the next `scheduled-prompts` line, read raw
fn listing(watcher: &Watcher) -> (String, Vec<ScheduledPrompt>) {
    loop {
        match watcher.0.recv_timeout(WAIT).expect("a listing within the wait") {
            Outbound::ScheduledPrompts { microspace, prompts } => return (microspace, prompts),
            _ => continue,
        }
    }
}

/// the next listing that passes `test`
fn listing_until(
    watcher: &Watcher,
    test: impl Fn(&[ScheduledPrompt]) -> bool,
) -> Vec<ScheduledPrompt> {
    loop {
        let (_, prompts) = listing(watcher);
        if test(&prompts) {
            return prompts;
        }
    }
}

fn in_hours(clock: &Clock, hours: i64) -> String {
    format_in(clock.now() + hours * 3600, &Local)
}

#[test]
fn a_packages_reminders_are_listed_to_every_client() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "check the build")]), &clock);

    let (microspace, prompts) = listing(&rig.client());
    assert_eq!(microspace, "ms");
    assert_eq!(prompts.len(), 1);
    let listed = &prompts[0];
    assert_eq!(listed.id, "r1");
    assert_eq!(listed.stamp, BOSS);
    assert_eq!(listed.name, "boss");
    assert_eq!(listed.prompt, "check the build");
    assert!(!listed.queued, "not fired yet");

    // a client attaching later gets the listing too
    let (_, prompts) = listing(&rig.client());
    assert_eq!(prompts.len(), 1);
}

#[test]
fn a_due_reminder_goes_as_a_line_marked_with_its_id_and_is_audited_fired() {
    let clock = Clock::new();
    let log = tempfile::tempdir().unwrap();
    let root = boss_root(&[reminder(&clock, "r1", "check the build")]);
    let rig = made(root, &clock, Some(log.path().to_owned()));
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);
    watcher.quiet();
    assert!(sent(&mica, "line").is_empty(), "not due yet");

    clock.advance(3600 + 30);
    nudge(&watcher);
    let run = wait_run(&mica);
    assert_eq!(run["reminder"], "r1");
    let text = run["text"].as_str().unwrap();
    assert!(text.contains("check the build"), "{text}");
    assert!(text.contains("\"build\""), "{text}");
    // queued until its agent's file moves it on
    let queued = listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued));
    assert_eq!(queued[0].id, "r1");

    // once per due time: nothing more while the file says the same
    mica.says(at_prompt());
    poke(&watcher);
    poke(&watcher);
    assert_eq!(sent(&mica, "line").len(), 1);

    rig.shutdown();
    assert_eq!(reminder_audit(&log), [("fired".to_owned(), "r1".to_owned())]);
}

#[test]
fn reminders_changed_rereads_the_file_and_a_moved_on_reminder_is_no_longer_queued() {
    let clock = Clock::new();
    let first = reminder(&clock, "r1", "check the build");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 30);
    nudge(&watcher);
    wait_run(&mica);
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued));

    // the run's turn starts: the toolbox moves it on, and MICA says so
    let mut moved = first.clone();
    moved["next_due"] = json!(in_hours(&clock, 2));
    moved["last_ran"] = json!(in_hours(&clock, 0));
    let added = reminder(&clock, "r2", "tidy up");
    write_reminders(&package, &[moved, added]);
    mica.says(json!({"type":"reminders-changed"}));
    let prompts = listing_until(&watcher, |prompts| prompts.len() == 2);
    assert!(prompts.iter().all(|p| !p.queued), "{prompts:?}");
    let r1 = prompts.iter().find(|p| p.id == "r1").unwrap();
    assert_eq!(parse_time(&r1.next_due), Some(clock.now() + 2 * 3600));
    assert!(r1.last_ran.is_some());
}

#[test]
fn a_run_while_the_agent_works_waits_for_its_prompt() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "hourly")]), &clock);
    let (_, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    nudge(&watcher);
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued));
    assert!(sent(&mica, "line").is_empty(), "nothing goes mid-turn");

    mica.says(at_prompt());
    let run = wait_run(&mica);
    assert_eq!(run["reminder"], "r1");
}

#[test]
fn a_due_reminder_of_an_inactive_agent_is_skipped_not_started() {
    let clock = Clock::new();
    let log = tempfile::tempdir().unwrap();
    let root = boss_root(&[reminder(&clock, "r1", "look at the build")]);
    let package = root.path().join("ms/boss.agent-test").display().to_string();
    let rig = made(root, &clock, Some(log.path().to_owned()));
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.spawned(), 0, "no agent is started for a reminder");
    let calls = rig.reminders.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0, ["skip", "--package", package.as_str(), "--id", "r1"]);

    rig.shutdown();
    assert_eq!(reminder_audit(&log), [("skipped".to_owned(), "r1".to_owned())]);
}

#[test]
fn a_skipped_reminder_carries_the_reason_in_its_audit_entry() {
    let clock = Clock::new();
    let log = tempfile::tempdir().unwrap();
    let rig = made(
        boss_root(&[reminder(&clock, "r1", "look at the build")]),
        &clock,
        Some(log.path().to_owned()),
    );
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    poke(&watcher);
    rig.shutdown();
    let entries = super::audit::of_kind(&super::audit::entries(log.path()), KIND_REMINDER);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["why"], "inactive");
}

#[test]
fn a_due_reminder_of_a_file_agent_is_skipped_as_any_other() {
    let clock = Clock::new();
    let root = tempfile::tempdir().unwrap();
    let rules = [reminder(&clock, "r1", "look at the build")];
    package(root.path(), "docs/a.md.agent-test", NOTES, "notes", Some("a.md"), &rules);
    std::fs::write(root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    let rig = rig_over(root, &clock);
    let a = rig.client();
    listing(&a);

    clock.advance(3600 + 5);
    poke(&a);
    poke(&a);
    assert_eq!(rig.spawned(), 0, "not started");
    let calls = rig.reminders.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0[0], "skip");
}

#[test]
fn a_skip_the_toolbox_refuses_neither_fires_nor_is_tried_again_at_that_due_time() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "look at the build")]), &clock);
    let a = rig.client();
    listing(&a);

    rig.reminders.fail(Some("read-only"));
    clock.advance(3600 + 5);
    poke(&a);
    poke(&a);
    assert_eq!(rig.spawned(), 0);
    assert_eq!(rig.reminders.calls().len(), 1, "one try");

    clock.advance(600);
    poke(&a);
    poke(&a);
    assert_eq!(rig.spawned(), 0);
    assert_eq!(rig.reminders.calls().len(), 1, "no second try at the same due time");
}

#[test]
fn an_off_reminder_is_never_fired_nor_skipped() {
    let clock = Clock::new();
    let mut off = reminder(&clock, "r1", "look at the build");
    off["enabled"] = json!(false);
    let rig = rig_over(boss_root(&[off]), &clock);
    let (_, mica) = boss_working(&rig);
    let watcher = rig.client();
    let (_, prompts) = listing(&watcher);
    assert!(!prompts[0].enabled, "{prompts:?}");

    clock.advance(3600 + 5);
    poke(&watcher);
    poke(&watcher);
    mica.says(at_prompt());
    poke(&watcher);
    assert!(sent(&mica, "line").is_empty(), "nothing fired");
    assert!(rig.reminders.calls().is_empty(), "nothing skipped");
}

#[test]
fn a_reminder_of_an_agent_held_by_another_window_is_left_alone() {
    let clock = Clock::new();
    let root = boss_root(&[reminder(&clock, "r1", "look at the build")]);
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let a = rig.client();
    listing(&a);

    let _lock = hold(&package.join("conversation"));
    clock.advance(3600 + 5);
    poke(&a);
    poke(&a);
    assert_eq!(rig.spawned(), 0);
    assert!(rig.reminders.calls().is_empty(), "not skipped: it may be running elsewhere");
}

#[test]
fn a_clients_enable_goes_to_the_toolbox_and_the_listing_follows() {
    let clock = Clock::new();
    let root = boss_root(&[reminder(&clock, "r1", "one")]);
    let package = root.path().join("ms/boss.agent-test").display().to_string();
    let rig = rig_over(root, &clock);
    let watcher = rig.client();
    assert_eq!(listing(&watcher).1.len(), 1);

    watcher.send(json!({
        "type":"reminder-enable","microspace":"ms","stamp":BOSS,"id":"r1","enabled":false
    }));
    let (microspace, prompts) = listing(&watcher);
    assert_eq!(microspace, "ms");
    assert!(!prompts[0].enabled, "{prompts:?}");
    let calls = rig.reminders.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(
        calls[0].0,
        ["enable", "--package", package.as_str(), "--id", "r1", "--off"]
    );

    watcher.send(json!({
        "type":"reminder-enable","microspace":"ms","stamp":BOSS,"id":"r1","enabled":true
    }));
    let (_, prompts) = listing(&watcher);
    assert!(prompts[0].enabled, "{prompts:?}");
    assert_eq!(rig.reminders.calls()[1].0.last().unwrap(), "--on");
}

#[test]
fn a_clients_cancel_goes_to_the_toolbox_and_the_listing_follows() {
    let clock = Clock::new();
    let both = [reminder(&clock, "r1", "one"), reminder(&clock, "r2", "two")];
    let root = boss_root(&both);
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let watcher = rig.client();
    assert_eq!(listing(&watcher).1.len(), 2);

    watcher.send(json!({"type":"reminder-cancel","microspace":"ms","stamp":BOSS,"id":"r1"}));
    let (microspace, left) = listing(&watcher);
    assert_eq!(microspace, "ms");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, "r2");
    let calls = rig.reminders.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let package = package.display().to_string();
    assert_eq!(calls[0].0, ["cancel", "--package", package.as_str(), "--id", "r1"]);

    // a cancel that fails: the listing comes again, unchanged
    rig.reminders.fail(Some("no such reminder"));
    watcher.send(json!({"type":"reminder-cancel","microspace":"ms","stamp":BOSS,"id":"r2"}));
    assert_eq!(listing(&watcher).1.len(), 1);
}

#[test]
fn the_old_store_is_imported_into_each_agents_package_and_renamed() {
    let clock = Clock::new();
    let root = boss_root(&[]);
    let config = root.path().join("ms/.microspace");
    let (created, due) = (in_hours(&clock, -1), in_hours(&clock, 1));
    let entry = |stamp: &str, id: &str| {
        json!({"id":id,"stamp":stamp,"name":"x","prompt":"p","schedule":{"every":"2h"},
            "created":created,"next_due":due})
    };
    let old = json!({"version":1,"prompts":[entry(BOSS, "sp-1"), entry("2026-01-01-100000+1100", "sp-gone")]});
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("schedules.json"), old.to_string()).unwrap();
    let rig = rig_over(root, &clock);

    wait_for("the rename", || config.join("schedules.json.migrated").exists());
    assert!(!config.join("schedules.json").exists());
    let calls = rig.reminders.calls();
    // the agent with no package is dropped; the other's entries go to its package
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (args, file) = &calls[0];
    assert_eq!(args[0], "import");
    assert!(args[2].ends_with("boss.agent-test"), "{args:?}");
    let imported: Value = serde_json::from_str(file.as_deref().unwrap()).unwrap();
    assert_eq!(imported.as_array().unwrap().len(), 1);
    assert_eq!(imported[0]["id"], "sp-1");
    // the temporary file is gone
    assert!(!Path::new(&args[4]).exists());
}

#[test]
fn the_old_frames_are_refused() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[]), &clock);
    let (_, mica) = boss(&rig);

    mica.says(json!({"type":"prompt-schedule","req":"s1","prompt":"check","schedule":{"every":"2h"}}));
    mica.says(json!({"type":"prompt-cancel","req":"c1"}));
    let first = wait_sent(&mica, "prompt-refused", 1);
    let second = wait_sent(&mica, "prompt-refused", 2);
    assert_eq!(first["req"], "s1");
    assert_eq!(second["req"], "c1");
    for refused in [first, second] {
        assert_eq!(refused["reason"], "other");
        assert!(refused["detail"].as_str().unwrap().contains("reminder"), "{refused}");
    }
}

#[test]
fn deleting_an_agent_drops_its_reminders_and_its_waiting_run() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "hourly")]), &clock);
    let (_, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);
    // due mid-turn: its run waits on the agent
    clock.advance(3600 + 5);
    nudge(&watcher);
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued));

    watcher.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":"boss.agent-test"}));
    wait_for("the agent's stop", || mica.closed());
    mica.events.exited(Some(0));
    listing_until(&watcher, <[ScheduledPrompt]>::is_empty);
    assert!(sent(&mica, "line").is_empty());
}

#[test]
fn archiving_an_agent_drops_its_reminders() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "daily")]), &clock);
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);
    mica.events.exited(Some(0));
    watcher.until(|line| matches!(line, Outbound::SessionEnded { .. }));

    watcher.send(json!({"type":"archive-conversation","req":"a","location":"ms","conversation":"boss.agent-test"}));
    listing_until(&watcher, <[ScheduledPrompt]>::is_empty);
}

#[test]
fn a_renamed_agent_keeps_its_reminders_under_its_new_name() {
    let clock = Clock::new();
    let root = boss_root(&[reminder(&clock, "r1", "tidy")]);
    let rig = rig_over(root, &clock);
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    let ms = rig.root.path().join("ms");
    std::fs::rename(ms.join("boss.agent-test"), ms.join("chief.agent-test")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":BOSS,"name":"chief"});
    std::fs::write(ms.join("chief.agent-test/agent.json"), agent.to_string()).unwrap();
    mica.says(json!({"type":"conversation-changed","id":"chief.agent-test","stamp":BOSS}));
    let prompts = listing_until(&watcher, |prompts| {
        prompts.first().is_some_and(|p| p.name == "chief")
    });
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].stamp, BOSS);
}

#[test]
fn a_failed_import_keeps_the_old_store_and_leaves_no_import_file() {
    let clock = Clock::new();
    let root = boss_root(&[]);
    let config = root.path().join("ms/.microspace");
    let (created, due) = (in_hours(&clock, -1), in_hours(&clock, 1));
    let entry = json!({"id":"sp-1","stamp":BOSS,"name":"x","prompt":"p","schedule":{"every":"2h"},
        "created":created,"next_due":due});
    let old = json!({"version":1,"prompts":[entry]});
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("schedules.json"), old.to_string()).unwrap();
    // a harness stopped mid-migration left its import file
    std::fs::write(config.join("schedules.json.2026-01-01-100000+1100.import"), "[]").unwrap();
    let reminders = super::super::schedules::FakeReminders::default();
    reminders.fail(Some("the toolbox is too old"));
    let rig = Rig::built(
        root,
        |settings| settings.summary_interval = Duration::ZERO,
        None,
        Some(clock.as_pacing()),
        reminders,
    );

    // the migration runs at the start, before the hub answers a ping
    poke(&rig.client());
    assert_eq!(rig.reminders.calls().len(), 1, "{:?}", rig.reminders.calls());
    assert!(config.join("schedules.json").exists(), "tried again at the next start");
    assert!(!config.join("schedules.json.migrated").exists());
    let imports: Vec<String> = std::fs::read_dir(&config)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".import"))
        .collect();
    assert!(imports.is_empty(), "{imports:?}");
}

#[test]
fn a_reminder_overdue_at_launch_of_an_inactive_agent_is_skipped_once() {
    let clock = Clock::new();
    let mut late = reminder(&clock, "r1", "catch up");
    late["next_due"] = json!(in_hours(&clock, -3));
    let rig = rig_over(boss_root(&[late]), &clock);
    let watcher = rig.client();
    listing(&watcher);

    // once for its due time, however late: nothing more while the file says the same
    poke(&watcher);
    clock.advance(120);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.spawned(), 0, "no agent is started for a reminder");
    let calls = rig.reminders.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0[0], "skip", "{calls:?}");
}

#[test]
fn an_ended_agent_holding_reminders_is_not_archived_for_being_idle() {
    let clock = Clock::new();
    let root = boss_root(&[reminder(&clock, "r1", "weekly")]);
    package(root.path(), "idle.agent-test", IDLE, "idle", None, &[]);
    // both ended long over an hour ago
    for rel in ["boss.agent-test", "idle.agent-test"] {
        let meta = json!({"format":"mica-conversation-meta","version":2,
            "last-active":"2026-11-05T10:00:00+11:00","ended":{"at":"2026-11-05T12:00:00+11:00"}});
        let file = root.path().join("ms").join(rel).join("conversation/meta.json");
        std::fs::write(file, meta.to_string()).unwrap();
    }
    let rig = Rig::made(
        root,
        |settings| {
            settings.summary_interval = Duration::ZERO;
            settings.auto_archive = true;
            settings.archive_every = Duration::from_millis(200);
        },
        None,
        Some(clock.as_pacing()),
    );

    wait_for("the archive", || !rig.archiver.calls().is_empty());
    // more looks (the fake leaves the idle one in place)
    thread::sleep(Duration::from_millis(600));
    let ids: Vec<String> = rig.archiver.calls().into_iter().map(|(_, id, _)| id).collect();
    assert!(ids.iter().all(|id| id.contains("idle") || id.contains(IDLE)), "{ids:?}");
}

#[test]
fn an_agent_with_copies_is_read_once_and_warned_of_once() {
    let clock = Clock::new();
    let log = tempfile::tempdir().unwrap();
    let root = boss_root(&[reminder(&clock, "r1", "mine")]);
    let copy = [reminder(&clock, "r2", "the copy's")];
    package(root.path(), "boss-copy.agent-test", BOSS, "boss", None, &copy);
    let rig = made(root, &clock, Some(log.path().to_owned()));
    let watcher = rig.client();
    assert_eq!(listing(&watcher).1.len(), 1);

    // each scan reads the files again, and warns no more
    watcher.send(json!({"type":"rescan","req":"r","location":"ms"}));
    watcher.send(json!({"type":"conversations","req":"c","location":"ms"}));
    poke(&watcher);
    rig.shutdown();
    let warned: Vec<Value> = super::audit::entries(log.path())
        .into_iter()
        .filter(|entry| entry["what"] == "reminders")
        .collect();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert_eq!(warned[0]["ok"], false);
    let detail = warned[0]["detail"].as_str().unwrap();
    assert!(detail.contains("has copies"), "{detail}");
}

#[test]
fn an_unreadable_file_is_warned_of_once_until_it_reads_cleanly() {
    let clock = Clock::new();
    let log = tempfile::tempdir().unwrap();
    let root = boss_root(&[]);
    let package = root.path().join("ms/boss.agent-test");
    std::fs::write(package.join("reminders.json"), "{ not json").unwrap();
    let rig = made(root, &clock, Some(log.path().to_owned()));
    let watcher = rig.client();

    // each scan reads it again, and warns no more
    for req in ["r1", "r2"] {
        watcher.send(json!({"type":"rescan","req":req,"location":"ms"}));
    }
    poke(&watcher);
    // mended: listed at the next scan
    write_reminders(&package, &[reminder(&clock, "r1", "mended")]);
    watcher.send(json!({"type":"rescan","req":"r3","location":"ms"}));
    let prompts = listing_until(&watcher, |prompts| !prompts.is_empty());
    assert_eq!(prompts[0].id, "r1");

    rig.shutdown();
    let warned: Vec<Value> = super::audit::entries(log.path())
        .into_iter()
        .filter(|entry| entry["what"] == "reminders")
        .collect();
    assert_eq!(warned.len(), 1, "{warned:?}");
    let detail = warned[0]["detail"].as_str().unwrap();
    assert!(detail.contains("can't be read"), "{detail}");
}

#[test]
fn a_package_moved_in_brings_its_reminders_at_the_next_scan() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[]), &clock);
    let watcher = rig.client();
    poke(&watcher);

    let rules = [reminder(&clock, "r1", "welcome back")];
    package(rig.root.path(), "back.agent-test", BACK, "back", None, &rules);
    watcher.send(json!({"type":"rescan","req":"r","location":"ms"}));
    let prompts = listing_until(&watcher, |prompts| !prompts.is_empty());
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].stamp, BACK);

    clock.advance(3600 + 5);
    poke(&watcher);
    poke(&watcher);
    // its agent is inactive: the reminder is skipped, and no agent is started for it (140744)
    assert_eq!(rig.spawned(), 0, "no agent is started for a reminder");
    let calls = rig.reminders.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0[0], "skip", "{calls:?}");
    assert!(calls[0].0.join(" ").contains("back.agent-test"), "{calls:?}");
}

/// how many reminders' runs the fake was sent
fn runs(mica: &Fake) -> usize {
    sent(mica, "line")
        .iter()
        .filter(|line| line["origin"] == ORIGIN_SCHEDULE)
        .count()
}

/// 005252: a run waiting when its agent restarts goes on with the new session, once
#[test]
fn a_run_waiting_when_its_agent_restarts_goes_to_the_new_session() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "crack the whip")]), &clock);
    let (_, old) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    nudge(&watcher);
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued));
    assert_eq!(runs(&old), 0, "it waits for the turn to end");

    old.says(json!({"type":"restart-requested","mid_turn":false}));
    old.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    let new = rig.fake(1);
    new.says(json!({"type":"conversation-changed","id":"boss.agent-test","stamp":BOSS}));
    new.says(at_prompt());
    let run = wait_run(&new);
    assert_eq!(run["reminder"], "r1");
    assert!(run["text"].as_str().unwrap().contains("crack the whip"), "{run}");

    // once for its due time
    new.says(at_prompt());
    poke(&watcher);
    poke(&watcher);
    assert_eq!(runs(&new), 1);
    assert_eq!(rig.spawned(), 2);
}

/// 005252: a run waiting when its agent crashes is skipped, for the agent has no session (140744)
#[test]
fn a_run_lost_with_its_crashed_agent_is_skipped_not_started_again() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "crack the whip")]), &clock);
    let (_, old) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    nudge(&watcher);
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued));
    old.events.exited(Some(1));
    poke(&watcher);
    poke(&watcher);
    wait_for("the skip", || !rig.reminders.calls().is_empty());
    assert_eq!(rig.reminders.calls()[0].0[0], "skip");
    assert_eq!(rig.spawned(), 1, "no agent is started for the run");
}

/// 005252: a run sent whose turn never started (the file never moved it on) fires again, twice
/// its interval after it fired
#[test]
fn a_run_never_started_fires_again_after_twice_its_interval() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "crack the whip")]), &clock);
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    nudge(&watcher);
    wait_run(&mica);
    mica.says(at_prompt());

    // every 2h: not lost before 4h
    clock.advance(4 * 3600 - 60);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(runs(&mica), 1, "not yet lost");

    clock.advance(120);
    poke(&watcher);
    wait_for("the run again", || runs(&mica) == 2);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(runs(&mica), 2, "once, then the bound again");
}

/// 005252: a run still waiting on its live agent's queue is never fired twice, however long it
/// waits
#[test]
fn a_run_waiting_on_a_busy_agent_is_not_fired_twice() {
    let clock = Clock::new();
    let log = tempfile::tempdir().unwrap();
    let root = boss_root(&[reminder(&clock, "r1", "crack the whip")]);
    let rig = made(root, &clock, Some(log.path().to_owned()));
    let (_, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    nudge(&watcher);
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued));
    clock.advance(10 * 3600);
    poke(&watcher);
    poke(&watcher);
    mica.says(at_prompt());
    wait_run(&mica);
    mica.says(at_prompt());
    poke(&watcher);
    poke(&watcher);
    assert_eq!(runs(&mica), 1);

    rig.shutdown();
    assert_eq!(reminder_audit(&log), [("fired".to_owned(), "r1".to_owned())]);
}

/// a shell script in `dir` running `body`, made executable; its path
fn script(dir: &Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

#[test]
fn the_toolbox_is_given_its_time_then_killed() {
    use super::super::schedules::{ToolboxCommand, ToolboxRun};
    let dir = tempfile::tempdir().unwrap();
    let mut command = ToolboxCommand::running("reminders", Duration::from_secs(5));
    let args = ["cancel".to_owned(), "r1".to_owned()];

    // `$1` is `reminders`
    let answers = script(dir.path(), "answers", "echo \"cancelled $3\"");
    assert_eq!(command.run(&answers, &args), Ok("cancelled r1".to_owned()));
    let fails = script(dir.path(), "fails", "echo nope >&2; exit 3");
    assert_eq!(command.run(&fails, &args), Err("nope".to_owned()));
    // the shells migration's: `$1` is `shells`
    let says = script(dir.path(), "says", "echo \"$1 $2\"");
    let mut shells = ToolboxCommand::running("shells", Duration::from_secs(5));
    assert_eq!(shells.run(&says, &args), Ok("shells cancel".to_owned()));

    let hangs = script(dir.path(), "hangs", "exec sleep 30");
    let mut command = ToolboxCommand::running("reminders", Duration::from_millis(200));
    let started = std::time::Instant::now();
    let err = command.run(&hangs, &args).unwrap_err();
    assert!(err.contains("no answer"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

// ---- a call reminder's short-lived run (100857) ------------------------------------------------

/// a call reminder as an agent's file holds it: every two hours, due in an hour, its call a
/// `run-shell` given 30 seconds
fn call_reminder(clock: &Clock, id: &str) -> Value {
    let mut reminder = reminder(clock, id, "tell me what changed");
    reminder["call"] = json!({"tool":"run-shell","args":{"command":"git status --short"}});
    reminder["timeout"] = json!(30);
    reminder
}

/// `reminder` moved on, as the run's `reminders ran` leaves it: due two hours from now
fn moved_on(clock: &Clock, reminder: &Value) -> Value {
    let mut moved = reminder.clone();
    moved["next_due"] = json!(in_hours(clock, 2));
    moved["last_ran"] = json!(in_hours(clock, 0));
    moved
}

/// a run that printed `result` (microprotocol's `ReminderRun`) and exited 0
fn ended_with(result: Value) -> super::super::reminder_runs::RunEnded {
    super::super::reminder_runs::RunEnded {
        code: Some(0),
        killed: false,
        stdout: format!("{result}\n"),
        stderr: String::new(),
    }
}

/// the toolbox's calls of `verb` for reminder `id`
fn toolbox_calls(rig: &Rig, verb: &str, id: &str) -> Vec<Vec<String>> {
    rig.reminders
        .calls()
        .into_iter()
        .map(|(args, _)| args)
        .filter(|args| args.first().map(String::as_str) == Some(verb))
        .filter(|args| args.windows(2).any(|pair| pair[0] == "--id" && pair[1] == id))
        .collect()
}

#[test]
fn a_quiet_call_starts_no_session_and_is_listed_running_until_its_run_ends() {
    let clock = Clock::new();
    let log = tempfile::tempdir().unwrap();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = made(root, &clock, Some(log.path().to_owned()));
    let (_session, _boss) = boss(&rig);
    let watcher = rig.client();
    let (_, prompts) = listing(&watcher);
    let call = prompts[0].call.as_ref().expect("its call, listed");
    assert_eq!(call.tool, "run-shell");
    assert_eq!(prompts[0].timeout, Some(30));
    assert!(!prompts[0].running, "not due yet");

    clock.advance(3600 + 5);
    // the run's listing comes before the pong, so it stays to be read
    nudge(&watcher);
    let started = rig.runs.wait_started(1, WAIT);
    assert!(started[0].0.ends_with("boss.agent-test"), "{started:?}");
    // the run starts in the agent's microspace, which `reminder-run` needs
    assert_eq!(rig.runs.dirs(), [package.parent().unwrap().to_owned()]);
    assert_eq!(started[0].1, "r1");
    assert_eq!(
        started[0].2,
        Duration::from_secs(30) + super::super::reminder_runs::KILL_GRACE
    );
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.running));

    // the run marks it ran, and prints a quiet result
    write_reminders(&package, &[moved_on(&clock, &first)]);
    assert!(rig.runs.finish("r1", ended_with(json!({"exit":0,"stdout":"","stderr":""}))));
    let done = listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| !p.running));
    assert!(!done[0].queued, "{done:?}");
    assert_eq!(parse_time(&done[0].next_due), Some(clock.now() + 2 * 3600));
    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.spawned(), 1, "a quiet run starts no session");
    assert_eq!(rig.runs.started().len(), 1, "once per due time");

    rig.shutdown();
    assert_eq!(reminder_audit(&log), [("fired".to_owned(), "r1".to_owned())]);
}

#[test]
fn a_waking_call_queues_its_result_on_the_agents_session() {
    let clock = Clock::new();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_session, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(1, WAIT);
    assert_eq!(rig.spawned(), 1, "the run starts no session");
    write_reminders(&package, &[moved_on(&clock, &first)]);
    let result = json!({"exit":1,"stdout":" M src/a.rs","stderr":""});
    assert!(rig.runs.finish("r1", ended_with(result)));

    let line = wait_sent(&mica, "line", 1);
    assert_eq!(line["origin"], ORIGIN_SCHEDULE);
    assert!(line.get("reminder").is_none(), "no reminder id: it ran already: {line}");
    let text = line["text"].as_str().unwrap();
    assert!(text.contains("ran its call and needs you"), "{text}");
    assert!(text.contains("Result: exit code 1"), "{text}");
    assert!(text.contains("M src/a.rs"), "{text}");
    assert!(text.contains("tell me what changed"), "{text}");
}

#[test]
fn no_second_run_starts_while_one_goes() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_session, _boss) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(1, WAIT);
    // another due time passes while it goes (the file not moved on): no pile-up
    clock.advance(2 * 3600);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.runs.started().len(), 1);
    assert_eq!(rig.runs.going(), 1);
}

#[test]
fn a_run_that_dies_is_recorded_exit_minus_one_marked_ran_and_wakes_its_agent() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(1, WAIT);
    let died = super::super::reminder_runs::RunEnded {
        code: Some(101),
        killed: false,
        stdout: String::new(),
        stderr: "thread 'main' panicked".into(),
    };
    assert!(rig.runs.finish("r1", died));

    let line = wait_sent(&mica, "line", 1);
    let text = line["text"].as_str().unwrap();
    assert!(text.contains("Result: exit code -1"), "{text}");
    assert!(text.contains("panicked"), "{text}");
    assert!(text.contains("exited 101 with no result"), "{text}");
    let exits = toolbox_calls(&rig, "exit", "r1");
    assert_eq!(exits.len(), 1, "{:?}", rig.reminders.calls());
    assert!(exits[0].ends_with(&["--code".to_owned(), "-1".to_owned()]), "{exits:?}");
    // its file still holds the due time it fired at: marked ran
    assert_eq!(toolbox_calls(&rig, "ran", "r1").len(), 1, "{:?}", rig.reminders.calls());
}

#[test]
fn a_run_killed_at_its_limit_wakes_its_agent_with_the_timeout() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(1, WAIT);
    let killed = super::super::reminder_runs::RunEnded {
        code: None,
        killed: true,
        stdout: String::new(),
        stderr: String::new(),
    };
    assert!(rig.runs.finish("r1", killed));

    let text = wait_sent(&mica, "line", 1)["text"].as_str().unwrap().to_owned();
    assert!(text.contains("killed at its 30 s timeout"), "{text}");
    assert_eq!(toolbox_calls(&rig, "exit", "r1").len(), 1, "{:?}", rig.reminders.calls());
}

#[test]
fn a_run_that_cant_start_wakes_its_agent_and_is_not_tried_again_within_the_minute() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);
    rig.runs.fail(Some("fake-mica: no such file"));

    clock.advance(3600 + 5);
    poke(&watcher);
    let text = wait_sent(&mica, "line", 1)["text"].as_str().unwrap().to_owned();
    assert!(text.contains("couldn't start: fake-mica: no such file"), "{text}");
    assert_eq!(toolbox_calls(&rig, "exit", "r1").len(), 1, "{:?}", rig.reminders.calls());
    assert_eq!(toolbox_calls(&rig, "ran", "r1").len(), 1, "{:?}", rig.reminders.calls());

    // the fake toolbox moved nothing on: still not again within the minute
    mica.says(at_prompt());
    clock.advance(30);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(sent(&mica, "line").len(), 1);
}

#[test]
fn a_run_that_needs_a_session_fires_as_a_plain_reminder_and_never_twice_past_lost_after() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(1, WAIT);
    // a gate asked: nothing ran, and the file is as it was
    assert!(rig.runs.finish("r1", ended_with(json!({"exit":0,"needs_session":true}))));
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued && !p.running));
    // 050654: the session marks it ran, never the harness
    assert!(toolbox_calls(&rig, "ran", "r1").is_empty(), "{:?}", rig.reminders.calls());

    // its line waits longer than lost_after (four hours) for the turn to end: no second run
    clock.advance(5 * 3600);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.runs.started().len(), 1);

    mica.says(at_prompt());
    let run = wait_run(&mica);
    assert_eq!(run["reminder"], "r1", "the session runs the call: {run}");
    poke(&watcher);
    poke(&watcher);
    assert_eq!(sent(&mica, "line").len(), 1);
    assert_eq!(rig.runs.started().len(), 1);
}

#[test]
fn a_stopped_agent_gets_no_run() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let watcher = rig.client();
    listing(&watcher);
    watcher.send(json!({"type":"stop-after-turn","agent":"ms/boss"}));
    poke(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    poke(&watcher);
    clock.advance(61);
    poke(&watcher);
    poke(&watcher);
    assert!(rig.runs.started().is_empty(), "{:?}", rig.runs.started());
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn the_harness_stopping_kills_the_runs_still_going() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_session, _boss) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(1, WAIT);
    let runs = rig.runs.clone();
    rig.shutdown();
    assert_eq!(runs.0.lock().unwrap().stopped, 1);
    assert_eq!(runs.going(), 0);
}

#[test]
fn an_old_store_that_cannot_be_read_is_left_for_the_next_start() {
    let clock = Clock::new();
    let root = boss_root(&[]);
    let config = root.path().join("ms/.microspace");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("schedules.json"), "{ not json").unwrap();
    let rig = rig_over(root, &clock);

    poke(&rig.client());
    assert!(rig.reminders.calls().is_empty());
    assert!(config.join("schedules.json").exists());
    assert!(!config.join("schedules.json.migrated").exists());
}

#[test]
fn an_import_file_that_cannot_be_written_keeps_the_old_store() {
    let clock = Clock::new();
    let root = boss_root(&[]);
    let config = root.path().join("ms/.microspace");
    let (created, due) = (in_hours(&clock, -1), in_hours(&clock, 1));
    let entry = json!({"id":"sp-1","stamp":BOSS,"name":"x","prompt":"p","schedule":{"every":"2h"},
        "created":created,"next_due":due});
    let old = json!({"version":1,"prompts":[entry]});
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("schedules.json"), old.to_string()).unwrap();
    // a folder where the import file goes: it can be neither swept nor written
    std::fs::create_dir(config.join(format!("schedules.json.{BOSS}.import"))).unwrap();
    let rig = rig_over(root, &clock);

    poke(&rig.client());
    assert!(rig.reminders.calls().is_empty());
    assert!(config.join("schedules.json").exists());
    assert!(!config.join("schedules.json.migrated").exists());
}

// ---- a cancelled reminder never fires; a call whose run moved nothing waits (143437) ------------

#[test]
fn a_call_whose_run_moved_nothing_on_is_not_started_again_within_its_interval() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_session, _boss) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    nudge(&watcher);
    rig.runs.wait_started(1, WAIT);
    // the run ends quiet, but the file's next_due never moved
    assert!(rig.runs.finish("r1", ended_with(json!({"exit":0,"stdout":"","stderr":""}))));
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| !p.running));
    for _ in 0..3 {
        clock.advance(10);
        poke(&watcher);
    }
    assert_eq!(rig.runs.started().len(), 1, "not again within the interval");
}

#[test]
fn a_call_whose_run_moved_nothing_on_says_so_in_the_log() {
    // 054520: the hold was silent, so the cause of a stuck reminder could not be told from the logs
    crate::hub::schedules::UNMOVED.lock().unwrap().clear();
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_session, _boss) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    nudge(&watcher);
    rig.runs.wait_started(1, WAIT);
    assert!(rig.runs.finish("r1", ended_with(json!({"exit":0,"stdout":"","stderr":""}))));
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| !p.running));
    wait_for("the hold's note", || !crate::hub::schedules::UNMOVED.lock().unwrap().is_empty());
    let notes = crate::hub::schedules::UNMOVED.lock().unwrap().clone();
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert!(notes[0].contains("reminder r1 of "), "{notes:#?}");
    assert!(notes[0].contains("its call's run ended (exit 0) with its next_due unmoved at "), "{notes:#?}");
    assert!(notes[0].contains(" s; the run's own log says"), "{notes:#?}");
}

#[test]
fn a_call_whose_run_moved_nothing_on_is_marked_ran_by_the_harness() {
    // 050654: miha's reminder-run never marked it ran, so it fired again and again
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    rig.reminders.ran_moves();
    let (_session, _boss) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    nudge(&watcher);
    rig.runs.wait_started(1, WAIT);
    assert!(rig.runs.finish("r1", ended_with(json!({"exit":0,"stdout":"","stderr":""}))));
    wait_for("the harness's ran", || toolbox_calls(&rig, "ran", "r1").len() == 1);

    clock.advance(3 * 3600);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.runs.started().len(), 1, "due once: marked ran, so not again");
    assert_eq!(toolbox_calls(&rig, "ran", "r1").len(), 1);
}

#[test]
fn a_call_whose_due_time_cannot_move_is_turned_off_after_five_runs_and_its_agent_told_once() {
    // 050654: the fake toolbox's `ran` changes nothing, as when the marking fails
    crate::hub::schedules::UNMOVED.lock().unwrap().clear();
    let clock = Clock::new();
    let root = boss_root(&[call_reminder(&clock, "r1")]);
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_session, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    for run in 1..=5 {
        nudge(&watcher);
        rig.runs.wait_started(run, WAIT);
        assert!(rig.runs.finish("r1", ended_with(json!({"exit":0,"stdout":"","stderr":""}))));
        // the hold's note comes after the hold is set on the clock
        wait_for("the hold's note", || crate::hub::schedules::UNMOVED.lock().unwrap().len() >= run);
        // past the hold (the interval, two hours)
        clock.advance(2 * 3600 + 5);
    }
    wait_for("the off switch", || !toolbox_calls(&rig, "enable", "r1").is_empty());
    let off = toolbox_calls(&rig, "enable", "r1");
    assert_eq!(off.len(), 1, "{off:?}");
    assert!(off[0].contains(&"--off".to_owned()), "{off:?}");
    let text = std::fs::read_to_string(package.join("reminders.json")).unwrap();
    assert!(text.contains("\"enabled\":false"), "{text}");

    let told = wait_sent(&mica, "line", 1)["text"].as_str().unwrap().to_owned();
    assert!(told.contains("reminder r1 was turned off"), "{told}");

    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.runs.started().len(), 5, "no sixth run");
    assert_eq!(sent(&mica, "line").len(), 1, "told once");
}

#[test]
fn a_reminder_cancelled_in_its_file_is_not_fired_when_it_comes_due() {
    let clock = Clock::new();
    let root = boss_root(&[call_reminder(&clock, "r1")]);
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let watcher = rig.client();
    listing(&watcher);

    // cancelled in the agent's own file, with no word to the harness
    write_reminders(&package, &[]);
    clock.advance(3600 + 5);
    poke(&watcher);
    poke(&watcher);
    assert!(rig.runs.started().is_empty(), "{:?}", rig.runs.started());
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn runs_missed_over_several_intervals_collapse_into_one_start() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[call_reminder(&clock, "r1")]), &clock);
    let (_session, _boss) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    // five intervals (two hours each) past its due time
    clock.advance(3600 + 5 * 2 * 3600);
    nudge(&watcher);
    rig.runs.wait_started(1, WAIT);
    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.runs.started().len(), 1, "one firing, never a burst");
}

#[test]
fn a_waking_call_whose_agent_has_gone_is_dropped_and_audited_skipped() {
    let clock = Clock::new();
    let log = tempfile::tempdir().unwrap();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = made(root, &clock, Some(log.path().to_owned()));
    let (_, old) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(1, WAIT);
    // the agent ends while the check runs; the check then asks to wake it
    old.events.exited(Some(0));
    poke(&watcher);
    write_reminders(&package, &[moved_on(&clock, &first)]);
    let result = json!({"exit":1,"stdout":" M src/a.rs","stderr":""});
    assert!(rig.runs.finish("r1", ended_with(result)));
    poke(&watcher);
    poke(&watcher);
    assert_eq!(rig.spawned(), 1, "no agent is started for the wake");

    rig.shutdown();
    let audit = reminder_audit(&log);
    assert!(audit.contains(&("skipped".to_owned(), "r1".to_owned())), "{audit:?}");
}

/// 140744: an agent put to sleep keeps its session, so a reminder due then fires on it, with no
/// second agent started and nothing skipped
#[test]
fn a_due_reminder_of_an_asleep_agent_fires_on_its_session() {
    let clock = Clock::new();
    let rig = rig_over(boss_root(&[reminder(&clock, "r1", "look at the build")]), &clock);
    let (session, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);

    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(at_prompt());
    watcher.send(json!({"type":"pause","req":"p","session":session}));
    wait_for("the blank Enter", || !mica.received().is_empty());
    mica.says(json!({"type":"title","activity":"away"}));
    mica.says(at_prompt());
    poke(&watcher);

    clock.advance(3600 + 5);
    poke(&watcher);
    let run = wait_run(&mica);
    assert_eq!(run["reminder"], "r1");
    assert_eq!(rig.spawned(), 1, "its own session, no other started");
    assert!(rig.reminders.calls().is_empty(), "nothing skipped");
}

/// 140744: an agent the resume queue means to start has no session yet, but its due reminder is
/// neither skipped nor lost: it waits, and fires on the session once the queue starts it
#[test]
fn a_due_reminder_waits_for_an_agent_the_resume_queue_will_start() {
    let clock = Clock::new();
    let root = boss_root(&[reminder(&clock, "r1", "look at the build")]);
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    macroharness_sessions::viewer::Remembered {
        agents: vec![microprotocol::resume::RememberedAgent {
            microspace: "ms".into(),
            stamp: BOSS.into(),
            state: microprotocol::agents::AgentState::Working,
            changed: Some(microprotocol_util::clock::LocalTime::at(SystemTime::now()).ymd_hms_offset()),
            ..Default::default()
        }],
        ..Default::default()
    }
    .save(root.path())
    .unwrap();
    let rig = Rig::made(
        root,
        |settings| {
            settings.summary_interval = Duration::ZERO;
            settings.state_dir = settings.root.join("state");
            settings.resume = macroharness_spaces::config::Resume::Ask;
        },
        None,
        Some(clock.as_pacing()),
    );
    let human = rig.client();
    listing(&human);
    human.send(json!({"type":"start","req":"r","kind":"resume","location":"."}));
    let (Outbound::Started { session, .. } | Outbound::Attached { session, .. }) = human.next()
    else {
        panic!("the resume session did not start")
    };

    clock.advance(3600 + 5);
    poke(&human);
    poke(&human);
    assert_eq!(rig.spawned(), 0, "the queue is held");
    assert!(rig.reminders.calls().is_empty(), "not skipped: the queue will start it");

    human.send(json!({"type":"input","session":session,"payload":{"type":"resume-go"}}));
    wait_for("the start", || rig.spawned() == 1);
    let mica = rig.fake(0);
    mica.says(json!({"type":"conversation-changed","id":"boss.agent-test","stamp":BOSS}));
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(at_prompt());
    // the hub has taken those, then its retry, a minute on
    poke(&human);
    thread::sleep(Duration::from_millis(300));
    clock.advance(61);
    poke(&human);
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(at_prompt());
    let run = wait_run(&mica);
    assert_eq!(run["reminder"], "r1");
    assert!(rig.reminders.calls().is_empty(), "never skipped");
}

/// a rig whose Mac-awake assertion `awake` counts, the clock the test's
fn awake_rig(root: tempfile::TempDir, clock: &Clock, awake: &super::keepawake::FakeAwake) -> Rig {
    Rig::made(
        root,
        |settings| {
            settings.summary_interval = Duration::ZERO;
            settings.keep_awake = true;
        },
        Some(Box::new(awake.clone())),
        Some(clock.as_pacing()),
    )
}

#[test]
fn an_idle_agents_reminder_due_within_ten_minutes_keeps_the_mac_awake_and_a_far_one_does_not() {
    let clock = Clock::new();
    let awake = super::keepawake::FakeAwake::default();
    let mut near = reminder(&clock, "r1", "soon");
    near["next_due"] = json!(format_in(clock.now() + 300, &Local));
    let rig = awake_rig(boss_root(&[near]), &clock, &awake);
    let (_, _mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);
    wait_for("the assertion taken for the near reminder", || awake.holds() == 1);
    rig.shutdown();

    let far_clock = Clock::new();
    let quiet = super::keepawake::FakeAwake::default();
    let rig = awake_rig(boss_root(&[reminder(&far_clock, "r2", "later")]), &far_clock, &quiet);
    let (_, mica) = boss(&rig);
    // its turn is over: idle, so only a near reminder could hold
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(at_prompt());
    let watcher = rig.client();
    listing(&watcher);
    thread::sleep(Duration::from_millis(800));
    assert_eq!(quiet.holds(), quiet.releases(), "an hour away holds nothing once its turn is over");
    rig.shutdown();
}

#[test]
fn a_reminder_of_an_inactive_agent_does_not_keep_the_mac_awake() {
    let clock = Clock::new();
    let awake = super::keepawake::FakeAwake::default();
    let mut near = reminder(&clock, "r1", "soon");
    near["next_due"] = json!(format_in(clock.now() + 300, &Local));
    // the agent's package is there but no session runs it
    let rig = awake_rig(boss_root(&[near]), &clock, &awake);
    let watcher = rig.client();
    listing(&watcher);
    thread::sleep(Duration::from_millis(800));
    assert_eq!(awake.holds(), 0);
    rig.shutdown();
}

/// 115019: the wall clock jumps 15 minutes between two passes with no real time gone (the Mac
/// slept): one log line names the gap and the reminder, which fires once, not twice
#[test]
fn a_wall_clock_jump_logs_the_wake_gap_once_and_the_due_reminder_fires_once() {
    let clock = Clock::new();
    let mut soon = reminder(&clock, "r1", "look at the build");
    soon["next_due"] = json!(format_in(clock.now() + 600, &Local));
    let log = tempfile::tempdir().unwrap();
    let rig = made(boss_root(&[soon]), &clock, Some(log.path().to_owned()));
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);
    // a pass before the jump, so the hub has a clock reading to compare
    poke(&watcher);
    thread::sleep(Duration::from_millis(300));
    poke(&watcher);
    assert!(sent(&mica, "line").iter().all(|line| line["origin"] != ORIGIN_SCHEDULE));

    clock.advance(900);
    poke(&watcher);
    let run = wait_run(&mica);
    assert_eq!(run["reminder"], "r1");
    poke(&watcher);
    poke(&watcher);
    let said = |text: &str| rig.log.lock().unwrap().iter().filter(|line| line.contains(text)).count();
    assert_eq!(said("host was suspended for about"), 1, "the gap is said once");
    assert_eq!(said(" r1; it fires once now"), 1, "and names the reminder");
    let runs = sent(&mica, "line").iter().filter(|line| line["origin"] == ORIGIN_SCHEDULE).count();
    assert_eq!(runs, 1, "the reminder fires once");
    rig.shutdown();
    // its audit entry says how late it fired (900 s on, 600 s due) and that the host was suspended
    let entries = super::audit::of_kind(&super::audit::entries(log.path()), KIND_REMINDER);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["event"], "fired");
    assert_eq!(entries[0]["late_secs"], 300);
    assert_eq!(entries[0]["host_suspended"], true);
}

/// 093950: the suspend flag is one pass's: a reminder fired in the next pass, with no gap,
/// carries no `host_suspended`
#[test]
fn the_suspend_flag_ends_with_its_pass() {
    let clock = Clock::new();
    let mut first = reminder(&clock, "r1", "look at the build");
    first["next_due"] = json!(format_in(clock.now() + 600, &Local));
    let mut second = reminder(&clock, "r2", "look at the tests");
    second["next_due"] = json!(format_in(clock.now() + 910, &Local));
    let log = tempfile::tempdir().unwrap();
    let rig = made(boss_root(&[first, second]), &clock, Some(log.path().to_owned()));
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);
    // a pass before the jump, so the hub has a clock reading to compare
    poke(&watcher);
    thread::sleep(Duration::from_millis(300));
    poke(&watcher);

    // the jump: r1 fires in a pass that found a suspend
    clock.advance(900);
    poke(&watcher);
    wait_run(&mica);
    // a short step, under the gap's threshold: r2 fires in a pass with none
    clock.advance(10);
    poke(&watcher);
    poke(&watcher);
    poke(&watcher);
    rig.shutdown();
    let entries = super::audit::of_kind(&super::audit::entries(log.path()), KIND_REMINDER);
    assert_eq!(entries.len(), 2, "{entries:?}");
    let of = |id: &str| entries.iter().find(|entry| entry["id"] == id).unwrap();
    assert_eq!(of("r1")["host_suspended"], true);
    assert!(of("r2").get("host_suspended").is_none(), "{entries:?}");
}

/// 093950: a reminder fired on time says `late_secs` 0 and no `host_suspended`
#[test]
fn a_reminder_fired_on_time_audits_no_lateness_and_no_suspend() {
    let clock = Clock::new();
    let mut soon = reminder(&clock, "r1", "look at the build");
    soon["next_due"] = json!(format_in(clock.now() + 10, &Local));
    let log = tempfile::tempdir().unwrap();
    let rig = made(boss_root(&[soon]), &clock, Some(log.path().to_owned()));
    let (_, mica) = boss(&rig);
    let watcher = rig.client();
    listing(&watcher);
    // a step under the wake gap's threshold
    clock.advance(10);
    poke(&watcher);
    wait_run(&mica);
    rig.shutdown();
    let entries = super::audit::of_kind(&super::audit::entries(log.path()), KIND_REMINDER);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["late_secs"], 0);
    assert!(entries[0].get("host_suspended").is_none(), "{entries:?}");
}

// ---- a call reminder's new result replaces its older waiting one (000327) ----------------------

/// the `n`th run of call reminder `first` (from 1) starts when due and ends with `stdout`; the
/// file moves on, as `reminders ran` leaves it
fn call_runs_and_ends(
    rig: &Rig,
    watcher: &Watcher,
    clock: &Clock,
    package: &Path,
    first: &Value,
    n: usize,
    stdout: &str,
) {
    clock.advance(if n == 1 { 3600 + 5 } else { 2 * 3600 + 5 });
    poke(watcher);
    rig.runs.wait_started(n, WAIT);
    write_reminders(package, &[moved_on(clock, first)]);
    let result = json!({"exit":1,"stdout":stdout,"stderr":""});
    assert!(rig.runs.finish("r1", ended_with(result)));
}

/// the bug's own case: a held agent (here, one mid-turn) gets many results, then one wake with
/// the newest
#[test]
fn a_held_agent_gets_one_wake_with_the_newest_call_result() {
    let clock = Clock::new();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_session, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);

    for (n, stdout) in [(1, "first-output"), (2, "second-output"), (3, "third-output")] {
        call_runs_and_ends(&rig, &watcher, &clock, &package, &first, n, stdout);
        poke(&watcher);
    }
    assert_eq!(runs(&mica), 0, "nothing goes while the agent is held");

    mica.says(at_prompt());
    let line = wait_sent(&mica, "line", 1);
    let text = line["text"].as_str().unwrap();
    assert!(text.contains("third-output"), "{text}");
    assert!(!text.contains("first-output") && !text.contains("second-output"), "{text}");
    mica.says(at_prompt());
    poke(&watcher);
    poke(&watcher);
    assert_eq!(runs(&mica), 1, "one wake, not one per result");
}

#[test]
fn a_restart_carries_the_one_waiting_call_result_with_no_reminder_on_its_line() {
    let clock = Clock::new();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_, old) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);
    call_runs_and_ends(&rig, &watcher, &clock, &package, &first, 1, "first-output");
    call_runs_and_ends(&rig, &watcher, &clock, &package, &first, 2, "second-output");
    poke(&watcher);

    old.says(json!({"type":"restart-requested","mid_turn":false}));
    old.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    let new = rig.fake(1);
    new.says(json!({"type":"conversation-changed","id":"boss.agent-test","stamp":BOSS}));
    new.says(at_prompt());
    let line = wait_sent(&new, "line", 1);
    assert_eq!(line["origin"], ORIGIN_SCHEDULE);
    assert!(line.get("reminder").is_none(), "no reminder id: {line}");
    let text = line["text"].as_str().unwrap();
    assert!(text.contains("second-output") && !text.contains("first-output"), "{text}");
    new.says(at_prompt());
    poke(&watcher);
    assert_eq!(runs(&new), 1);
}

#[test]
fn a_cancelled_call_reminders_waiting_result_is_withdrawn() {
    let clock = Clock::new();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_session, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);
    call_runs_and_ends(&rig, &watcher, &clock, &package, &first, 1, "first-output");
    poke(&watcher);

    watcher.send(json!({"type":"reminder-cancel","microspace":"ms","stamp":BOSS,"id":"r1"}));
    listing(&watcher);
    mica.says(at_prompt());
    poke(&watcher);
    poke(&watcher);
    assert_eq!(runs(&mica), 0, "the cancelled reminder's result was taken back");
}

/// a one-off call reminder leaves the listing when it runs (`reminders ran` deletes it): its
/// waiting result is still delivered
#[test]
fn a_one_off_call_reminders_waiting_result_survives_its_leaving_the_listing() {
    let clock = Clock::new();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_session, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);
    clock.advance(3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(1, WAIT);
    // `reminders ran` deleted it before the run's end is handled
    write_reminders(&package, &[]);
    let result = json!({"exit":1,"stdout":"first-output","stderr":""});
    assert!(rig.runs.finish("r1", ended_with(result)));
    poke(&watcher);
    poke(&watcher);

    mica.says(at_prompt());
    let line = wait_sent(&mica, "line", 1);
    assert!(line["text"].as_str().unwrap().contains("first-output"), "{line}");
}

#[test]
fn a_session_ending_with_a_call_result_waiting_fires_nothing_again() {
    let clock = Clock::new();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_session, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);
    call_runs_and_ends(&rig, &watcher, &clock, &package, &first, 1, "first-output");
    poke(&watcher);

    mica.events.exited(Some(1));
    poke(&watcher);
    poke(&watcher);
    assert!(toolbox_calls(&rig, "skip", "r1").is_empty(), "{:?}", rig.reminders.calls());
    assert_eq!(rig.runs.started().len(), 1, "its call is not run again");
    assert_eq!(rig.spawned(), 1);
}

/// design-review finding 2 (000327): a call result waiting does not hide the plain run a
/// needs-session fire queues
#[test]
fn a_needs_session_fire_with_a_call_result_waiting_still_queues_the_plain_run() {
    let clock = Clock::new();
    let first = call_reminder(&clock, "r1");
    let root = boss_root(std::slice::from_ref(&first));
    let package = root.path().join("ms/boss.agent-test");
    let rig = rig_over(root, &clock);
    let (_, mica) = boss_working(&rig);
    let watcher = rig.client();
    listing(&watcher);
    call_runs_and_ends(&rig, &watcher, &clock, &package, &first, 1, "first-output");
    poke(&watcher);

    // the next run asks for a session: nothing ran, the file is as it was
    clock.advance(2 * 3600 + 5);
    poke(&watcher);
    rig.runs.wait_started(2, WAIT);
    assert!(rig.runs.finish("r1", ended_with(json!({"exit":0,"needs_session":true}))));
    listing_until(&watcher, |prompts| prompts.first().is_some_and(|p| p.queued && !p.running));

    // the agent takes the result first, then the plain run with the reminder's id
    mica.says(at_prompt());
    let result = wait_sent(&mica, "line", 1);
    assert!(result.get("reminder").is_none(), "{result}");
    assert!(result["text"].as_str().unwrap().contains("first-output"), "{result}");
    mica.says(at_prompt());
    let plain = wait_sent(&mica, "line", 2);
    assert_eq!(plain["reminder"], "r1", "the plain run was queued: {plain}");
}
