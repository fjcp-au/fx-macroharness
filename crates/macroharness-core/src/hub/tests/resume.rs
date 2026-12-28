//! Resuming work after a relaunch through the hub (the suite's design repo's
//! `docs/resume-after-relaunch-design.md`; fx-microprotocol's
//! `docs/resume-queue.md`): the book of remembered agents, the queue built
//! from it at start, its pacing (against a fake gauge of the usage), the
//! `resume` session's snapshots and requests, the neutral line a cut-off
//! agent is given, and the shutdown that leaves the book alone.

use std::time::SystemTime;

use microprotocol::agents::AgentState;
use microprotocol::limits::LimitNotice;
use microprotocol::resume::RememberedAgent;
use microprotocol::ui_events::UsageLimits;
use microprotocol_util::clock::LocalTime;

use super::*;
use macroharness_sessions::viewer::Remembered;
use macroharness_spaces::config::Resume;

mod open;
mod shells;

const TABS: &str = "2026-11-05-100000+1100-tabs";
const NOTES: &str = "2026-11-06-100000+1100-notes";
const DOCS: &str = "2026-11-07-100000+1100-docs";

/// a conversation's stamp: the first part of its id
fn stamp(id: &str) -> &str {
    &id[..22]
}

/// what the pacing reads, as a test sets it
#[derive(Clone, Default)]
struct FakeGauge {
    usage: Arc<Mutex<Vec<UsageLimits>>>,
    /// the thermal pressure level (none: no reading)
    level: Arc<Mutex<Option<u8>>>,
}

impl Gauge for FakeGauge {
    fn usage(&self, _state_dir: &Path) -> Vec<UsageLimits> {
        self.usage.lock().unwrap().clone()
    }

    fn thermal_level(&self) -> Option<u8> {
        *self.level.lock().unwrap()
    }
}

impl FakeGauge {
    fn set_usage(&self, usage: Vec<UsageLimits>) {
        *self.usage.lock().unwrap() = usage;
    }

    fn set_level(&self, level: Option<u8>) {
        *self.level.lock().unwrap() = level;
    }
}

/// a usage report with one window at `share` (0 to 1)
fn limits(status: &str, share: f64, resets_at: Option<i64>) -> UsageLimits {
    serde_json::from_value(json!({
        "source": "claude-subscription",
        "observed_at": LocalTime::now().epoch,
        "status": status,
        "resets_at": resets_at,
        "windows": [{"name": "five_hour", "utilization": share, "status": status}],
    }))
    .unwrap()
}

/// the aware local time `secs` ago, as the book keeps it
fn ago(secs: u64) -> String {
    LocalTime::at(SystemTime::now() - Duration::from_secs(secs)).ymd_hms_offset()
}

/// a remembered agent of `ms`
fn book(id: &str, state: AgentState, changed: String) -> RememberedAgent {
    RememberedAgent {
        microspace: "ms".into(),
        stamp: stamp(id).into(),
        state,
        changed: Some(changed),
        ..Default::default()
    }
}

/// the `harness` `resume-queue` entries of the audit log in `log`, as
/// written so far
fn resume_queues(log: &Path) -> Vec<Value> {
    microprotocol_util::audit::segments(log)
        .unwrap_or_default()
        .iter()
        .flat_map(|path| {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .collect::<Vec<_>>()
        })
        .filter(|entry| entry["kind"] == "harness" && entry["event"] == "resume-queue")
        .collect()
}

/// the old run log is never written
fn no_run_log(rig: &Rig) {
    assert!(!rig.root.path().join("state/reports").exists());
    assert!(!rig
        .root
        .path()
        .join("ms/.microspace/test-state/reports")
        .exists());
}

/// a folder conversation of `ms` on disk
fn conversation(root: &Path, id: &str) {
    let dir = root.join("ms/.microspace/convos").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("meta.json"),
        json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-19T10:00:00+11:00"})
            .to_string(),
    )
    .unwrap();
}

/// a rig whose macrospace remembers `agents` from the last harness, with
/// their conversations on disk, and a gauge to set
fn resumed(
    agents: Vec<RememberedAgent>,
    ids: &[&str],
    tweak: impl FnOnce(&mut Settings),
) -> (Rig, FakeGauge) {
    let gauge = FakeGauge::default();
    let rig = resumed_by(&gauge, agents, ids, tweak);
    (rig, gauge)
}

/// the same, with a gauge already set (it is read as the hub starts)
fn resumed_by(
    gauge: &FakeGauge,
    agents: Vec<RememberedAgent>,
    ids: &[&str],
    tweak: impl FnOnce(&mut Settings),
) -> Rig {
    gauged_over(gauge, booked(agents, ids), tweak)
}

/// a macrospace root that remembers `agents`, with their conversations
fn booked(agents: Vec<RememberedAgent>, ids: &[&str]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    for id in ids {
        conversation(root.path(), id);
    }
    Remembered {
        agents,
        ..Remembered::default()
    }
    .save(root.path())
    .unwrap();
    root
}

/// a harness over `root`, with the gauge
fn gauged_over(
    gauge: &FakeGauge,
    root: tempfile::TempDir,
    tweak: impl FnOnce(&mut Settings),
) -> Rig {
    Rig::gauged(
        root,
        |settings| {
            // never the user's own state
            settings.state_dir = settings.root.join("state");
            tweak(settings);
        },
        Some(Box::new(gauge.clone())),
    )
}

/// the agents the book holds on disk
fn remembered(rig: &Rig) -> Vec<RememberedAgent> {
    Remembered::read(rig.root.path()).unwrap().agents
}

/// the book's entry for `id`, once it satisfies `ok`
fn book_has(rig: &Rig, id: &str, what: &str, ok: impl Fn(&RememberedAgent) -> bool) {
    wait_for(what, || {
        remembered(rig)
            .iter()
            .any(|entry| entry.stamp == stamp(id) && ok(entry))
    });
}

/// a client that has started the resume session; returns it and the session
fn watching(rig: &Rig) -> (Watcher, String) {
    let human = rig.client();
    human.send(json!({"type":"start","req":"r","kind":"resume","location":"."}));
    // one session per harness: a second start joins it
    let (Outbound::Started { session, .. } | Outbound::Attached { session, .. }) = human.next()
    else {
        panic!("the resume session did not start")
    };
    (human, session)
}

/// MICA announces its conversation: the start is up
fn announce(mica: &Fake, id: &str) {
    let short = id.get(23..).unwrap_or(&id[11..17]);
    mica.says(json!({"type":"conversation-changed","id":short,"stamp":stamp(id)}));
}

/// a turn that runs and ends
fn takes_a_turn(mica: &Fake) {
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
}

/// the next `resume-queue` snapshot that satisfies `ok`
fn queue_where(watcher: &Watcher, ok: impl Fn(&Value) -> bool) -> Value {
    loop {
        if let Outbound::Event { payload, .. } = watcher.line() {
            if payload["type"] == "resume-queue" && ok(&payload) {
                return payload;
            }
        }
    }
}

/// the next snapshot
fn queue(watcher: &Watcher) -> Value {
    queue_where(watcher, |_| true)
}

/// each entry's state, in the snapshot's order
fn states(snapshot: &Value) -> Vec<String> {
    snapshot["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["state"].as_str().unwrap().to_owned())
        .collect()
}

/// each entry's conversation stamp, in the snapshot's order
fn stamps(snapshot: &Value) -> Vec<String> {
    snapshot["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["stamp"].as_str().unwrap().to_owned())
        .collect()
}

fn request(human: &Watcher, session: &str, payload: Value) {
    human.send(json!({"type":"input","session":session,"payload":payload}));
}

fn go_to(id: &str) -> Value {
    json!({"type":"resume-go","microspace":"ms","stamp":stamp(id)})
}

/// the line a resumed agent was sent, past the harness's first one
fn sent_lines(fake: &Fake) -> Vec<Value> {
    fake.received()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn ask_holds_the_queue_until_resume_go() {
    let (rig, _gauge) = resumed(
        vec![
            book(TABS, AgentState::Working, ago(60)),
            book(NOTES, AgentState::Waiting, ago(30)),
        ],
        &[TABS, NOTES],
        |settings| settings.resume = Resume::Ask,
    );
    let (human, session) = watching(&rig);
    let held = queue(&human);
    assert_eq!(held["state"], "held");
    assert_eq!(held["reason"], "ask");
    // the latest active first
    assert_eq!(stamps(&held), [stamp(NOTES), stamp(TABS)]);
    assert_eq!(states(&held), ["held", "held"]);
    assert_eq!(held["entries"][0]["why"], "mid-turn");
    assert_eq!(held["entries"][0]["reason"], "ask");
    human.quiet();
    assert_eq!(rig.spawned(), 0);
    // a hold of the whole queue leaves the book as it was: still mid-turn
    let book = remembered(&rig);
    assert_eq!(book.len(), 2);
    assert!(
        book.iter().all(|entry| entry.state != AgentState::Idle),
        "{book:?}"
    );

    // a joiner gets the latest snapshot alone
    let (other, _) = watching(&rig);
    assert_eq!(queue(&other), held);

    request(&human, &session, json!({"type":"resume-go"}));
    let going = queue_where(&human, |q| states(q) == ["starting", "starting"]);
    assert_eq!(going["state"], "running");
    wait_for("both starts", || rig.spawned() == 2);
    assert_eq!(rig.fake(0).launch.args, [NOTES]);
    assert_eq!(rig.fake(1).launch.args, [TABS]);
}

#[test]
fn a_pause_keeps_the_entries_queued_until_go() {
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(60))],
        &[TABS],
        |settings| settings.resume = Resume::Ask,
    );
    let (human, session) = watching(&rig);
    assert_eq!(queue(&human)["state"], "held");
    request(&human, &session, json!({"type":"resume-pause"}));
    let paused = queue_where(&human, |q| q["state"] == "paused");
    assert_eq!(states(&paused), ["queued"]);
    human.quiet();
    assert_eq!(rig.spawned(), 0);
    request(&human, &session, json!({"type":"resume-go"}));
    queue_where(&human, |q| states(q) == ["starting"]);
    wait_for("the start", || rig.spawned() == 1);
}

#[test]
fn a_cut_off_agent_is_started_and_given_the_neutral_line_once() {
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(60))],
        &[TABS],
        |_| {},
    );
    wait_for("the start", || rig.spawned() == 1);
    let mica = rig.fake(0);
    assert_eq!(mica.launch.args, [TABS]);
    // the book counts the resume
    book_has(&rig, TABS, "the cut counted", |entry| entry.cuts == 1);
    assert!(
        mica.received().is_empty(),
        "nothing before its first prompt"
    );

    mica.says(prompt());
    wait_for("the line", || !mica.received().is_empty());
    let lines = sent_lines(&mica);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["type"], "line");
    assert_eq!(lines[0]["text"], "Carry on with what you were doing.");
    assert_eq!(lines[0]["origin"], "harness");

    // its turn runs and ends: the queue is done, and the cut forgotten
    takes_a_turn(&mica);
    book_has(&rig, TABS, "the cut forgotten", |entry| {
        entry.cuts == 0 && entry.state == AgentState::Idle
    });
    assert_eq!(sent_lines(&mica).len(), 1, "the line goes once");
    let (human, _) = watching(&rig);
    let done = queue(&human);
    assert_eq!(done["state"], "running");
    assert!(done["entries"].as_array().unwrap().is_empty());
}

#[test]
fn every_cut_agent_starts_at_once_with_the_pacer_off() {
    // 151620: under `off` (the default) the queue has no cap of its own
    let ids: Vec<String> = (10..15u64)
        .map(|n| format!("2026-11-{n}-100000+1100-cut{n}"))
        .collect();
    let names: Vec<&str> = ids.iter().map(String::as_str).collect();
    let cut = names
        .iter()
        .zip(1..)
        .map(|(id, age)| book(id, AgentState::Working, ago(age * 10)))
        .collect();
    let (rig, _gauge) = resumed(cut, &names, |_| {});
    let (human, _) = watching(&rig);
    let all = queue_where(&human, |q| states(q) == ["starting"; 5]);
    assert!(all["pace"].is_null(), "{all}");
    wait_for("five starts", || rig.spawned() == 5);
}

#[test]
fn under_off_a_window_past_the_reserve_holds_nothing_and_starts_them_all() {
    // the pacer would give 0 slots at 95%, but `off` (the default) holds
    // nothing, and the queue has no cap of its own (151620)
    let (rig, gauge) = resumed(
        vec![
            book(TABS, AgentState::Working, ago(30)),
            book(NOTES, AgentState::Working, ago(20)),
        ],
        &[TABS, NOTES],
        |settings| settings.resume = Resume::Ask,
    );
    gauge.set_usage(vec![limits("allowed_warning", 0.95, None)]);
    let (human, session) = watching(&rig);
    queue(&human);
    request(&human, &session, json!({"type":"resume-go"}));
    let all = queue_where(&human, |q| states(q) == ["starting", "starting"]);
    assert_eq!(all["state"], "running");
    assert!(all["pace"].is_null(), "{all}");
    wait_for("both start", || rig.spawned() == 2);
}

#[test]
fn while_the_pacer_holds_its_reserve_holds_the_queue() {
    // (a high window's one slot comes down a minute at a time, the
    // steadiness, so it is the pacer's own tests that show it)
    let finish = |settings: &mut Settings| {
        settings.resume = Resume::Ask;
        settings.pacing.policy = Some(microprotocol::pacing::Policy::Finish);
    };
    // 92%, past the reserve: 0 slots at once, held, and nothing starts
    let (rig, gauge) = resumed(vec![book(TABS, AgentState::Working, ago(30))], &[TABS], finish);
    gauge.set_usage(vec![limits("allowed_warning", 0.92, None)]);
    let (human, session) = watching(&rig);
    queue(&human);
    request(&human, &session, json!({"type":"resume-go"}));
    // the queue is held for the pacer; its entries stay queued, as the pacer
    // holds the whole queue, not each entry
    let held = queue_where(&human, |q| q["state"] == "held" && q["reason"] == "pacer");
    assert_eq!(states(&held), ["queued"]);
    assert!(held["entries"][0]["reason"].is_null(), "{held}");
    human.quiet();
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn a_rejected_window_holds_the_queue_and_a_targeted_go_starts_one() {
    // rejected, with its reset time
    let gauge = FakeGauge::default();
    let resets = LocalTime::now().epoch + 3600;
    gauge.set_usage(vec![limits("rejected", 1.0, Some(resets))]);
    let rig = resumed_by(
        &gauge,
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |_| {},
    );
    let (human, session) = watching(&rig);
    let held = queue(&human);
    assert_eq!(held["state"], "held");
    assert_eq!(held["reason"], "rejected");
    assert_eq!(held["resets_at"], resets);
    assert_eq!(states(&held), ["held"]);
    assert_eq!(held["entries"][0]["reason"], "rejected");
    // a bare go doesn't override a rejected window
    request(&human, &session, json!({"type":"resume-go"}));
    human.quiet();
    assert_eq!(rig.spawned(), 0);
    // the hold of the whole queue doesn't touch the book: still mid-turn
    book_has(&rig, TABS, "still mid-turn", |entry| {
        entry.state == AgentState::Working
    });

    // a targeted go starts it whatever the queue is held for, and leaves the
    // queue's state alone
    request(&human, &session, go_to(TABS));
    wait_for("the targeted start", || rig.spawned() == 1);
}

/// 104857: a full subscription window holds only the agents on the subscription
#[test]
fn a_rejected_subscription_figure_does_not_hold_agents_on_an_api_provider() {
    let gauge = FakeGauge::default();
    gauge.set_usage(vec![limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600))]);
    let api = RememberedAgent {
        provider: Some("deepseek".into()),
        usage_limits: Some(false),
        ..book(TABS, AgentState::Working, ago(30))
    };
    let rig = resumed_by(&gauge, vec![api], &[TABS], |_| {});
    let (human, _) = watching(&rig);
    // the only entry is on an API key: nothing holds the queue, and it starts
    wait_for("the API agent's start", || rig.spawned() == 1);
    let running = queue(&human);
    assert_ne!(running["reason"], "rejected", "{running}");
}

/// 104857: an agent with no `usage_limits` is on the subscription, and is held
#[test]
fn a_rejected_subscription_figure_still_holds_an_agent_that_says_nothing() {
    let gauge = FakeGauge::default();
    gauge.set_usage(vec![limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600))]);
    let rig = resumed_by(
        &gauge,
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |_| {},
    );
    let (human, _) = watching(&rig);
    assert_eq!(queue(&human)["reason"], "rejected");
    human.quiet();
    assert_eq!(rig.spawned(), 0);
}

/// 040119: a go with `all` starts every held entry, whatever it was held for
#[test]
fn a_go_all_starts_every_held_entry() {
    let _ = crate::hub::resuming::take_resume_notes();
    let gauge = FakeGauge::default();
    gauge.set_usage(vec![limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600))]);
    let rig = resumed_by(
        &gauge,
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |_| {},
    );
    let (human, session) = watching(&rig);
    assert_eq!(queue(&human)["reason"], "rejected");
    request(&human, &session, json!({"type":"resume-go","all":true}));
    wait_for("the go-all start", || rig.spawned() == 1);
    said("the released note", |seen| {
        seen.iter().any(|line| line.ends_with("released: the human's go"))
    });
}

/// a remembered agent that says what it runs on
fn on_provider(id: &str, provider: &str, spends: bool) -> RememberedAgent {
    RememberedAgent {
        provider: Some(provider.into()),
        usage_limits: Some(spends),
        ..book(id, AgentState::Working, ago(30))
    }
}

/// 104857: under a full window, the API entries start and the subscription ones
/// stay held; the queue still reads held (rejected), and each reason names the provider
#[test]
fn a_full_window_starts_the_api_entries_and_holds_the_subscription_ones() {
    let _ = crate::hub::resuming::take_resume_notes();
    let gauge = FakeGauge::default();
    gauge.set_usage(vec![limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600))]);
    let rig = resumed_by(
        &gauge,
        vec![
            on_provider(TABS, "deepseek", false),
            on_provider(NOTES, "claude-code", true),
        ],
        &[TABS, NOTES],
        |_| {},
    );
    let (human, _) = watching(&rig);
    wait_for("the API agent's start", || rig.spawned() == 1);
    assert_eq!(rig.fake(0).launch.args, [TABS]);
    let held = queue_where(&human, |q| q["state"] == "held" && q["reason"] == "rejected");
    assert!(states(&held).contains(&"held".to_owned()), "{held}");
    human.quiet();
    assert_eq!(rig.spawned(), 1);
    let notes = crate::hub::resuming::take_resume_notes();
    let window = |line: &&String| {
        line.starts_with("resume: queue held (rejected): ")
            && line.ends_with("2 queued, 1 on the subscription")
    };
    assert_eq!(notes.iter().filter(window).count(), 1, "{notes:#?}");
    assert!(
        notes.iter().any(|line| line.ends_with(
            "not started: the queue is held (rejected); \
             it runs on provider claude-code, which spends the subscription"
        )),
        "{notes:#?}"
    );
}

/// 104857: an API entry under a full window still waits for the heat
#[test]
fn an_api_entry_under_a_full_window_waits_while_the_mac_is_hot() {
    let _ = crate::hub::resuming::take_resume_notes();
    let gauge = FakeGauge::default();
    gauge.set_level(Some(2));
    gauge.set_usage(vec![limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600))]);
    let rig = resumed_by(
        &gauge,
        vec![
            on_provider(TABS, "deepseek", false),
            on_provider(NOTES, "claude-code", true),
        ],
        &[TABS, NOTES],
        |settings| settings.thermal = true,
    );
    let (human, _) = watching(&rig);
    queue(&human);
    human.quiet();
    assert_eq!(rig.spawned(), 0, "hot: nothing starts");
    wait_for("the heat line", || {
        crate::hub::resuming::take_resume_notes().iter().any(|line| {
            line.ends_with("not started: the Mac is hot (load); it runs on provider deepseek")
        })
    });
    gauge.set_level(Some(1));
    wait_for("the API agent's start once it cools", || rig.spawned() == 1);
    assert_eq!(rig.fake(0).launch.args, [TABS]);
}

/// 104857: an API entry under a full window still waits for a pacer slot
#[test]
fn an_api_entry_under_a_full_window_waits_for_a_pacer_slot() {
    let gauge = FakeGauge::default();
    let resets = LocalTime::now().epoch + 3600;
    // past the reserve: the pacer gives 0 slots
    gauge.set_usage(vec![limits("rejected", 0.99, Some(resets))]);
    let rig = resumed_by(
        &gauge,
        vec![
            on_provider(TABS, "deepseek", false),
            on_provider(NOTES, "claude-code", true),
        ],
        &[TABS, NOTES],
        |settings| settings.pacing.policy = Some(microprotocol::pacing::Policy::Finish),
    );
    let (human, _) = watching(&rig);
    queue(&human);
    human.quiet();
    assert_eq!(rig.spawned(), 0, "no slot: nothing starts");
    // the window lifts, slots are free: both go
    gauge.set_usage(vec![limits("allowed", 0.3, None)]);
    wait_for("both start in the slots", || rig.spawned() == 2);
}

/// 104857: a limited agent held for a subscription limit that moves to an API
/// provider is released, and tried
#[test]
fn a_limited_agent_that_moves_to_an_api_provider_is_released() {
    let _ = crate::hub::resuming::take_resume_notes();
    let (_rig, human, _session, mica) = limited_agent();
    mica.says(json!({"type":"provider-changed","name":"claude-code","usage_limits":true}));
    let resets = LocalTime::now().epoch + 3600;
    mica.says(json!({"type":"limit","limit":{"kind":"window","source":"claude-subscription",
        "window":"five_hour","resets_at":resets,"account":"default","since":"2026-11-26 14:07:54+11:00"}}));
    mica.says(prompt());
    let held = queue_where(&human, |q| states(q) == ["held"]);
    assert_eq!(held["entries"][0]["reason"], "rejected");
    mica.says(json!({"type":"provider-changed","name":"deepseek","usage_limits":false}));
    queue_where(&human, |q| states(q) == ["starting"]);
    said("the held and released notes", |seen| {
        let has = |text: &str| seen.iter().any(|line| line.contains(text));
        has("held: its limit was seen on provider claude-code")
            && has("released: it moved to provider deepseek")
    });
}

/// 104857: a session's provider reaches its book entry, and one that has not
/// told its provider leaves the old one
#[test]
fn a_sessions_provider_reaches_its_book_entry_and_is_kept_when_unsaid() {
    let (rig, _gauge) = resumed(
        vec![RememberedAgent {
            provider: Some("kept".into()),
            usage_limits: Some(true),
            ..book(NOTES, AgentState::Idle, ago(30))
        }],
        &[TABS, NOTES],
        |_| {},
    );
    let (_human, _) = watching(&rig);
    let a = rig.client();
    let (_, tabs) = rig.start(&a);
    announce(&tabs, TABS);
    tabs.says(json!({"type":"provider-changed","name":"deepseek","usage_limits":false}));
    tabs.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, TABS, "the provider in the book", |entry| {
        entry.provider.as_deref() == Some("deepseek") && entry.usage_limits == Some(false)
    });
    let b = rig.client();
    let (_, notes) = rig.start(&b);
    announce(&notes, NOTES);
    notes.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, NOTES, "the entry worked", |entry| entry.state == AgentState::Working);
    book_has(&rig, NOTES, "the old provider kept", |entry| {
        entry.provider.as_deref() == Some("kept") && entry.usage_limits == Some(true)
    });
}

/// 040119: a hold is in the log once with its reason, the entry it keeps back says so,
/// and the queue running again is said
#[test]
fn a_queue_hold_is_logged_once_with_its_reason() {
    let _ = crate::hub::resuming::take_resume_notes();
    let gauge = FakeGauge::default();
    let resets = LocalTime::now().epoch + 3600;
    gauge.set_usage(vec![limits("rejected", 1.0, Some(resets))]);
    let rig = resumed_by(
        &gauge,
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |_| {},
    );
    let (human, session) = watching(&rig);
    assert_eq!(queue(&human)["reason"], "rejected");
    // more pumps change nothing
    request(&human, &session, json!({"type":"resume-go"}));
    human.quiet();
    let notes = crate::hub::resuming::take_resume_notes();
    let held = |line: &&String| line.starts_with("resume: queue held (rejected): ");
    assert_eq!(notes.iter().filter(held).count(), 1, "{notes:#?}");
    assert!(
        notes.iter().any(|line| line.ends_with("1 queued, 1 on the subscription")),
        "{notes:#?}"
    );
    let kept = |line: &&String| {
        line.ends_with(
            "not started: the queue is held (rejected); \
             provider not recorded, so counted as on the subscription",
        )
    };
    assert_eq!(notes.iter().filter(kept).count(), 1, "{notes:#?}");
    // the window clears: the queue says it runs again
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    wait_for("the queue running", || {
        crate::hub::resuming::take_resume_notes()
            .iter()
            .any(|line| line.starts_with("resume: queue running again"))
    });
}

#[test]
fn a_hot_mac_holds_the_queue_for_load_until_it_cools() {
    // thermal pressure heavy as the harness starts
    let gauge = FakeGauge::default();
    gauge.set_level(Some(2));
    let rig = resumed_by(
        &gauge,
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |settings| settings.thermal = true,
    );
    let (human, session) = watching(&rig);
    let held = queue_where(&human, |q| q["state"] == "held");
    assert_eq!(held["reason"], "load");
    assert_eq!(states(&held), ["held"]);
    assert_eq!(held["entries"][0]["reason"], "load");
    // a bare go doesn't override the heat
    request(&human, &session, json!({"type":"resume-go"}));
    human.quiet();
    assert_eq!(rig.spawned(), 0);

    // trapping is hot too; moderate is not: the queue goes on
    gauge.set_level(Some(3));
    human.quiet();
    assert_eq!(rig.spawned(), 0);
    gauge.set_level(Some(1));
    wait_for("the start once it cools", || rig.spawned() == 1);
}

#[test]
fn no_heat_reading_holds_nothing() {
    let gauge = FakeGauge::default();
    let rig = resumed_by(
        &gauge,
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |settings| settings.thermal = true,
    );
    wait_for("the start", || rig.spawned() == 1);
}

#[test]
fn a_crash_loop_and_an_old_cut_are_held_and_a_target_starts_one() {
    let mut looping = book(TABS, AgentState::Working, ago(60));
    looping.cuts = 1;
    let (rig, _gauge) = resumed(
        vec![
            looping,
            book(NOTES, AgentState::Working, ago(2 * 86_400)),
            book(DOCS, AgentState::Working, ago(10)),
        ],
        &[TABS, NOTES, DOCS],
        |_| {},
    );
    let (human, session) = watching(&rig);
    let snapshot = queue_where(&human, |q| states(q).len() == 3);
    assert_eq!(stamps(&snapshot), [stamp(DOCS), stamp(TABS), stamp(NOTES)]);
    assert_eq!(states(&snapshot), ["starting", "held", "held"]);
    assert_eq!(snapshot["entries"][1]["reason"], "crash-loop");
    assert_eq!(snapshot["entries"][2]["reason"], "age");
    wait_for("the one start", || rig.spawned() == 1);
    assert_eq!(rig.fake(0).launch.args, [DOCS]);
    // the queue itself is running
    assert_eq!(snapshot["state"], "running");

    request(&human, &session, go_to(TABS));
    queue_where(&human, |q| states(q) == ["starting", "starting", "held"]);
    wait_for("the targeted start", || rig.spawned() == 2);
    assert_eq!(rig.fake(1).launch.args, [TABS]);
}

#[test]
fn skipped_entries_stay_listed_until_the_queue_is_done() {
    let log = tempfile::tempdir().unwrap();
    let dir = log.path().to_owned();
    let (rig, _gauge) = resumed(
        vec![
            book(TABS, AgentState::Working, ago(30)),
            book(NOTES, AgentState::Working, ago(20)),
            book(DOCS, AgentState::Working, ago(10)),
        ],
        &[TABS, NOTES, DOCS],
        move |settings| {
            settings.resume = Resume::Ask;
            settings.audit_dir = Some(dir);
        },
    );
    let (human, session) = watching(&rig);
    queue(&human);

    // an unknown conversation changes nothing
    request(
        &human,
        &session,
        json!({"type":"resume-skip","microspace":"ms","stamp":"2000-01-01-000000+0000"}),
    );
    human.quiet();

    request(
        &human,
        &session,
        json!({"type":"resume-skip","microspace":"ms","stamp":stamp(NOTES)}),
    );
    let one = queue_where(&human, |q| states(q).contains(&"skipped".to_owned()));
    assert_eq!(states(&one), ["held", "skipped", "held"]);
    // nothing to resume for it next time
    book_has(&rig, NOTES, "the skipped one idle", |entry| {
        entry.state == AgentState::Idle
    });

    request(&human, &session, json!({"type":"resume-skip","all":true}));
    let done = queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    assert_eq!(done["state"], "running");
    assert_eq!(rig.spawned(), 0);
    book_has(&rig, TABS, "all idle", |entry| {
        entry.state == AgentState::Idle
    });
    book_has(&rig, DOCS, "all idle", |entry| {
        entry.state == AgentState::Idle
    });

    // one audit entry says who was skipped; no run log line
    wait_for("the report", || resume_queues(log.path()).len() == 1);
    let queue = &resume_queues(log.path())[0];
    assert_eq!(queue["mode"], "ask");
    let skipped = queue["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 3);
    assert!(skipped.iter().all(|entry| entry["agent"]
        .as_str()
        .is_some_and(|agent| !agent.is_empty())));
    for list in ["resumed", "held", "failed"] {
        assert_eq!(queue[list], json!([]), "{list}");
    }
    no_run_log(&rig);
}

#[test]
fn standing_agents_start_idle_with_no_line_and_a_stopped_one_does_not_start() {
    let mut stopped = book(NOTES, AgentState::Idle, ago(3600));
    stopped.stopped = true;
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace")).unwrap();
    std::fs::write(
        root.path().join("ms/.microspace/config.toml"),
        "[agents]\nstanding = [\"notes\", \"tabs\"]\n",
    )
    .unwrap();
    for id in [TABS, NOTES] {
        conversation(root.path(), id);
    }
    Remembered {
        agents: vec![stopped],
        ..Remembered::default()
    }
    .save(root.path())
    .unwrap();
    let rig = Rig::gauged(
        root,
        |settings| settings.state_dir = settings.root.join("state"),
        Some(Box::new(FakeGauge::default())),
    );
    wait_for("the standing start", || rig.spawned() == 1);
    assert_eq!(rig.fake(0).launch.args, [TABS]);
    let mica = rig.fake(0);
    mica.says(prompt());
    let (human, _) = watching(&rig);
    let done = queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    assert_eq!(done["state"], "running");
    assert!(mica.received().is_empty(), "an idle one is given no line");
    assert_eq!(rig.spawned(), 1, "the stopped one stays stopped");
}

/// startup maha-1: a folder agent kept awake (`/stay-awake`) is queued as
/// standing, with no list naming it; a stopped one is not
#[test]
fn an_agent_kept_awake_starts_as_standing_and_a_stopped_one_does_not() {
    let mut stopped = book(NOTES, AgentState::Idle, ago(3600));
    stopped.stopped = true;
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    for id in [TABS, NOTES, DOCS] {
        conversation(root.path(), id);
    }
    // tabs and notes kept awake; docs not
    for id in [TABS, NOTES] {
        std::fs::write(
            root.path().join("ms/.microspace/convos").join(id).join("meta.json"),
            json!({"format":"mica-conversation-meta","version":2,
                   "last-active":"2026-11-19T10:00:00+11:00","stay-awake":true})
            .to_string(),
        )
        .unwrap();
    }
    Remembered {
        agents: vec![stopped],
        ..Remembered::default()
    }
    .save(root.path())
    .unwrap();
    let rig = Rig::gauged(
        root,
        |settings| settings.state_dir = settings.root.join("state"),
        Some(Box::new(FakeGauge::default())),
    );
    wait_for("the kept-awake start", || rig.spawned() == 1);
    assert_eq!(rig.fake(0).launch.args, [TABS]);
    let mica = rig.fake(0);
    mica.says(prompt());
    let (human, _) = watching(&rig);
    let done = queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    assert_eq!(done["state"], "running");
    assert_eq!(rig.spawned(), 1, "the stopped one, and docs, stay down");
}

/// 051116: the queue shows only itself: once done, it names none of the
/// agents it brought back (no `resumed`, which 013529 had added), so a
/// watcher that joins then sees "nothing to resume"
#[test]
fn the_done_queue_names_none_of_the_agents_it_brought_back() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    for id in [TABS, NOTES] {
        conversation(root.path(), id);
        std::fs::write(
            root.path().join("ms/.microspace/convos").join(id).join("meta.json"),
            json!({"format":"mica-conversation-meta","version":2,
                   "last-active":"2026-11-19T10:00:00+11:00","stay-awake":true})
            .to_string(),
        )
        .unwrap();
    }
    let rig = Rig::gauged(
        root,
        |settings| settings.state_dir = settings.root.join("state"),
        Some(Box::new(FakeGauge::default())),
    );
    wait_for("the kept-awake starts", || rig.spawned() == 2);
    rig.fake(0).says(prompt());
    rig.fake(1).says(prompt());
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    // the row's watcher joins once the queue is done
    let (row, _) = watching(&rig);
    let done = queue(&row);
    assert_eq!(done["entries"], json!([]), "{done}");
    assert_eq!(done.get("resumed"), None, "{done}");
    for id in [TABS, NOTES] {
        assert!(!done.to_string().contains(stamp(id)), "{id} is named in {done}");
    }
}

/// maha-13: an agent attached to a file, named as standing, starts as any
/// standing agent does
#[test]
fn a_standing_agent_attached_to_a_file_starts() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/docs")).unwrap();
    std::fs::write(
        root.path().join("ms/.microspace/config.toml"),
        "[agents]\nstanding = [\"notes\"]\n",
    )
    .unwrap();
    std::fs::write(root.path().join("ms/docs/notes.md"), "# Notes\n").unwrap();
    let package = root.path().join("ms/docs/notes.md.agent-test");
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":stamp(NOTES),"name":"notes","about":"notes.md"});
    std::fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let rig = Rig::gauged(
        root,
        |settings| settings.state_dir = settings.root.join("state"),
        Some(Box::new(FakeGauge::default())),
    );
    wait_for("the standing start", || rig.spawned() == 1);
    let args = rig.fake(0).launch.args.join(" ");
    assert!(args.contains("notes.md.agent-test"), "started on {args}");
}

/// 011503: a folder agent kept awake, whose package sits deep in a subfolder
/// of its microspace, starts like one at the root
#[test]
fn a_kept_awake_agent_in_a_subfolder_starts() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace")).unwrap();
    let package = root.path().join("ms/activities/trip/trip-helper.agent-test");
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":stamp(NOTES),"name":"trip-helper"});
    std::fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    std::fs::write(
        package.join("conversation/meta.json"),
        json!({"format":"mica-conversation-meta","version":2,
               "last-active":"2026-11-19T10:00:00+11:00","stay-awake":true})
        .to_string(),
    )
    .unwrap();
    Remembered {
        agents: vec![book(NOTES, AgentState::Idle, ago(3600))],
        ..Remembered::default()
    }
    .save(root.path())
    .unwrap();
    let rig = Rig::gauged(
        root,
        |settings| settings.state_dir = settings.root.join("state"),
        Some(Box::new(FakeGauge::default())),
    );
    wait_for("the kept-awake start", || rig.spawned() == 1);
    let args = rig.fake(0).launch.args.join(" ");
    assert!(args.contains("trip-helper.agent-test"), "started on {args}");
}

/// 011503: an entry too old to keep that is queued all the same (kept awake,
/// say) is not named on the log's line of the old ones not queued
#[test]
fn a_week_old_agent_that_is_queued_is_not_named_as_not_queued() {
    use crate::hub::resuming::forgotten_unlisted;
    let awake = book(TABS, AgentState::Idle, ago(8 * 86_400));
    let idle = book(NOTES, AgentState::Idle, ago(8 * 86_400));
    let kept = book(DOCS, AgentState::Idle, ago(60));
    let all = [awake, idle, kept.clone()];
    let old = forgotten_unlisted(&all, &[kept], |entry| entry.stamp == stamp(TABS));
    assert_eq!(old, [format!("ms/{}", stamp(NOTES))]);
}

/// 154835: the log names the entries too old to keep one agent a line, not
/// all of them on one long line
#[test]
fn the_week_old_entries_are_logged_one_agent_a_line() {
    use crate::hub::resuming::week_old_lines;
    let old = [format!("ms/{}", stamp(TABS)), format!("ms/{}", stamp(NOTES))];
    let lines = week_old_lines(&old);
    assert_eq!(lines.len(), 2, "{lines:?}");
    for (line, agent) in lines.iter().zip(&old) {
        assert_eq!(
            line,
            &format!("resume: not queued, unchanged for a week (or never dated) and no shells: {agent}")
        );
    }
    assert!(week_old_lines(&[]).is_empty());
}

/// 154835: an entry whose microspace folder is gone (one under a group the
/// macrospace no longer has: `_common/...`) can never resume: it leaves the
/// book at the start, recent and stopped or cut off as it may be, and the
/// entries of a microspace still there stay
#[test]
fn an_entry_whose_microspace_is_gone_leaves_the_book() {
    let mut stopped = book(NOTES, AgentState::Idle, ago(60));
    stopped.microspace = "_common/old-ms".into();
    stopped.stopped = true;
    let mut cut = book(DOCS, AgentState::Working, ago(60));
    cut.microspace = "microagent/old-ms".into();
    let mut here = book(TABS, AgentState::Idle, ago(60));
    here.stopped = true;
    let (rig, _gauge) = resumed(vec![stopped, cut, here], &[TABS], |_| {});
    let (human, _) = watching(&rig);
    queue(&human);
    wait_for("the gone entries forgotten", || {
        remembered(&rig).iter().all(|entry| entry.microspace == "ms")
    });
    let kept = remembered(&rig);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].stamp, stamp(TABS));
    assert!(kept[0].stopped);
    assert_eq!(rig.spawned(), 0);
}

/// 011503: every book entry resume skips says why in the harness's log
#[test]
fn a_skipped_agent_says_why() {
    use crate::hub::resuming::{skipped_why, IDLE_WHY};
    let idle = book(TABS, AgentState::Idle, ago(60));
    assert_eq!(skipped_why(&idle, false, false), IDLE_WHY);
    assert_eq!(IDLE_WHY, "idle, not standing or kept awake, and no shells");
    assert_eq!(skipped_why(&idle, true, false), "resume is off");
    assert_eq!(skipped_why(&idle, false, true), "stopped");
    let mut stopped = idle.clone();
    stopped.stopped = true;
    assert_eq!(skipped_why(&stopped, false, false), "stopped");
    let cut = book(TABS, AgentState::Working, ago(60));
    let lost = "cut off, but its microspace or package was not found";
    assert_eq!(skipped_why(&cut, false, false), lost);
    // idle, but with lines the human had queued: a cut too
    let mut queued = idle.clone();
    queued.queued = vec!["later".into()];
    assert_eq!(skipped_why(&queued, false, false), lost);
    let mut shells = idle.clone();
    shells.shells = vec![microprotocol::resume::RememberedShell {
        label: "watch".into(),
        cwd: "/w".into(),
        command: "cargo watch".into(),
    }];
    assert_eq!(
        skipped_why(&shells, false, false),
        "it held shells, but its microspace or package was not found"
    );
}

#[test]
fn off_resumes_nothing_and_forgets_the_cuts() {
    let log = tempfile::tempdir().unwrap();
    let dir = log.path().to_owned();
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        move |settings| {
            settings.resume = Resume::Off;
            settings.audit_dir = Some(dir);
        },
    );
    book_has(&rig, TABS, "no longer mid-turn", |entry| {
        entry.state == AgentState::Idle
    });
    let (human, _) = watching(&rig);
    assert!(queue(&human)["entries"].as_array().unwrap().is_empty());
    assert_eq!(rig.spawned(), 0);
    no_run_log(&rig);
    rig.shutdown();
    assert!(
        resume_queues(log.path()).is_empty(),
        "off looks for nothing"
    );
}

#[test]
fn nothing_to_resume_writes_an_entry_with_empty_lists() {
    let log = tempfile::tempdir().unwrap();
    let dir = log.path().to_owned();
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Idle, ago(30))],
        &[TABS],
        move |settings| settings.audit_dir = Some(dir),
    );
    let (human, _) = watching(&rig);
    assert!(queue(&human)["entries"].as_array().unwrap().is_empty());
    wait_for("the report", || resume_queues(log.path()).len() == 1);
    let queue = &resume_queues(log.path())[0];
    assert_eq!(queue["mode"], "auto");
    for list in ["resumed", "held", "skipped", "failed"] {
        assert_eq!(queue[list], json!([]), "{list}");
    }
    assert_eq!(rig.spawned(), 0);
    no_run_log(&rig);
}

#[test]
fn the_settled_queue_is_a_harness_entry_with_its_lists() {
    let log = tempfile::tempdir().unwrap();
    let dir = log.path().to_owned();
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Idle, ago(30))],
        &[TABS],
        move |settings| settings.audit_dir = Some(dir),
    );
    let (human, _) = watching(&rig);
    queue(&human);
    wait_for("the report", || resume_queues(log.path()).len() == 1);
    rig.shutdown();

    let harness: Vec<Value> = microprotocol_util::audit::segments(log.path())
        .unwrap()
        .iter()
        .flat_map(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        // a chore (the log's own trim at start) is no part of this
        .filter(|entry| entry["kind"] == "harness" && entry["event"] != "chore")
        .collect();
    let events: Vec<&Value> = harness.iter().map(|entry| &entry["event"]).collect();
    assert_eq!(events, [&json!("started"), &json!("resume-queue")]);
    let queue = &harness[1];
    assert_eq!(queue["mode"], "auto");
    for list in ["resumed", "held", "skipped", "failed"] {
        assert_eq!(queue[list], json!([]), "{list}");
    }
    assert_eq!(queue.get("agent"), None);
    assert!(microprotocol_util::audit::is_notable(queue));
}

#[test]
fn humans_queued_lines_go_first_as_his_then_the_carry_on() {
    let mut cut = book(TABS, AgentState::Working, ago(60));
    cut.queued = vec!["one".into(), "two".into()];
    let (rig, _gauge) = resumed(vec![cut], &[TABS], |_| {});
    wait_for("the start", || rig.spawned() == 1);
    let mica = rig.fake(0);
    mica.says(prompt());
    wait_for("the queued lines", || !mica.received().is_empty());
    let lines = sent_lines(&mica);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["text"], "one\n\ntwo");
    assert!(lines[0].get("origin").is_none(), "The human's words: {lines:?}");
    takes_a_turn(&mica);
    wait_for("the carry-on", || sent_lines(&mica).len() == 2);
    let lines = sent_lines(&mica);
    assert_eq!(lines[1]["text"], "Carry on with what you were doing.");
    assert_eq!(lines[1]["origin"], "harness");
    // sent: the book forgets them
    book_has(&rig, TABS, "nothing queued", |entry| {
        entry.queued.is_empty()
    });
}

/// a file's conversation in `ms`, about `docs/a.md`
const FILE_AGENT: &str = "2026-11-13-100000+1100-notes";

/// a root that remembers `cut`, the agent of `docs/a.md`
fn file_booked(cut: RememberedAgent) -> tempfile::TempDir {
    let root = booked(vec![cut], &[]);
    let ms = root.path().join("ms");
    std::fs::create_dir_all(ms.join("docs")).unwrap();
    std::fs::write(ms.join("docs/a.md"), "# A\n").unwrap();
    let about = macroharness_spaces::files::linked(&ms, "docs/a.md");
    super::files::conversation(root.path(), FILE_AGENT, &about);
    root
}

#[test]
fn a_cut_agent_on_a_file_resumes_as_any_agent_with_humans_lines_then_the_carry_on() {
    let mut cut = book(FILE_AGENT, AgentState::Working, ago(60));
    cut.queued = vec!["one".into()];
    let gauge = FakeGauge::default();
    let rig = gauged_over(&gauge, file_booked(cut), |_| {});
    // a plain resume of its conversation: no view is opened
    wait_for("the agent", || rig.spawned() == 1);
    let mica = rig.fake(0);
    assert_eq!(mica.launch.args, [FILE_AGENT]);
    book_has(&rig, FILE_AGENT, "the cut counted", |entry| entry.cuts == 1);
    let (human, _) = watching(&rig);
    queue_where(&human, |q| states(q) == ["starting"]);

    // The human's line wakes it, as his; the carry-on follows, the harness's
    mica.says(prompt());
    wait_for("The human's line", || !mica.received().is_empty());
    let lines = sent_lines(&mica);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["text"], "one");
    assert!(lines[0].get("origin").is_none(), "The human's words: {lines:?}");
    takes_a_turn(&mica);
    wait_for("the carry-on", || sent_lines(&mica).len() == 2);
    let lines = sent_lines(&mica);
    assert_eq!(lines[1]["text"], "Carry on with what you were doing.");
    assert_eq!(lines[1]["origin"], "harness");
    assert_eq!(rig.spawned(), 1, "one start, no view");

    // its turn ran: the entry is done
    takes_a_turn(&mica);
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
}

#[test]
fn a_full_microspace_holds_an_agent_on_a_file_for_the_cap() {
    // one kind of agent (084222): an agent on a file counts as any other
    let others: Vec<String> = (0..CAP)
        .map(|n| format!("2026-11-{:02}-110000+1100-other{n}", n + 1))
        .collect();
    let ids: Vec<&str> = others.iter().map(String::as_str).collect();
    let root = booked(vec![book(FILE_AGENT, AgentState::Working, ago(30))], &ids);
    let ms = root.path().join("ms");
    std::fs::create_dir_all(ms.join("docs")).unwrap();
    std::fs::write(ms.join("docs/a.md"), "# A\n").unwrap();
    let about = macroharness_spaces::files::linked(&ms, "docs/a.md");
    super::files::conversation(root.path(), FILE_AGENT, &about);
    let convos = ms.join(".microspace/convos");
    microharness_convos::lock::accept_program_prefix("macroharness_core-");
    let _locks: Vec<_> = others.iter().map(|id| hold(&convos.join(id))).collect();
    let rig = gauged_over(&FakeGauge::default(), root, |_| {});
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "cap");
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn an_idle_agent_with_queued_lines_is_resumed_with_no_carry_on() {
    let mut idle = book(TABS, AgentState::Idle, ago(60));
    idle.queued = vec!["later".into()];
    let (rig, _gauge) = resumed(vec![idle], &[TABS], |_| {});
    wait_for("the start", || rig.spawned() == 1);
    let mica = rig.fake(0);
    mica.says(prompt());
    wait_for("the queued line", || !mica.received().is_empty());
    takes_a_turn(&mica);
    let lines = sent_lines(&mica);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["text"], "later");
}

#[test]
fn the_book_keeps_humans_queued_lines() {
    let (rig, _gauge) = resumed(Vec::new(), &[TABS], |_| {});
    let human = rig.client();
    let (session, mica) = rig.start(&human);
    announce(&mica, TABS);
    mica.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, TABS, "working", |entry| {
        entry.state == AgentState::Working
    });
    human.send(json!({"type":"queue","session":session,"text":"later"}));
    book_has(&rig, TABS, "the line kept", |entry| {
        entry.queued == ["later"]
    });
}

#[test]
fn a_restart_mid_turn_counts_as_a_cut_and_a_second_gets_no_carry_on() {
    let (rig, _gauge) = resumed(Vec::new(), &[TABS], |_| {});
    let human = rig.client();
    let (_, mica) = rig.start(&human);
    announce(&mica, TABS);
    mica.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, TABS, "working", |entry| {
        entry.state == AgentState::Working
    });
    mica.says(json!({"type":"restart-requested","mid_turn":true}));
    mica.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    book_has(&rig, TABS, "one cut", |entry| entry.cuts == 1);

    // it restarts mid-turn again before any turn ends: a crash loop
    let again = rig.fake(1);
    announce(&again, TABS);
    again.says(json!({"type":"restart-requested","mid_turn":true}));
    again.events.exited(Some(0));
    wait_for("the second restart", || rig.spawned() == 3);
    book_has(&rig, TABS, "two cuts", |entry| entry.cuts == 2);
    let last = rig.fake(2);
    last.says(prompt());
    std::thread::sleep(Duration::from_millis(300));
    let received = last.received();
    assert!(
        received.is_empty(),
        "no carry-on in a crash loop: {received:?}"
    );
}

#[test]
fn humans_own_restart_of_a_busy_agent_is_no_cut_and_gets_no_carry_on() {
    let (rig, _gauge) = resumed(Vec::new(), &[TABS], |_| {});
    let human = rig.client();
    let (session, mica) = rig.start(&human);
    announce(&mica, TABS);
    mica.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, TABS, "working", |entry| {
        entry.state == AgentState::Working
    });
    human.send(json!({"type":"queue","session":session,"text":"later"}));
    book_has(&rig, TABS, "the line kept", |entry| {
        entry.queued == ["later"]
    });

    // his Restart, from a front end, of the agent mid-turn
    human.send(json!({"type":"restart-agent","req":"r","session":session}));
    wait_for("its input closed", || mica.closed());
    mica.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    let new = rig.fake(1);
    new.says(prompt());
    wait_for("the queued line", || !new.received().is_empty());
    takes_a_turn(&new);
    std::thread::sleep(Duration::from_millis(300));
    let lines = sent_lines(&new);
    assert_eq!(
        lines.len(),
        1,
        "his queued line, and no carry-on: {lines:?}"
    );
    assert_eq!(lines[0]["text"], "later");
    book_has(&rig, TABS, "no cut", |entry| entry.cuts == 0);
}

#[test]
fn a_conversation_another_process_holds_is_held_as_locked() {
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |_| {},
    );
    let lock = hold(&rig.root.path().join("ms/.microspace/convos").join(TABS));
    let (human, session) = watching(&rig);
    let held = queue_where(&human, |q| q["entries"][0]["reason"] == "locked");
    assert_eq!(held["state"], "running");
    assert_eq!(states(&held), ["held"]);
    // a bare go can't force a lock
    request(&human, &session, json!({"type":"resume-go"}));
    human.quiet();
    assert_eq!(rig.spawned(), 0);

    // released, it is looked at again
    drop(lock);
    request(&human, &session, json!({"type":"resume-go"}));
    wait_for("the start", || rig.spawned() == 1);
}

#[test]
fn a_named_go_on_a_locked_entry_clears_it_and_starts_nothing() {
    // 040059: another process runs that agent already
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |_| {},
    );
    let _lock = hold(&rig.root.path().join("ms/.microspace/convos").join(TABS));
    let (human, session) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "locked");
    request(&human, &session, go_to(TABS));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn a_locked_entry_leaves_once_the_lock_has_lasted_the_starting_limit() {
    // 040059: it never left, though its agent ran in another process
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |settings| settings.starting_limit = Duration::from_millis(300),
    );
    let _lock = hold(&rig.root.path().join("ms/.microspace/convos").join(TABS));
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "locked");
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    assert_eq!(rig.spawned(), 0);
}

/// the book of a crash loop, an old cut with the human's lines and a locked
/// conversation, as the last harness left it
fn held_book() -> Vec<RememberedAgent> {
    let mut looping = book(TABS, AgentState::Working, ago(60));
    looping.cuts = 1;
    let mut old = book(NOTES, AgentState::Working, ago(2 * 86_400));
    old.queued = vec!["hello".into()];
    vec![looping, old, book(DOCS, AgentState::Working, ago(30))]
}

/// the held book's harness, with DOCS's conversation locked before it starts
fn held_rig(gauge: &FakeGauge) -> (Rig, microharness_convos::Lock) {
    let root = booked(held_book(), &[TABS, NOTES, DOCS]);
    let lock = hold(&root.path().join("ms/.microspace/convos").join(DOCS));
    (gauged_over(gauge, root, |_| {}), lock)
}

#[test]
fn a_held_entry_is_listed_once_then_idle_in_the_book() {
    let (rig, _lock) = held_rig(&FakeGauge::default());
    let (human, _) = watching(&rig);
    let listed = queue_where(&human, |q| {
        q["entries"].as_array().is_some_and(|entries| {
            entries.len() == 3 && entries.iter().all(|entry| entry["state"] == "held")
        })
    });
    let reasons: Vec<&Value> = listed["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["reason"])
        .collect();
    assert_eq!(reasons.len(), 3);
    for reason in ["crash-loop", "age", "locked"] {
        assert!(reasons.contains(&&json!(reason)), "{reason}: {listed}");
    }
    // listed: idle in the book, nothing queued there, the cuts kept
    for id in [TABS, NOTES, DOCS] {
        book_has(&rig, id, "idle, nothing queued", |entry| {
            entry.state == AgentState::Idle && entry.queued.is_empty()
        });
    }
    book_has(&rig, TABS, "its cuts kept", |entry| entry.cuts == 1);
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn a_held_entry_resumed_by_hand_still_gets_its_queued_lines() {
    let (rig, _lock) = held_rig(&FakeGauge::default());
    let (human, session) = watching(&rig);
    queue_where(&human, |q| {
        q["entries"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["reason"] == "age"))
    });
    book_has(&rig, NOTES, "idle in the book", |entry| {
        entry.state == AgentState::Idle && entry.queued.is_empty()
    });
    request(&human, &session, go_to(NOTES));
    wait_for("the targeted start", || rig.spawned() == 1);
    let started = rig.fake(0);
    assert_eq!(started.launch.args, [NOTES]);
    started.says(prompt());
    wait_for("the queued line", || !started.received().is_empty());
    assert_eq!(sent_lines(&started)[0]["text"], "hello");
}

#[test]
fn a_microspace_at_its_cap_holds_an_entry_and_leaves_the_book() {
    at_the_cap_held(CAP);
}

#[test]
fn a_resume_is_held_at_the_settings_agent_cap() {
    at_the_cap_held(2);
}

/// `cap` agents active, and the rig's cap `cap`: a resume is held at `cap`
fn at_the_cap_held(cap: usize) {
    let others: Vec<String> = (0..cap)
        .map(|n| format!("2026-11-{:02}-110000+1100-other{n}", n + 1))
        .collect();
    let mut ids: Vec<&str> = others.iter().map(String::as_str).collect();
    ids.push(TABS);
    let root = booked(vec![book(TABS, AgentState::Working, ago(30))], &ids);
    let convos = root.path().join("ms/.microspace/convos");
    // this test binary counts as a MICA, as it holds the locks itself
    microharness_convos::lock::accept_program_prefix("macroharness_core-");
    let _locks: Vec<_> = others.iter().map(|id| hold(&convos.join(id))).collect();
    let rig = gauged_over(&FakeGauge::default(), root, |settings| {
        settings.agent_cap = cap;
    });
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "cap");
    assert_eq!(rig.spawned(), 0);
    book_has(&rig, TABS, "still mid-turn", |entry| {
        entry.state == AgentState::Working
    });
}

#[test]
fn a_crash_loop_resumed_by_hand_and_cut_again_is_held_again() {
    let gauge = FakeGauge::default();
    let mut looping = book(TABS, AgentState::Working, ago(60));
    looping.cuts = 1;
    let rig = resumed_by(&gauge, vec![looping], &[TABS], |_| {});
    let (human, session) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "crash-loop");
    book_has(&rig, TABS, "idle, its cuts kept", |entry| {
        entry.state == AgentState::Idle && entry.cuts >= 1
    });
    // resumed by hand, it goes to work, and the harness is cut under it
    request(&human, &session, go_to(TABS));
    wait_for("the targeted start", || rig.spawned() == 1);
    let mica = rig.fake(0);
    announce(&mica, TABS);
    mica.says(prompt());
    mica.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, TABS, "at work", |entry| {
        entry.state == AgentState::Working
    });
    drop(human);
    let root = rig.shutdown_keeping_root();

    let rig = gauged_over(&gauge, root, |_| {});
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "crash-loop");
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn a_lock_first_found_at_the_start_settles_the_entry() {
    // locked only once the queue is built: `resume_start` finds it
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |settings| settings.resume = Resume::Ask,
    );
    let (human, session) = watching(&rig);
    queue_where(&human, |q| q["reason"] == "ask");
    let _lock = hold(&rig.root.path().join("ms/.microspace/convos").join(TABS));
    request(&human, &session, json!({"type":"resume-go"}));
    queue_where(&human, |q| q["entries"][0]["reason"] == "locked");
    book_has(&rig, TABS, "idle", |entry| entry.state == AgentState::Idle);
    assert_eq!(rig.spawned(), 0);
}

#[test]
fn a_second_relaunch_lists_no_held_entry() {
    let gauge = FakeGauge::default();
    let (rig, lock) = held_rig(&gauge);
    for id in [TABS, NOTES, DOCS] {
        book_has(&rig, id, "idle", |entry| entry.state == AgentState::Idle);
    }
    let root = rig.shutdown_keeping_root();

    let log = tempfile::tempdir().unwrap();
    let dir = log.path().to_owned();
    let rig = gauged_over(&gauge, root, move |settings| settings.audit_dir = Some(dir));
    let (human, _) = watching(&rig);
    assert!(queue(&human)["entries"].as_array().unwrap().is_empty());
    wait_for("the report", || resume_queues(log.path()).len() == 1);
    assert_eq!(resume_queues(log.path())[0]["held"], json!([]));
    assert_eq!(rig.spawned(), 0);
    drop(lock);
}

#[test]
fn the_book_follows_the_agents_and_a_stop_is_remembered() {
    let (rig, _gauge) = resumed(vec![], &[TABS], |_| {});
    let human = rig.client();
    human.send(json!({"type":"start","req":"r","kind":"agent","location":"ms"}));
    wait_for("the spawn", || rig.spawned() == 1);
    let mica = rig.fake(0);
    announce(&mica, TABS);
    let Outbound::Started { session, .. } = human.next() else {
        panic!("not started")
    };
    mica.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, TABS, "working", |entry| {
        entry.state == AgentState::Working && !entry.stopped && entry.changed.is_some()
    });
    mica.says(json!({"type":"title","activity":"idle"}));
    book_has(&rig, TABS, "idle", |entry| entry.state == AgentState::Idle);

    // The human stops it: it stays stopped for the next harness, and its
    // week to be forgotten counts from the stop
    let before = remembered(&rig)[0].changed.clone().unwrap();
    thread::sleep(Duration::from_millis(1100));
    human.send(json!({"type":"stop","session":session}));
    mica.events.exited(Some(0));
    book_has(&rig, TABS, "stopped", |entry| entry.stopped);
    let after = remembered(&rig)[0].changed.clone().unwrap();
    assert!(after > before, "{after} should be after {before}");
}

/// `/agent X` mid-turn: the old agent is booked as stopped, as at a stop,
/// with no cut, not kept as a crash
#[test]
fn a_switch_to_another_agent_books_the_old_one_stopped() {
    let (rig, _gauge) = resumed(vec![], &[TABS, NOTES], |_| {});
    let human = rig.client();
    human.send(json!({"type":"start","req":"r","kind":"agent","location":"ms"}));
    wait_for("the spawn", || rig.spawned() == 1);
    let mica = rig.fake(0);
    announce(&mica, TABS);
    let Outbound::Started { .. } = human.next() else {
        panic!("not started")
    };
    mica.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, TABS, "working", |entry| {
        entry.state == AgentState::Working && !entry.stopped
    });
    mica.says(json!({"type":"switch-requested","agent":stamp(NOTES)}));
    wait_for("the switch", || rig.spawned() == 2);
    mica.events.exited(Some(0));
    book_has(&rig, TABS, "stopped", |entry| entry.stopped && entry.cuts == 0);
}

#[test]
fn a_shutdown_leaves_the_book_as_it_was_and_waits_longer_for_a_working_agent() {
    let (rig, _gauge) = resumed(vec![], &[TABS, NOTES], |settings| {
        settings.stop_timeout = Duration::from_millis(100);
        settings.shutdown_timeout = Duration::from_secs(3);
    });
    let human = rig.client();
    for (at, id) in [TABS, NOTES].into_iter().enumerate() {
        human.send(json!({"type":"start","kind":"agent","location":"ms"}));
        wait_for("the spawn", || rig.spawned() == at + 1);
        announce(&rig.fake(at), id);
        while !matches!(human.next(), Outbound::Started { .. }) {}
    }
    let (busy, idle) = (rig.fake(0), rig.fake(1));
    busy.says(json!({"type":"title","activity":"working"}));
    idle.says(json!({"type":"title","activity":"idle"}));
    book_has(&rig, TABS, "working", |entry| {
        entry.state == AgentState::Working
    });
    book_has(&rig, NOTES, "idle", |entry| entry.state == AgentState::Idle);

    rig.handle.shutdown();
    // the idle one is killed at the short timeout, the working one is given
    // longer to save its cut-off record
    wait_for("the idle one killed", || idle.killed());
    thread::sleep(Duration::from_millis(300));
    assert!(busy.closed());
    assert!(!busy.killed(), "a working agent has the longer wait");
    busy.events.exited(Some(0));
    let mut rig = rig;
    rig.hub.take().unwrap().join().unwrap();

    // the book is as the last harness left it
    let book = Remembered::read(rig.root.path()).unwrap().agents;
    let tabs = book
        .iter()
        .find(|entry| entry.stamp == stamp(TABS))
        .unwrap();
    assert_eq!(tabs.state, AgentState::Working);
    assert!(!tabs.stopped);
    let notes = book
        .iter()
        .find(|entry| entry.stamp == stamp(NOTES))
        .unwrap();
    assert!(!notes.stopped);
}

/// an agent started by the human, with its session; the harness's quit grace is
/// `grace`
fn started_agent(grace: Duration) -> (Rig, Watcher, String, Fake) {
    started_agent_undoing(grace, Duration::from_secs(30))
}

/// the same, with the harness's quit undo window `undo`
fn started_agent_undoing(grace: Duration, undo: Duration) -> (Rig, Watcher, String, Fake) {
    let (rig, _gauge) = resumed(vec![], &[TABS], |settings| {
        settings.quit_grace = grace;
        settings.quit_undo = undo;
        settings.stop_timeout = Duration::from_millis(100);
        settings.shutdown_timeout = Duration::from_secs(3);
    });
    let human = rig.client();
    human.send(json!({"type":"start","req":"r","kind":"agent","location":"ms"}));
    wait_for("the spawn", || rig.spawned() == 1);
    let mica = rig.fake(0);
    announce(&mica, TABS);
    let Outbound::Started { session, .. } = human.next() else {
        panic!("not started")
    };
    mica.says(json!({"type":"title","activity":"working"}));
    book_has(&rig, TABS, "working", |entry| {
        entry.state == AgentState::Working
    });
    (rig, human, session, mica)
}

#[test]
fn an_agent_that_ended_itself_while_working_is_forgotten_not_resumed() {
    // `end-agent` exits MICA with code 0 straight from its turn, with no
    // idle title first: the book's last state is `working`, yet it is no cut
    let (rig, human, _session, mica) = started_agent(Duration::from_secs(30));
    mica.events.exited(Some(0));
    while !matches!(human.next(), Outbound::SessionEnded { .. }) {}
    wait_for("the agent forgotten", || {
        remembered(&rig)
            .iter()
            .all(|entry| entry.stamp != stamp(TABS))
    });
}

#[test]
fn an_agent_that_crashed_while_working_stays_to_be_resumed() {
    let (rig, human, _session, mica) = started_agent(Duration::from_secs(30));
    mica.events.exited(Some(1));
    while !matches!(human.next(), Outbound::SessionEnded { .. }) {}
    let book = remembered(&rig);
    let tabs = book.iter().find(|entry| entry.stamp == stamp(TABS));
    assert!(
        tabs.is_some_and(|entry| entry.state == AgentState::Working && !entry.stopped),
        "a crash mid-turn is a cut: {book:?}"
    );
}

#[test]
fn an_agent_killed_by_a_signal_while_working_stays_to_be_resumed() {
    // no exit code: a signal, never `end-agent`
    let (rig, human, _session, mica) = started_agent(Duration::from_secs(30));
    mica.events.exited(None);
    while !matches!(human.next(), Outbound::SessionEnded { .. }) {}
    let book = remembered(&rig);
    let tabs = book.iter().find(|entry| entry.stamp == stamp(TABS));
    assert!(
        tabs.is_some_and(|entry| entry.state == AgentState::Working && !entry.stopped),
        "a signal mid-turn is a cut: {book:?}"
    );
}

#[test]
fn a_tab_closed_marks_the_agent_stopped_once_the_quit_grace_passes() {
    let (rig, human, session, mica) = started_agent(Duration::from_millis(300));
    human.send(json!({"type":"detach","session":session}));
    mica.events.exited(Some(0));
    // the end has been handled; not marked at once: a quit's detaches look the same
    while !matches!(human.next(), Outbound::SessionEnded { .. }) {}
    assert!(remembered(&rig).iter().all(|entry| !entry.stopped));
    book_has(&rig, TABS, "stopped after the grace", |entry| entry.stopped);
}

#[test]
fn a_quit_detaching_every_pane_then_closing_leaves_the_agent_to_be_resumed() {
    let (mut rig, human, session, mica) = started_agent(Duration::from_secs(30));
    // what fx-macroscope does: a detach per pane, then the input closes
    human.send(json!({"type":"detach","session":session}));
    rig.handle.shutdown();
    // a working agent is given the longer shutdown wait, though its input
    // was closed by the detach
    thread::sleep(Duration::from_millis(400));
    assert!(mica.closed());
    assert!(
        !mica.killed(),
        "the shutdown wait applies, not the stop timeout"
    );
    mica.events.exited(Some(0));
    rig.hub.take().unwrap().join().unwrap();
    let book = remembered(&rig);
    let tabs = book
        .iter()
        .find(|entry| entry.stamp == stamp(TABS))
        .unwrap();
    assert!(!tabs.stopped, "a quit must not mark the agent stopped");
    assert_eq!(tabs.state, AgentState::Working);
}

#[test]
fn a_quit_slower_than_the_grace_puts_back_the_stops_it_wrote() {
    let (mut rig, human, session, mica) = started_agent(Duration::from_millis(200));
    // the detaches of a quit, then the input closing well after the grace
    human.send(json!({"type":"detach","session":session}));
    mica.events.exited(Some(0));
    book_has(&rig, TABS, "stopped after the grace", |entry| entry.stopped);
    rig.handle.shutdown();
    rig.hub.take().unwrap().join().unwrap();
    let book = remembered(&rig);
    let tabs = book
        .iter()
        .find(|entry| entry.stamp == stamp(TABS))
        .unwrap();
    assert!(
        !tabs.stopped,
        "a slow quit must not leave the agent stopped"
    );
    assert_eq!(tabs.state, AgentState::Working);
}

#[test]
fn a_tab_closed_long_before_a_quit_stays_stopped() {
    let (rig, human, session, mica) =
        started_agent_undoing(Duration::from_millis(100), Duration::from_millis(200));
    let mut rig = rig;
    human.send(json!({"type":"detach","session":session}));
    mica.events.exited(Some(0));
    book_has(&rig, TABS, "stopped after the grace", |entry| entry.stopped);
    // (the undo window is set short here; it is 30 s in use)
    thread::sleep(Duration::from_millis(400));
    rig.handle.shutdown();
    rig.hub.take().unwrap().join().unwrap();
    assert!(
        remembered(&rig)
            .iter()
            .find(|entry| entry.stamp == stamp(TABS))
            .unwrap()
            .stopped
    );
}

#[test]
fn a_tab_reopened_within_the_grace_is_not_marked_stopped() {
    let (rig, human, session, mica) = started_agent(Duration::from_millis(600));
    human.send(json!({"type":"detach","session":session}));
    mica.events.exited(Some(0));
    // The human opens the same conversation again before the grace is over
    let again = rig.client();
    again.send(json!({"type":"start","req":"s","kind":"agent","location":"ms","payload":{"conversation":TABS}}));
    wait_for("the second spawn", || rig.spawned() == 2);
    announce(&rig.fake(1), TABS);
    thread::sleep(Duration::from_millis(1000));
    assert!(remembered(&rig).iter().all(|entry| !entry.stopped));
}

#[test]
fn a_window_close_stopping_every_agent_then_closing_leaves_none_to_be_resumed() {
    let (mut rig, human, session, mica) = started_agent(Duration::from_secs(30));
    // what fx-macroscope does for a window close the human confirmed: a stop per
    // agent, then the input closes straight after
    human.send(json!({"type":"stop","session":session}));
    rig.handle.shutdown();
    wait_for("the agent closed", || mica.closed());
    mica.events.exited(Some(0));
    rig.hub.take().unwrap().join().unwrap();
    let book = remembered(&rig);
    let tabs = book
        .iter()
        .find(|entry| entry.stamp == stamp(TABS))
        .unwrap();
    assert!(tabs.stopped, "a stop must be remembered, shutdown or not");
}

/// MICA's `limit` event: a window resetting at `resets_at`
fn window_limit(resets_at: i64) -> Value {
    json!({"type":"limit","limit":{"kind":"window","source":"claude-subscription",
        "window":"five_hour","resets_at":resets_at,"since":"2026-11-26 14:07:54+11:00"}})
}

/// the empty harness line that tries a limited agent again
fn is_probe(line: &Value) -> bool {
    line["type"] == "line" && line["text"] == "" && line["origin"] == "harness"
}

/// a harness with no book and `TABS` on disk, the resume session watched,
/// and an agent of `TABS` at its prompt
fn limited_agent() -> (Rig, Watcher, String, Fake) {
    let (rig, _gauge) = resumed(vec![], &[TABS], |_| {});
    let (human, session) = watching(&rig);
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    announce(&mica, TABS);
    (rig, human, session, mica)
}

#[test]
fn a_limited_agent_is_held_in_the_queue_until_its_reset_and_a_named_go_tries_it() {
    let (_rig, human, session, mica) = limited_agent();
    let resets = LocalTime::now().epoch + 3600;
    mica.says(window_limit(resets));
    mica.says(prompt());
    let held = queue_where(&human, |q| !q["entries"].as_array().unwrap().is_empty());
    assert_eq!(stamps(&held), [stamp(TABS)]);
    let entry = &held["entries"][0];
    assert_eq!(entry["why"], "limited");
    assert_eq!(entry["state"], "held");
    assert_eq!(entry["reason"], "rejected");
    assert_eq!(entry["resets_at"], resets);
    assert!(
        !sent_lines(&mica).iter().any(is_probe),
        "no try before the reset"
    );

    // Try now: the probe goes, and the entry starts
    request(&human, &session, go_to(TABS));
    let trying = queue_where(&human, |q| states(q) == ["starting"]);
    assert_eq!(trying["entries"][0]["why"], "limited");
    wait_for("the probe", || sent_lines(&mica).iter().any(is_probe));

    // the limit still on: its turn rejects the probe again, and it is held
    // once more, with no second probe
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(window_limit(resets));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    let again = queue_where(&human, |q| states(q) == ["held"]);
    assert_eq!(again["entries"][0]["reason"], "rejected");
    assert_eq!(
        sent_lines(&mica)
            .iter()
            .filter(|line| is_probe(line))
            .count(),
        1
    );

    // the lift: the entry goes
    mica.says(json!({"type":"limit"}));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
}

#[test]
fn a_held_limited_agent_that_runs_a_turn_answered_leaves_and_is_not_listed_again() {
    // 040059 (the human, 2026-12-10 19:11): MICA lifted the limit by a provider
    // move, and the row stayed, though the agent ran again
    let (_rig, human, _session, mica) = limited_agent();
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    human.quiet();
}

#[test]
fn a_probe_turn_that_ends_limited_with_no_second_limit_event_stays_held() {
    // 194308: MICA sends no `limit` for a repeat of the same limit; the
    // summary reads `limited` by itself, and the entry was dropped as
    // "ended answered", so the reset never released it
    let (_rig, human, session, mica) = limited_agent();
    let resets = LocalTime::now().epoch + 3600;
    mica.says(window_limit(resets));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    request(&human, &session, go_to(TABS));
    wait_for("the probe", || probes(&mica) == 1);
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    // two more passes: it is still there
    // (a dropped entry would send an empty snapshot)
    thread::sleep(A_FEW_CHECKS);
    human.quiet();
    // a named go sends a second probe
    request(&human, &session, go_to(TABS));
    wait_for("the second probe", || probes(&mica) == 2);
}

#[test]
fn a_repeat_limit_told_before_the_late_working_tick_keeps_the_entry() {
    // 194308: a turn run while held tells the same limit: the entry stays.
    // NOTE: this does not go red without the `in_turn` line in
    // `resume_limit_told`: the hub ticks after every line, so the tick after
    // `working` sets `in_turn` before the limit line arrives. That line only
    // matters if a tick is skipped (e.g. while the queue is frozen) until
    // after the limit is told; no test reaches that order.
    let (_rig, human, _session, mica) = limited_agent();
    let resets = LocalTime::now().epoch + 3600;
    mica.says(window_limit(resets));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(window_limit(resets));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    // (a dropped entry would send an empty snapshot)
    thread::sleep(A_FEW_CHECKS);
    human.quiet();
}

const BOSS: &str = "2026-11-04-100000+1100-boss";

/// `limited_agent`, and a second agent (`boss`) to send the lines
fn limited_agent_and_boss() -> (Rig, Watcher, Fake, Fake) {
    let (rig, human, _session, tabs) = limited_agent();
    conversation(rig.root.path(), BOSS);
    let (_, boss) = rig.start(&rig.client());
    announce(&boss, BOSS);
    tabs.says(window_limit(LocalTime::now().epoch + 3600));
    tabs.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    (rig, human, tabs, boss)
}

#[test]
fn the_resume_go_line_starts_one_named_held_agent() {
    // 040059: the agent tool `resume-start {agent}`
    let (_rig, human, tabs, boss) = limited_agent_and_boss();
    boss.says(json!({"type":"resume-go","agent":"tabs","req":"g1"}));
    let said = super::starting::answer(&boss, "g1");
    assert_eq!(said["type"], "tool-answer", "{said}");
    assert_eq!(said["line"], "resume-go", "{said}");
    assert_eq!(said["ok"], true, "{said}");
    assert_eq!(said["result"]["entries"][0]["state"], "starting", "{said}");
    wait_for("the probe", || probes(&tabs) == 1);
    queue_where(&human, |q| states(q) == ["starting"]);
}

#[test]
fn the_resume_go_line_with_all_starts_every_held_agent() {
    let (_rig, human, tabs, boss) = limited_agent_and_boss();
    boss.says(json!({"type":"resume-go","all":true,"req":"g1"}));
    let said = super::starting::answer(&boss, "g1");
    assert_eq!(said["ok"], true, "{said}");
    assert_eq!(said["result"]["entries"].as_array().unwrap().len(), 1, "{said}");
    wait_for("the probe", || probes(&tabs) == 1);
    queue_where(&human, |q| states(q) == ["starting"]);
}

#[test]
fn the_resume_go_line_refuses_what_is_not_asked_clearly_or_not_waiting() {
    let (_rig, human, tabs, boss) = limited_agent_and_boss();
    let refused = |req: &str, words: &str| {
        let said = super::starting::answer(&boss, req);
        assert_eq!(said["ok"], false, "{said}");
        assert!(said["detail"].as_str().unwrap().contains(words), "{said}");
    };
    // both, or neither
    boss.says(json!({"type":"resume-go","agent":"tabs","all":true,"req":"g1"}));
    refused("g1", "not both");
    boss.says(json!({"type":"resume-go","req":"g2"}));
    refused("g2", "not both");
    // an agent that is not in the queue
    boss.says(json!({"type":"resume-go","agent":"boss","req":"g3"}));
    refused("g3", "isn't waiting in the Resumer");
    // nothing sent: the row is held still
    thread::sleep(A_FEW_CHECKS);
    assert_eq!(probes(&tabs), 0);

    // an empty queue
    tabs.says(json!({"type":"limit"}));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    boss.says(json!({"type":"resume-go","all":true,"req":"g4"}));
    refused("g4", "nothing waits in the Resumer");
}

#[test]
fn a_named_go_on_a_limited_row_whose_limit_has_lifted_sends_no_try() {
    // 040059: the row is gone with its limit, and a go on it tries nothing
    let (_rig, human, session, tabs) = limited_agent();
    tabs.says(window_limit(LocalTime::now().epoch + 3600));
    tabs.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    tabs.says(json!({"type":"limit"}));
    request(&human, &session, go_to(TABS));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    thread::sleep(A_FEW_CHECKS);
    assert_eq!(probes(&tabs), 0);
}

#[test]
fn a_credit_limit_is_held_with_no_reset_and_a_bare_go_tries_it() {
    let (_rig, human, session, mica) = limited_agent();
    mica.says(
        json!({"type":"limit","limit":{"kind":"credit","provider":"anthropic-opus","topup":true}}),
    );
    mica.says(prompt());
    let held = queue_where(&human, |q| !q["entries"].as_array().unwrap().is_empty());
    let entry = &held["entries"][0];
    assert_eq!(entry["why"], "limited");
    assert_eq!(entry["reason"], "credit");
    assert!(entry.get("resets_at").is_none(), "{entry}");

    request(&human, &session, json!({"type":"resume-go"}));
    queue_where(&human, |q| states(q) == ["starting"]);
    wait_for("the probe", || sent_lines(&mica).iter().any(is_probe));
}

#[test]
fn a_limited_agent_whose_reset_has_passed_is_tried_by_itself() {
    let (_rig, human, _session, mica) = limited_agent();
    // a reset two minutes gone: the try is due with no go
    mica.says(window_limit(LocalTime::now().epoch - 120));
    mica.says(prompt());
    wait_for("the probe", || sent_lines(&mica).iter().any(is_probe));
    let trying = queue_where(&human, |q| states(q) == ["starting"]);
    assert_eq!(trying["entries"][0]["why"], "limited");
}

#[test]
fn a_timed_try_waits_for_a_rejected_figures_reset() {
    let (rig, gauge) = resumed(vec![], &[TABS], |_| {});
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    // the limit's own reset is past, but a fresh figure still says
    // rejected until an hour on: no try yet
    let figure_reset = LocalTime::now().epoch + 3600;
    gauge.set_usage(vec![limits("rejected", 1.0, Some(figure_reset))]);
    mica.says(window_limit(LocalTime::now().epoch - 120));
    mica.says(prompt());
    // the due try is deferred: the entry, still held, now shows the
    // figure's reset (only the deferral sets it)
    let deferred = queue_where(&human, |q| {
        states(q) == ["held"] && q["entries"][0]["resets_at"] == figure_reset
    });
    assert_eq!(deferred["entries"][0]["why"], "limited");
    assert_eq!(deferred["entries"][0]["reason"], "rejected");
    assert!(
        !sent_lines(&mica).iter().any(is_probe),
        "no try before the figure's reset"
    );
}

#[test]
fn limited_agents_waiting_at_their_cold_gates_keep_no_pacing_place() {
    // economy's one slot: single file
    let (rig, gauge) = resumed(vec![], &[TABS, NOTES], economy);
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    let (human, session) = watching(&rig);
    // each start on a client of its own: an older one sees the other's start
    let (_, tabs) = rig.start(&rig.client());
    announce(&tabs, TABS);
    let (_, notes) = rig.start(&rig.client());
    announce(&notes, NOTES);
    let resets = LocalTime::now().epoch + 3600;
    for mica in [&tabs, &notes] {
        mica.says(window_limit(resets));
        mica.says(prompt());
    }
    let held = queue_where(&human, |q| states(q) == ["held", "held"]);
    assert_eq!(held["pace"], "single");

    // Try now for both: one at a time, as the pace says
    request(&human, &session, json!({"type":"resume-go"}));
    queue_where(&human, |q| {
        let mut now = states(q);
        now.sort();
        now == ["queued", "starting"]
    });
    let probed = |mica: &Fake| sent_lines(mica).iter().any(is_probe);
    wait_for("the first probe", || probed(&tabs) || probed(&notes));
    let (first, second) = if probed(&tabs) {
        (&tabs, &notes)
    } else {
        (&notes, &tabs)
    };
    assert!(!probed(second), "one at a time while single");

    // the first waits at its cold gate, spending nothing: the second goes
    first.says(json!({"type":"title","activity":"working"}));
    first.says(json!({"type":"approve","command":"resume on a cold cache",
        "detail":"182k tokens","choices":[{"id":"send","label":"Send"},{"id":"compact","label":"Compact first"},
            {"id":"clear","label":"Clear context"},{"id":"cancel","label":"Cancel"}],
        "default":"send"}));
    wait_for("the second probe", || probed(second));
    queue_where(&human, |q| states(q) == ["starting", "starting"]);
}

#[test]
fn after_a_rejected_window_lifts_every_held_agent_is_tried_at_once() {
    // 151620: five agents held for one window were tried one every two
    // minutes after it lifted; the pacer now goes straight to its target
    let ids: Vec<String> = (10..15u64)
        .map(|n| format!("2026-11-{n}-100000+1100-held{n}"))
        .collect();
    let names: Vec<&str> = ids.iter().map(String::as_str).collect();
    let (rig, gauge) = resumed(vec![], &names, |settings| {
        quick_account_check(settings);
        settings.pacing.policy = Some(microprotocol::pacing::Policy::Maximum);
    });
    let reset = LocalTime::now().epoch + 3600;
    gauge.set_usage(vec![limits("rejected", 1.0, Some(reset))]);
    let (human, _session) = watching(&rig);
    let agents: Vec<Fake> = names.iter().map(|id| agent_of(&rig, id)).collect();
    for mica in &agents {
        mica.says(window_limit(reset));
        mica.says(prompt());
    }
    queue_where(&human, |q| states(q) == ["held"; 5]);
    thread::sleep(A_FEW_CHECKS);
    let probed = |mica: &Fake| sent_lines(mica).iter().any(is_probe);
    assert!(!agents.iter().any(probed), "the window is out");

    // a fresh figure, barely used: every one of them is tried
    let mut fresh = limits("allowed", 0.05, Some(reset + 14_400));
    fresh.observed_at = LocalTime::now().epoch + 1;
    gauge.set_usage(vec![fresh]);
    wait_for("five probes", || agents.iter().all(probed));
}

/// The human's switch of the active Claude account: `claude-accounts.json` in
/// the test's state directory, written whole (as the account commands do)
fn switch_account(rig: &Rig, active: &str) {
    let state = rig.root.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    // a record with no account in it is damaged (`try_read_from`)
    let text = json!({"active": active, "accounts": {active: {"dir": "dir"}}}).to_string();
    let partial = state.join("claude-accounts.json.partial");
    std::fs::write(&partial, text).unwrap();
    std::fs::rename(partial, state.join("claude-accounts.json")).unwrap();
}

#[test]
fn an_account_switch_tries_the_held_agents_unless_the_new_one_is_rejected() {
    let (rig, gauge) = resumed(vec![], &[TABS], quick_account_check);
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    // `work` is rejected for an hour; its figure counts only while it is
    // the active account
    let mut work = limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600));
    work.account = Some("work".into());
    gauge.set_usage(vec![work.clone()]);
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);

    // to `work`: still limited, so nothing is tried
    switch_account(&rig, "work");
    thread::sleep(A_FEW_CHECKS);
    assert!(
        !sent_lines(&mica).iter().any(is_probe),
        "no try on a switch to a rejected account"
    );

    // to `home`, with no figures of its own: the held agent is tried, as a
    // go tries it; another source's rejected figure is not this limit's
    let mut api = limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600));
    api.source = "api-anthropic".into();
    gauge.set_usage(vec![work, api]);
    switch_account(&rig, "home");
    wait_for("the probe", || sent_lines(&mica).iter().any(is_probe));
    let trying = queue_where(&human, |q| states(q) == ["starting"]);
    assert_eq!(trying["entries"][0]["why"], "limited");
}

/// how many tries (empty harness lines) the agent was sent
fn probes(mica: &Fake) -> usize {
    sent_lines(mica).iter().filter(|line| is_probe(line)).count()
}

#[test]
fn an_account_switch_queues_a_limited_agent_whether_held_queued_or_starting() {
    // item 221154: an agent held at one account stayed held after a switch
    let (rig, _gauge) = resumed(vec![], &[TABS], quick_account_check);
    switch_account(&rig, "home");
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    thread::sleep(A_FEW_CHECKS);
    // limited, and not at its prompt yet
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    queue_where(&human, |q| states(q) == ["held"]);

    // held: a switch queues it; not at its prompt, it waits there
    switch_account(&rig, "work");
    queue_where(&human, |q| states(q) == ["queued"]);
    // queued: a switch keeps it queued, and at its prompt it is tried
    switch_account(&rig, "home");
    thread::sleep(A_FEW_CHECKS);
    assert_eq!(probes(&mica), 0, "not at its prompt: no try");
    mica.says(prompt());
    wait_for("the first try", || probes(&mica) == 1);
    queue_where(&human, |q| states(q) == ["starting"]);
    // the core drops the empty line and is back at its prompt, still limited
    mica.says(prompt());

    // starting, no turn run: its try went on the old account, so a switch
    // tries it again on the new one
    switch_account(&rig, "work");
    wait_for("the try again", || probes(&mica) == 2);

    // its turn runs, and is limited again: held, with a floor; a switch
    // still tries it at once
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    switch_account(&rig, "home");
    wait_for("the try on the next account", || probes(&mica) == 3);
}

/// a harness whose tries are done starting after 300 ms, on `home`
fn quick_start() -> (Rig, Watcher, Fake) {
    let (rig, _gauge) = resumed(vec![], &[TABS], |settings| {
        quick_account_check(settings);
        settings.starting_limit = Duration::from_millis(300);
    });
    switch_account(&rig, "home");
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    thread::sleep(A_FEW_CHECKS);
    (rig, human, mica)
}

#[test]
fn a_try_that_did_nothing_on_the_same_account_before_its_reset_is_held_again() {
    // item 221154 review: no loop of tries every starting limit
    let (rig, human, mica) = quick_start();
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    switch_account(&rig, "work");
    wait_for("the try", || probes(&mica) == 1);
    // the core drops the empty line and is back at its prompt, still limited
    mica.says(prompt());
    // still `work`, the reset ahead: held again, with a floor
    let held = queue_where(&human, |q| states(q) == ["held"]);
    assert_eq!(held["entries"][0]["reason"], "rejected");
    thread::sleep(A_FEW_CHECKS);
    assert_eq!(probes(&mica), 1, "no second try before the floor");
}

#[test]
fn a_try_that_did_nothing_past_its_reset_is_tried_again_not_held() {
    // item 221154: a try that never ran a turn says nothing of the limit
    let (_rig, human, mica) = quick_start();
    // a reset two minutes gone: tried by itself
    mica.says(window_limit(LocalTime::now().epoch - 120));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["starting"]);
    wait_for("the try", || probes(&mica) == 1);
    // the core drops the empty line and is back at its prompt, still limited
    mica.says(prompt());

    // never running a turn: past the starting limit it is queued and tried
    // again, never held
    wait_for("the try again", || probes(&mica) >= 2);
    // every snapshot up to now (a ping's pong comes after them all)
    human.send(json!({"type":"ping","req":"seen"}));
    loop {
        match human.line() {
            Outbound::Pong { .. } => break,
            Outbound::Event { payload, .. } if payload["type"] == "resume-queue" => {
                assert_ne!(states(&payload), ["held"], "never held again after a try that did nothing");
            }
            _ => {}
        }
    }
}

#[test]
fn an_account_switch_leaves_a_try_whose_turn_runs_alone() {
    let (rig, _gauge) = resumed(vec![], &[TABS], quick_account_check);
    switch_account(&rig, "home");
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    thread::sleep(A_FEW_CHECKS);
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    switch_account(&rig, "work");
    wait_for("the try", || probes(&mica) == 1);
    queue_where(&human, |q| states(q) == ["starting"]);
    // its turn runs: busy, on the new account already
    mica.says(json!({"type":"title","activity":"working"}));
    thread::sleep(A_FEW_CHECKS);
    switch_account(&rig, "home");
    thread::sleep(A_FEW_CHECKS);
    assert_eq!(probes(&mica), 1, "a busy try is not tried again");
    human.send(json!({"type":"ping","req":"seen"}));
    loop {
        match human.line() {
            Outbound::Pong { .. } => break,
            Outbound::Event { payload, .. } if payload["type"] == "resume-queue" => {
                assert_eq!(states(&payload), ["starting"], "left as it was");
            }
            _ => {}
        }
    }
}

#[test]
fn a_switch_to_a_rejected_account_mid_try_leaves_the_try_alone() {
    let (rig, gauge) = resumed(vec![], &[TABS], quick_account_check);
    // `work` is rejected for an hour, counted while it is the active account
    let mut work = limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600));
    work.account = Some("work".into());
    gauge.set_usage(vec![work]);
    switch_account(&rig, "home");
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    thread::sleep(A_FEW_CHECKS);
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    switch_account(&rig, "spare");
    wait_for("the try", || probes(&mica) == 1);
    queue_where(&human, |q| states(q) == ["starting"]);
    // the core drops the empty line and is back at its prompt, still limited
    mica.says(prompt());
    // to `work`, rejected: the try is not sent again
    switch_account(&rig, "work");
    thread::sleep(A_FEW_CHECKS);
    assert_eq!(probes(&mica), 1, "no try on a switch to a rejected account");
    human.send(json!({"type":"ping","req":"seen"}));
    loop {
        match human.line() {
            Outbound::Pong { .. } => break,
            Outbound::Event { payload, .. } if payload["type"] == "resume-queue" => {
                assert_eq!(states(&payload), ["starting"], "left as it was");
            }
            _ => {}
        }
    }
}

#[test]
fn a_damaged_accounts_file_is_a_switch_to_default() {
    let (rig, gauge) = resumed(vec![], &[TABS], quick_account_check);
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    // both `work` and `default` are rejected for an hour
    let reset = Some(LocalTime::now().epoch + 3600);
    let mut work = limits("rejected", 1.0, reset);
    work.account = Some("work".into());
    gauge.set_usage(vec![work.clone(), limits("rejected", 1.0, reset)]);
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    switch_account(&rig, "work");
    thread::sleep(A_FEW_CHECKS);

    // damaged after `work`: `default`, still rejected, so no try
    let damaged = rig.root.path().join("state/claude-accounts.json");
    std::fs::write(&damaged, "{not json").unwrap();
    thread::sleep(A_FEW_CHECKS);
    assert!(!sent_lines(&mica).iter().any(is_probe), "default is rejected");

    // `default` no longer rejected: back to `work`, then damaged again, is
    // a switch to `default`, and the held agent is tried
    gauge.set_usage(vec![work]);
    switch_account(&rig, "work");
    thread::sleep(A_FEW_CHECKS);
    assert!(!sent_lines(&mica).iter().any(is_probe), "work is rejected");
    std::fs::write(&damaged, "{not json").unwrap();
    wait_for("the probe", || sent_lines(&mica).iter().any(is_probe));
}

/// MICA's `limit` event for a window of the Claude account `account`
fn account_limit(account: &str, resets_at: i64) -> Value {
    let mut limit = window_limit(resets_at);
    limit["limit"]["account"] = json!(account);
    limit
}

#[test]
fn a_limit_of_another_account_is_tried_at_once_and_held_again_no_sooner_than_the_floor() {
    let (rig, gauge) = resumed(vec![], &[TABS], quick_account_check);
    // `default` is active (and allowed); `work` is rejected for an hour
    switch_account(&rig, "default");
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    let reset = LocalTime::now().epoch + 3600;
    let mut work = limits("rejected", 1.0, Some(reset));
    work.account = Some("work".into());
    gauge.set_usage(vec![work]);
    thread::sleep(A_FEW_CHECKS);

    // a core still on `work` until its next turn reports `work`'s limit:
    // with no switch, it is tried at once
    mica.says(account_limit("work", reset));
    mica.says(prompt());
    wait_for("the probe", || sent_lines(&mica).iter().any(is_probe));
    queue_where(&human, |q| states(q) == ["starting"]);

    // limited again on `work` (say the core had not moved yet): held, and
    // not tried again before `RETRY_AFTER`
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(account_limit("work", reset));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    thread::sleep(A_FEW_CHECKS);
    let probes = sent_lines(&mica).iter().filter(|line| is_probe(line)).count();
    assert_eq!(probes, 1, "no second try before the floor");
}

#[test]
fn a_limit_of_another_account_waits_while_the_active_one_is_rejected_or_is_its_own() {
    let (rig, gauge) = resumed(vec![], &[TABS, NOTES], quick_account_check);
    switch_account(&rig, "default");
    let (human, _session) = watching(&rig);
    let (_, tabs) = rig.start(&rig.client());
    announce(&tabs, TABS);
    let (_, notes) = rig.start(&rig.client());
    announce(&notes, NOTES);
    // the active `default` is rejected for an hour
    let reset = LocalTime::now().epoch + 3600;
    gauge.set_usage(vec![limits("rejected", 1.0, Some(reset))]);
    thread::sleep(A_FEW_CHECKS);

    // `work`'s limit, and `default`'s own: both held
    tabs.says(account_limit("work", reset));
    tabs.says(prompt());
    notes.says(account_limit("default", reset));
    notes.says(prompt());
    queue_where(&human, |q| states(q) == ["held", "held"]);
    thread::sleep(A_FEW_CHECKS);
    let probed = |mica: &Fake| sent_lines(mica).iter().any(is_probe);
    assert!(!probed(&tabs) && !probed(&notes), "the active account is rejected");

    // `default` allowed again: `work`'s limit is tried on the next tick;
    // `default`'s own waits for a figure observed since its hold
    let mut allowed = limits("allowed", 0.2, None);
    allowed.observed_at = LocalTime::now().epoch - 60;
    gauge.set_usage(vec![allowed]);
    wait_for("the probe", || probed(&tabs));
    thread::sleep(A_FEW_CHECKS);
    assert!(!probed(&notes), "its own account's limit waits for a newer figure");

    // a figure observed since then that rejects nothing: it is tried too
    let mut fresh = limits("allowed", 0.2, None);
    fresh.observed_at = LocalTime::now().epoch + 1;
    gauge.set_usage(vec![fresh]);
    wait_for("its probe", || probed(&notes));
}

/// a usage figure observed at `observed_at`, its weekly window rejected for
/// an hour, with `overage` (the extra usage) as given
fn weekly_out(observed_at: i64, overage: Value) -> Value {
    let resets = LocalTime::now().epoch + 3600;
    json!({"type":"usage-limits","source":"claude-subscription","observed_at":observed_at,
        "status":"rejected","resets_at":resets,"limiting_window":"seven_day",
        "windows":[{"name":"seven_day","status":"rejected","utilization":1.0,"resets_at":resets}],
        "overage":overage})
}

/// an agent of `TABS` held for its rejected window, then the figure
/// `figure(held)` reported, `held` the hold's epoch: the agent, once the
/// figure has been handled
fn held_then_told(figure: impl FnOnce(i64) -> Value) -> (Rig, Watcher, Fake) {
    let (rig, _gauge) = resumed(vec![], &[TABS], |_| {});
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    let held = LocalTime::now().epoch;
    mica.says(figure(held));
    (rig, human, mica)
}

#[test]
fn a_held_agent_is_tried_once_a_figure_since_its_hold_has_extra_usage_open() {
    // 151216: the weekly window out, the extra usage in use, or allowed
    for overage in [json!({"in_use": true}), json!({"status": "allowed", "in_use": false})] {
        let (_rig, human, mica) = held_then_told(|held| weekly_out(held + 1, overage.clone()));
        // no Go: the queue tries it of its own accord
        wait_for("the probe", || sent_lines(&mica).iter().any(is_probe));
        let trying = queue_where(&human, |q| states(q) == ["starting"]);
        assert_eq!(trying["entries"][0]["why"], "limited", "{overage}");
    }
}

#[test]
fn a_figure_from_before_the_hold_or_with_extra_usage_closed_lifts_nothing() {
    let before = |held: i64| weekly_out(held - 60, json!({"in_use": true}));
    let closed = |held: i64| weekly_out(held + 1, json!({"status": "rejected", "in_use": false}));
    for (what, figure) in [("before", &before as &dyn Fn(i64) -> Value), ("closed", &closed)] {
        let (_rig, _human, mica) = held_then_told(figure);
        thread::sleep(A_FEW_CHECKS);
        assert!(!sent_lines(&mica).iter().any(is_probe), "{what}: no try");
    }
}

#[test]
fn an_unknown_active_account_is_no_other_account() {
    // before the first read of the record nothing is another account's
    assert!(!accounts::known_other(None, "work"));
    assert!(!accounts::known_other(Some("work"), "work"));
    assert!(accounts::known_other(Some("default"), "work"));
}

#[test]
fn a_subscription_limit_with_no_account_waits_for_its_reset() {
    let (rig, _gauge) = resumed(vec![], &[TABS], quick_account_check);
    // `default` active and allowed: an older MICA's notice names no account
    switch_account(&rig, "default");
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    mica.says(window_limit(LocalTime::now().epoch + 3600));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    thread::sleep(A_FEW_CHECKS);
    assert!(!sent_lines(&mica).iter().any(is_probe), "no account: its reset");
}

#[test]
fn a_switch_to_the_limits_own_account_mid_hold_waits() {
    let (rig, gauge) = resumed(vec![], &[TABS], quick_account_check);
    switch_account(&rig, "default");
    let (human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    // both `default` and `work` rejected for an hour: `work`'s limit held
    let reset = LocalTime::now().epoch + 3600;
    let mut work = limits("rejected", 1.0, Some(reset));
    work.account = Some("work".into());
    gauge.set_usage(vec![work, limits("rejected", 1.0, Some(reset))]);
    thread::sleep(A_FEW_CHECKS);
    mica.says(account_limit("work", reset));
    mica.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);

    // to `work`, the limit's own account (still rejected): no try, now or
    // on a later tick
    switch_account(&rig, "work");
    thread::sleep(A_FEW_CHECKS);
    thread::sleep(A_FEW_CHECKS);
    assert!(!sent_lines(&mica).iter().any(is_probe), "its own account is rejected");
}

/// the accounts record read every 50 ms, not 3 s
fn quick_account_check(settings: &mut Settings) {
    settings.account_check = Duration::from_millis(50);
}

/// long enough for the record to be read again a few times
const A_FEW_CHECKS: Duration = Duration::from_millis(250);

#[test]
fn a_rejected_figure_whose_reset_has_passed_holds_nothing() {
    let gauge = FakeGauge::default();
    let past = LocalTime::now().epoch - 60;
    gauge.set_usage(vec![limits("rejected", 1.0, Some(past))]);
    let rig = resumed_by(
        &gauge,
        vec![book(TABS, AgentState::Working, ago(30))],
        &[TABS],
        |_| {},
    );
    wait_for("the start", || rig.spawned() == 1);
}

#[test]
fn an_old_store_agent_in_the_book_is_migrated_before_it_is_started_and_the_move_audited() {
    let log = tempfile::tempdir().unwrap();
    let root = booked(vec![book(TABS, AgentState::Working, ago(60))], &[TABS]);
    // an agent to the crate's migration: it has segments
    let old = root.path().join("ms/.microspace/convos").join(TABS);
    std::fs::create_dir_all(old.join("segments")).unwrap();
    let package = root.path().join("ms/tabs.agent-test");
    let audit = log.path().to_owned();
    let rig = gauged_over(&FakeGauge::default(), root, move |settings| {
        settings.audit_dir = Some(audit);
    });
    wait_for("the start", || rig.spawned() == 1);
    // moved by the time its MICA starts
    assert!(!old.exists(), "the old folder is gone");
    assert!(package.join("agent.json").is_file(), "the package is made");
    rig.shutdown();

    let moved: Vec<Value> = super::audit::of_kind(&super::audit::entries(log.path()), "agent")
        .into_iter()
        .filter(|entry| entry["event"] == "moved")
        .collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert_eq!(moved[0]["conversation"], json!(stamp(TABS)));
    assert_eq!(moved[0]["archived"], json!(false));
    assert!(moved[0]["to"].as_str().unwrap().ends_with("tabs.agent-test"), "{}", moved[0]);
}

const COMMS: &str = "2026-11-08-100000+1100-comms";

/// the agents waiting for a pacer slot, as a fresh client's `pacing` has
/// them (a held try's row stays `limited`, so it shows no `held: "pace"`,
/// which is for an idle row)
fn wanting(rig: &Rig) -> u32 {
    super::pacing::pacing_until(&rig.client(), |_| true)
        .wanting
        .unwrap_or(0)
}

/// an agent of `id` started on a client of its own, at its prompt
fn agent_of(rig: &Rig, id: &str) -> Fake {
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, id);
    mica
}

/// an agent in a turn
fn working(mica: &Fake) {
    mica.says(json!({"type":"title","activity":"working"}));
}

#[test]
fn a_switch_from_a_stopped_pacer_tries_the_held_agent_with_another_in_a_turn() {
    let (rig, gauge) = resumed(vec![], &[TABS, NOTES], |settings| {
        quick_account_check(settings);
        settings.pacing.policy = Some(microprotocol::pacing::Policy::Finish);
    });
    // on `work`, rejected for an hour: the pacer stops
    let reset = LocalTime::now().epoch + 3600;
    let mut work = limits("rejected", 1.0, Some(reset));
    work.account = Some("work".into());
    gauge.set_usage(vec![work.clone()]);
    switch_account(&rig, "work");
    let (human, _session) = watching(&rig);
    let notes = agent_of(&rig, NOTES);
    working(&notes);
    let tabs = agent_of(&rig, TABS);
    tabs.says(window_limit(reset));
    tabs.says(prompt());
    queue_where(&human, |q| states(q) == ["held"]);
    thread::sleep(A_FEW_CHECKS);

    // to `home`, barely used: its target at once, so with `NOTES` still in
    // its turn the held agent is tried
    let mut home = limits("allowed", 0.05, Some(reset));
    home.account = Some("home".into());
    gauge.set_usage(vec![work, home]);
    switch_account(&rig, "home");
    wait_for("the probe", || sent_lines(&tabs).iter().any(is_probe));
    queue_where(&human, |q| states(q) == ["starting"]);
    assert!(notes.received().is_empty(), "{:?}", notes.received());
}

#[test]
fn a_try_waits_its_rank_for_a_slot_and_the_coordinator_goes_at_one() {
    let (rig, gauge) = resumed(vec![], &[TABS, NOTES, COMMS], |settings| {
        settings.pacing.policy = Some(microprotocol::pacing::Policy::Economy);
        settings.pacing.coordinator = Some("ms".into());
    });
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    let (human, _session) = watching(&rig);
    // economy's one slot, `NOTES` in a turn in it
    let notes = agent_of(&rig, NOTES);
    working(&notes);
    // two limited agents, their resets past: their tries are due at once
    let tabs = agent_of(&rig, TABS);
    let comms = agent_of(&rig, COMMS);
    let past = LocalTime::now().epoch - 120;
    for mica in [&tabs, &comms] {
        mica.says(window_limit(past));
        mica.says(prompt());
    }
    // the coordinator's `comms` waits only at 0 slots: it goes
    wait_for("the coordinator's probe", || sent_lines(&comms).iter().any(is_probe));
    // `TABS` holds for a slot, queued still, and the next pumps (its prompt
    // again) try it no sooner
    wait_for("the hold", || wanting(&rig) == 1);
    tabs.says(prompt());
    thread::sleep(A_FEW_CHECKS);
    assert!(!sent_lines(&tabs).iter().any(is_probe), "no slot for TABS yet");
    assert_eq!(wanting(&rig), 1);
    queue_where(&human, |q| {
        q["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["stamp"] == stamp(TABS) && entry["state"] == "queued")
    });

    // `NOTES`'s turn ends and `comms`'s try starts its own: the grant tries
    // `TABS` as a direct write does
    comms.says(json!({"type":"title","activity":"working"}));
    comms.says(json!({"type":"title","activity":"idle"}));
    comms.says(prompt());
    notes.says(json!({"type":"title","activity":"idle"}));
    notes.says(prompt());
    wait_for("the probe", || sent_lines(&tabs).iter().any(is_probe));
    let snapshot = queue_where(&human, |q| {
        q["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["stamp"] == stamp(TABS) && entry["state"] == "starting")
    });
    assert!(!stamps(&snapshot).is_empty());
    // the hold ended: granted, `TABS` wants no slot once its turn shows
    tabs.says(json!({"type":"title","activity":"working"}));
    wait_for("the hold ended", || wanting(&rig) == 0);
}

/// economy's one slot taken by `NOTES` in a turn, and `TABS`'s try (its
/// reset past) held for it: its summary says so, and no probe went
fn a_held_try(rig: &Rig) -> (Fake, Fake) {
    let notes = agent_of(rig, NOTES);
    working(&notes);
    let tabs = agent_of(rig, TABS);
    tabs.says(window_limit(LocalTime::now().epoch - 120));
    tabs.says(prompt());
    wait_for("the hold", || wanting(rig) == 1);
    assert!(!sent_lines(&tabs).iter().any(is_probe));
    (tabs, notes)
}

fn economy(settings: &mut Settings) {
    settings.pacing.policy = Some(microprotocol::pacing::Policy::Economy);
}

#[test]
fn a_held_try_whose_limit_clears_leaves_the_queue_and_its_hold() {
    let (rig, gauge) = resumed(vec![], &[TABS, NOTES], economy);
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    let (human, _session) = watching(&rig);
    let (tabs, _notes) = a_held_try(&rig);
    tabs.says(json!({"type":"limit","limit":null}));
    queue_where(&human, |q| stamps(q).is_empty());
    wait_for("the hold released", || wanting(&rig) == 0);
    assert!(!sent_lines(&tabs).iter().any(is_probe));
}

/// the session's next pushed row that satisfies `wanted`, past any other line
fn row_where(watcher: &Watcher, session: &str, wanted: impl Fn(&Value) -> bool) -> Value {
    loop {
        if let Outbound::SessionUpdated {
            session: updated,
            summary,
        } = watcher.line()
        {
            if updated == session && wanted(&summary) {
                return summary;
            }
        }
    }
}

#[test]
fn a_window_limited_try_held_for_a_slot_reads_paused_by_pacer() {
    let (rig, gauge) = resumed(vec![], &[TABS, NOTES], economy);
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    let human = rig.client();
    let notes = agent_of(&rig, NOTES);
    working(&notes);
    let (tabs_session, tabs) = rig.start(&rig.client());
    announce(&tabs, TABS);
    tabs.says(window_limit(LocalTime::now().epoch - 120));
    tabs.says(prompt());
    // the pushed row says the hold, and `list` the same
    let row = row_where(&human, &tabs_session, |row| row["held"] == "pace");
    assert_eq!(row["state"], "limited", "{row}");
    assert_eq!(row["status"], "paused-by-pacer", "{row}");
    let row = super::mail::listed(&human, &tabs_session);
    assert_eq!(row["held"], "pace", "{row}");
    assert_eq!(row["status"], "paused-by-pacer", "{row}");
    // the slot frees: the try goes, and the row drops the hold
    notes.says(json!({"type":"title","activity":"idle"}));
    notes.says(prompt());
    let row = row_where(&human, &tabs_session, |row| row["held"].is_null());
    assert_ne!(row["status"], "paused-by-pacer", "{row}");
    wait_for("the probe", || sent_lines(&tabs).iter().any(is_probe));
}

/// economy's one slot taken by `NOTES` in a turn, and `TABS`, limited by
/// `limit`, sent mail: its probe is held for the slot in the pacer, with no
/// try of the queue's held; `TABS`'s row, as `list` gives it
fn a_held_mail_probe(limit: Value) -> Value {
    let (rig, gauge) = resumed(vec![], &[TABS, NOTES], |settings| {
        economy(settings);
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    });
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    let human = rig.client();
    let notes = agent_of(&rig, NOTES);
    working(&notes);
    let (tabs_session, tabs) = rig.start(&rig.client());
    announce(&tabs, TABS);
    tabs.says(limit);
    tabs.says(prompt());
    let mover = rig.mover(&human);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    wait_for("the probe held", || wanting(&rig) == 1);
    assert_eq!(super::mail::prompts(&tabs), 0, "the probe waits for the slot");
    assert!(!sent_lines(&tabs).iter().any(is_probe));
    super::mail::listed(&human, &tabs_session)
}

#[test]
fn a_window_limited_agent_held_by_its_mail_probe_alone_reads_no_hold() {
    // in `pacing.held` with no try of the queue's held: the entry the
    // queue's unhold leaves while a mail nudge still wants a slot
    let row = a_held_mail_probe(window_limit(LocalTime::now().epoch + 3600));
    assert!(row["held"].is_null(), "{row}");
    assert_eq!(row["state"], "limited", "{row}");
    assert_eq!(row["status"], "paused-till-reset", "{row}");
}

#[test]
fn a_credit_limited_agent_with_a_held_probe_reads_no_hold_and_paused_for_credit() {
    let credit = json!({"type":"limit","limit":{"kind":"credit","provider":"anthropic-opus"}});
    let row = a_held_mail_probe(credit);
    assert!(row["held"].is_null(), "{row}");
    assert_eq!(row["state"], "limited", "{row}");
    assert_eq!(row["status"], "paused-for-credit", "{row}");
}

#[test]
fn humans_go_past_a_held_try_sends_it_at_once_and_ends_its_hold() {
    let (rig, gauge) = resumed(vec![], &[TABS, NOTES], economy);
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    let (human, human_session) = watching(&rig);
    let (tabs, notes) = a_held_try(&rig);
    // `NOTES` still in its turn: the go doesn't wait for the slot
    request(&human, &human_session, go_to(TABS));
    wait_for("the probe", || sent_lines(&tabs).iter().any(is_probe));
    wait_for("the hold ended", || wanting(&rig) == 0);
    assert!(notes.received().is_empty(), "{:?}", notes.received());
}

/// a folder agent's package `<slug>.agent` in `ms`, for `id`'s stamp, last
/// active at `when`: its listing id (`<slug>.agent`) holds no stamp
fn package(root: &Path, slug: &str, id: &str, when: &str) {
    let package = root.join("ms").join(format!("{slug}.agent-test"));
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":stamp(id),"name":slug});
    std::fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"last-active":when});
    std::fs::write(package.join("conversation/meta.json"), meta.to_string()).unwrap();
}

#[test]
fn after_a_restart_mail_for_an_idle_package_agent_reaches_it_not_the_working_one() {
    // two agents of `ms`, both packages; comms is the newer, and was cut
    let root = booked(
        vec![
            book(COMMS, AgentState::Working, ago(60)),
            book(TABS, AgentState::Idle, ago(60)),
        ],
        &[],
    );
    package(root.path(), "comms", COMMS, "2026-11-08T10:00:00+11:00");
    package(root.path(), "tabs", TABS, "2026-11-05T10:00:00+11:00");
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    let rig = gauged_over(&FakeGauge::default(), root, |settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    });
    // the restart resumes comms alone, and it works
    wait_for("comms resumed", || rig.spawned() == 1);
    let comms = rig.fake(0);
    comms.says(prompt());
    wait_for("its carry-on", || !comms.received().is_empty());
    comms.says(json!({"type":"title","activity":"working"}));

    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    wait_for("tabs started for its mail", || rig.spawned() == 3);
    let tabs = rig.fake(2);
    let args = tabs.launch.args.join(" ");
    assert!(args.contains("tabs"), "started on {args}");
    announce(&tabs, TABS);
    tabs.says(prompt());
    wait_for("tabs nudged", || super::mail::prompts(&tabs) == 1);

    // the working one is never nudged with its neighbour's mail
    comms.says(json!({"type":"title","activity":"idle"}));
    comms.says(prompt());
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(super::mail::prompts(&comms), 0, "{:?}", comms.received());
    assert_eq!(rig.spawned(), 3, "no other start");
}

/// a harness over a book with `tabs` cut mid-turn, its mail folder, the
/// audit log in `log`, and the window rejected for an hour when `held`
fn cut_with_mail(log: &Path, held: bool) -> (Rig, FakeGauge) {
    cuts_with_mail(log, held, &[TABS])
}

/// the same, with every one of `ids` cut off
fn cuts_with_mail(log: &Path, held: bool, ids: &[&str]) -> (Rig, FakeGauge) {
    let gauge = FakeGauge::default();
    if held {
        let resets = LocalTime::now().epoch + 3600;
        gauge.set_usage(vec![limits("rejected", 1.0, Some(resets))]);
    }
    let cut = ids.iter().map(|id| book(id, AgentState::Working, ago(10))).collect();
    let root = booked(cut, ids);
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    let dir = log.to_owned();
    let rig = gauged_over(&gauge, root, move |settings| {
        settings.audit_dir = Some(dir);
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    });
    (rig, gauge)
}

/// the one `resume-queue` record, once written: it lists `tabs` as resumed
fn recorded_resumed(log: &Path) {
    wait_for("the report", || resume_queues(log).len() == 1);
    let queue = &resume_queues(log)[0];
    let resumed = queue["resumed"].as_array().unwrap();
    assert_eq!(resumed.len(), 1, "{queue}");
    assert_eq!(resumed[0], "ms/tabs", "{queue}");
}

#[test]
fn a_cut_agent_with_waiting_mail_is_resumed_by_the_queue_and_recorded() {
    let log = tempfile::tempdir().unwrap();
    let (rig, _gauge) = cut_with_mail(log.path(), false);
    // the queue starts it as the harness starts, before any mail
    wait_for("tabs resumed", || rig.spawned() == 1);
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(rig.spawned(), 2, "the mail goes to the resumed one");
    recorded_resumed(log.path());
}

#[test]
fn a_cut_agent_mail_starts_while_the_queue_is_held_stays_in_it_and_is_recorded() {
    // 234044: at a relaunch the queue was held, waiting mail started the
    // cut agents first, and they left the queue with no word in the record
    let log = tempfile::tempdir().unwrap();
    let (rig, _gauge) = cut_with_mail(log.path(), true);
    let (human, _) = watching(&rig);
    let held = queue_where(&human, |q| q["reason"] == "rejected");
    assert_eq!(stamps(&held), [stamp(TABS)]);
    assert_eq!(rig.spawned(), 0);

    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    wait_for("tabs started for its mail", || rig.spawned() == 2);
    // it stays in the queue, starting, until its turn has run
    let starting = queue_where(&human, |q| states(q) == ["starting"]);
    assert_eq!(stamps(&starting), [stamp(TABS)]);
    recorded_resumed(log.path());

    // it is given the carry-on, as the queue's own start would have
    let tabs = rig.fake(1);
    announce(&tabs, TABS);
    tabs.says(prompt());
    wait_for("its carry-on", || {
        sent_lines(&tabs)
            .iter()
            .any(|line| line["text"] == "Carry on with what you were doing.")
    });
    takes_a_turn(&tabs);
    let done = queue_where(&human, |q| q["entries"].as_array().is_none_or(Vec::is_empty));
    assert!(done["entries"].as_array().is_none_or(Vec::is_empty));
}

#[test]
fn a_resumed_agent_then_held_for_its_limit_is_recorded_once_as_held() {
    // 014121: the record listed an agent as both resumed and held; `notes`
    // waits in the queue, so the record is written once it starts
    let log = tempfile::tempdir().unwrap();
    let (rig, gauge) = cuts_with_mail(log.path(), true, &[TABS, NOTES]);
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["reason"] == "rejected");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    wait_for("tabs started for its mail", || rig.spawned() == 2);
    let tabs = rig.fake(1);
    announce(&tabs, TABS);
    // its try meets a limit: the limited entry takes over, held
    tabs.says(window_limit(LocalTime::now().epoch + 3600));
    tabs.says(prompt());
    queue_where(&human, |q| {
        q["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["why"] == "limited" && entry["state"] == "held")
    });
    assert!(resume_queues(log.path()).is_empty(), "notes still waits");
    gauge.set_usage(vec![]);
    wait_for("the report", || resume_queues(log.path()).len() == 1);
    let queue = &resume_queues(log.path())[0];
    assert_eq!(queue["resumed"], json!(["ms/notes"]), "{queue}");
    assert_eq!(queue["held"], json!([{"agent": "ms/tabs", "reason": "rejected"}]), "{queue}");
}

#[test]
fn a_cut_agent_held_for_the_cap_that_mail_starts_stays_in_the_queue() {
    // 234044: a slot frees and its mail starts it before the next pump; the
    // mail is let past the cap here, so the start is not left to a race
    let others: Vec<String> = (0..CAP)
        .map(|n| format!("2026-11-{:02}-110000+1100-other{n}", n + 1))
        .collect();
    let mut ids: Vec<&str> = others.iter().map(String::as_str).collect();
    ids.push(TABS);
    let root = booked(vec![book(TABS, AgentState::Working, ago(10))], &ids);
    let convos = root.path().join("ms/.microspace/convos");
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    microharness_convos::lock::accept_program_prefix("macroharness_core-");
    let _locks: Vec<_> = others.iter().map(|id| hold(&convos.join(id))).collect();
    let log = tempfile::tempdir().unwrap();
    let dir = log.path().to_owned();
    let rig = gauged_over(&FakeGauge::default(), root, move |settings| {
        settings.audit_dir = Some(dir);
        settings.mail_prompts = true;
        settings.mail_starts_capped = false;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    });
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "cap");
    assert_eq!(rig.spawned(), 0);

    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    wait_for("tabs started for its mail", || rig.spawned() == 2);
    let starting = queue_where(&human, |q| states(q) == ["starting"]);
    assert_eq!(stamps(&starting), [stamp(TABS)]);
    // the record, written as the queue settled before the mail, has it held
    let queue = &resume_queues(log.path())[0];
    assert_eq!(queue["held"], json!([{"agent": "ms/tabs", "reason": "cap"}]), "{queue}");
}

/// tabs, standing (not cut, no lines), held for the cap, then started for
/// its mail: the queue shows it starting; the watcher, tabs's MICA, and the
/// locks that fill the cap
fn uncut_agent_started_by_mail(
    starting_limit: Duration,
) -> (Rig, Watcher, Fake, Vec<microharness_convos::Lock>) {
    agent_started_by_mail(starting_limit, false)
}

/// as `uncut_agent_started_by_mail`, but `cut`: tabs was working when MICA
/// went down (a book entry, not standing)
fn agent_started_by_mail(
    starting_limit: Duration,
    cut: bool,
) -> (Rig, Watcher, Fake, Vec<microharness_convos::Lock>) {
    let others: Vec<String> = (0..CAP)
        .map(|n| format!("2026-11-{:02}-110000+1100-other{n}", n + 1))
        .collect();
    let mut ids: Vec<&str> = others.iter().map(String::as_str).collect();
    ids.push(TABS);
    let root = if cut {
        booked(vec![book(TABS, AgentState::Working, ago(10))], &ids)
    } else {
        let root = booked(vec![], &ids);
        std::fs::write(
            root.path().join("ms/.microspace/config.toml"),
            "[agents]\nstanding = [\"tabs\"]\n",
        )
        .unwrap();
        root
    };
    let convos = root.path().join("ms/.microspace/convos");
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    microharness_convos::lock::accept_program_prefix("macroharness_core-");
    let locks: Vec<_> = others.iter().map(|id| hold(&convos.join(id))).collect();
    let rig = gauged_over(&FakeGauge::default(), root, move |settings| {
        settings.mail_prompts = true;
        settings.mail_starts_capped = false;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
        settings.starting_limit = starting_limit;
        // the fakes never exit: no long wait for them at the end
        settings.stop_timeout = Duration::from_millis(100);
        settings.shutdown_timeout = Duration::from_millis(100);
    });
    let (human, _) = watching(&rig);
    queue_where(&human, |q| q["entries"][0]["reason"] == "cap");
    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    wait_for("tabs started for its mail", || rig.spawned() == 2);
    queue_where(&human, |q| states(q) == ["starting"]);
    let mica = (0..rig.spawned())
        .map(|n| rig.fake(n))
        .find(|fake| fake.launch.args.iter().any(|arg| arg.contains(stamp(TABS))))
        .expect("tabs's MICA");
    (rig, human, mica, locks)
}

/// 050315: the log says `resume: AGENT: left the queue: WHY`, where `why`
/// is the start of the reason (the format is `Item::tell`'s)
fn said_left_the_queue(why: &str) {
    let wanted = format!("left the queue: {why}");
    said(&wanted, |seen| {
        seen.iter()
            .any(|line| line.starts_with("resume: ") && line.contains(&wanted))
    });
}

/// 175801: waits until the notes the hub has written so far satisfy `ok`
/// (the hub writes a note after the listing a test waits on, so a single
/// read can come too early); on a timeout it prints every note seen
fn said(what: &str, ok: impl Fn(&[String]) -> bool) {
    let mut seen = Vec::<String>::new();
    let until = Instant::now() + WAIT;
    loop {
        seen.extend(crate::hub::resuming::take_resume_notes());
        if ok(&seen) {
            return;
        }
        assert!(
            Instant::now() < until,
            "timed out waiting for {what}: {seen:#?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_agent_started_for_its_mail_leaves_the_queue_once_it_is_working() {
    // 002753: its first turn is the mail's; no line of the human's waits on it
    let (_rig, human, mica, _locks) = uncut_agent_started_by_mail(Settings::DEFAULT_STARTING_LIMIT);
    mica.says(json!({"type":"title","activity":"working"}));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    said_left_the_queue("started and working");
}

#[test]
fn an_agent_started_for_its_mail_that_goes_idle_with_nothing_to_hand_in_says_so() {
    // 050315
    let (_rig, human, mica, _locks) = uncut_agent_started_by_mail(Settings::DEFAULT_STARTING_LIMIT);
    mica.says(json!({"type":"title","activity":"idle"}));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    said_left_the_queue("started, nothing to hand in");
}

#[test]
fn an_agent_started_for_its_mail_that_reaches_an_approval_says_a_limit_took_over() {
    // 050315
    let (_rig, human, mica, _locks) = uncut_agent_started_by_mail(Settings::DEFAULT_STARTING_LIMIT);
    mica.says(json!({"type":"title","activity":"approval"}));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    said_left_the_queue("a limit took over");
}

#[test]
fn a_cut_agent_started_for_its_mail_whose_turn_ran_says_so_when_it_leaves() {
    // 050315: at its prompt the carry-on goes in, and the turn ends
    let (_rig, human, mica, _locks) = agent_started_by_mail(Duration::from_millis(600), true);
    mica.says(prompt());
    wait_for("the carry-on", || !mica.received().is_empty());
    mica.says(json!({"type":"title","activity":"idle"}));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    said_left_the_queue("its turn ran");
}

#[test]
fn an_agent_started_for_its_mail_that_says_nothing_leaves_at_the_starting_limit() {
    // 002753: no state from its MICA, so none of the states that end a start
    let (_rig, human, _mica, _locks) = uncut_agent_started_by_mail(Duration::from_millis(300));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    said_left_the_queue("still starting after");
}

#[test]
fn a_cut_agent_started_for_its_mail_that_stays_working_leaves_once_its_carry_on_is_taken() {
    // 111434: it lingered, "started for its mail: kept in the queue", for
    // as long as the turn ran
    let (_rig, human, mica, _locks) =
        agent_started_by_mail(Settings::DEFAULT_STARTING_LIMIT, true);
    // at its prompt the carry-on goes in; its turn then runs on and on
    mica.says(prompt());
    wait_for("the carry-on", || !mica.received().is_empty());
    mica.says(json!({"type":"title","activity":"working"}));
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
    said_left_the_queue("started and working");
}

#[test]
fn a_cut_agent_started_for_its_mail_that_says_nothing_leaves_at_the_starting_limit() {
    // 111434: no state from its MICA, and lines waiting: it stayed for good
    let (_rig, human, _mica, _locks) = agent_started_by_mail(Duration::from_millis(300), true);
    queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
}

#[test]
fn mail_for_an_agent_whose_package_was_copied_starts_neither_copy() {
    let root = booked(vec![], &[]);
    package(root.path(), "tabs", TABS, "2026-11-05T10:00:00+11:00");
    // a copy: another folder with tabs's stamp, so both are copies (mitp 7.0.0)
    let copy = root.path().join("ms/tabs-copy.agent-test");
    std::fs::create_dir_all(copy.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":stamp(TABS),"name":"tabs"});
    std::fs::write(copy.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-09T10:00:00+11:00"});
    std::fs::write(copy.join("conversation/meta.json"), meta.to_string()).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    let rig = gauged_over(&FakeGauge::default(), root, |settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
    });

    let a = rig.client();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    // its mail goes as mail for no known agent does: a new agent, never a copy
    wait_for("an agent started for its mail", || rig.spawned() == 2);
    let args = rig.fake(1).launch.args.join(" ");
    assert!(!args.contains("tabs") && !args.contains("copy"), "started on {args}");
}

#[test]
fn the_record_names_each_agent_by_its_mail_code_learnt_after_its_start() {
    // 014121: the folder `ms`, its mail code `code`; economy's slots, so
    // not all start before the mover's first report, and the record (written
    // once none waits to start) names each by its code
    let log = tempfile::tempdir().unwrap();
    let gauge = FakeGauge::default();
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    let ids = [TABS, NOTES, DOCS];
    let cut = ids.iter().map(|id| book(id, AgentState::Working, ago(10))).collect();
    let root = booked(cut, &ids);
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    let dir = log.path().to_owned();
    let rig = gauged_over(&gauge, root, move |settings| {
        settings.audit_dir = Some(dir);
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::ZERO;
        economy(settings);
    });
    wait_for("a first start", || rig.spawned() >= 1);
    let a = rig.client();
    let mover = rig.mover(&a);
    mover.says(json!({"type":"microboxes","microboxes":[{
        "path":rig.root.path().join("ms").display().to_string(),"address":"code","state":"ok",
        "waiting":0,"held":0,"inbox":0,"inbox_messages":[]}]}));
    std::thread::sleep(Duration::from_millis(200));
    assert!(rig.spawned() < 3, "one waits for a slot");
    assert!(resume_queues(log.path()).is_empty(), "one still waits");

    for at in 0..3 {
        wait_for("the next start", || rig.spawned() > at);
        let fake = rig.fake(at);
        fake.says(prompt());
        takes_a_turn(&fake);
    }
    wait_for("the report", || resume_queues(log.path()).len() == 1);
    let queue = &resume_queues(log.path())[0];
    let mut resumed: Vec<&str> = queue["resumed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    resumed.sort_unstable();
    assert_eq!(resumed, ["code/docs", "code/notes", "code/tabs"], "{queue}");
}

/// a limit notice for the hold texts: Claude's 5-hour window, on `account`
fn limit_notice(account: Option<&str>, resets_at: Option<i64>) -> LimitNotice {
    serde_json::from_value(json!({
        "kind": "window",
        "source": "claude-subscription",
        "account": account,
        "window": "five_hour",
        "resets_at": resets_at,
    }))
    .unwrap()
}

#[test]
fn a_hold_on_another_accounts_limit_says_so_with_its_limit_and_reset() {
    // 014120: a stale limit on anthropic2, tried on the active account,
    // was held "on the same account before its reset"
    let now = LocalTime::now().epoch;
    let reset = now + 2 * 3600;
    let until = crate::hub::limits::until_text(reset, now);
    let notice = limit_notice(Some("anthropic2"), Some(reset));

    // what the hub works out: active `default`, the limit anthropic2's
    let other = resuming::limit_off_account(Some("default"), &notice);
    assert!(other);
    assert!(!resuming::limit_off_account(Some("anthropic2"), &notice));
    assert!(!resuming::limit_off_account(None, &notice), "not before the first read");
    assert!(!resuming::limit_off_account(Some("default"), &limit_notice(None, Some(reset))));

    let text = resuming::held_again_text(false, &notice, other, now);
    assert!(!text.contains("same account"), "{text}");
    assert!(text.contains("its try did nothing"), "{text}");
    assert!(text.contains("anthropic2") && text.contains("not the active one"), "{text}");
    assert!(text.contains("5-hour window") && text.contains(&until), "{text}");

    // on the active account: named, and not called another's
    let text = resuming::held_again_text(true, &notice, false, now);
    assert!(text.contains("its try was limited"), "{text}");
    assert!(text.contains("anthropic2") && !text.contains("not the active"), "{text}");
    assert!(text.contains(&until), "{text}");

    // no account named, no reset given
    let text = resuming::held_again_text(false, &limit_notice(None, None), false, now);
    assert!(text.contains("no account named") && text.contains("no reset given"), "{text}");

    // 123640: the base account, stored `default`, is shown as `anthropic1` (mitp 8.10.0)
    let text = resuming::held_again_text(false, &limit_notice(Some("default"), Some(reset)), true, now);
    assert!(text.contains("(account anthropic1, not the active one)"), "{text}");
    assert!(!text.contains("default"), "{text}");
}

#[test]
fn a_stale_rejected_figure_gets_one_held_agent_tried_on_the_queues_check_without_mail() {
    // 044714: no mail, no request, so the figure would never refresh
    let gauge = FakeGauge::default();
    let reset = LocalTime::now().epoch + 3600;
    let mut stale = limits("rejected", 1.0, Some(reset));
    stale.observed_at -= 660;
    gauge.set_usage(vec![stale]);
    let rig = resumed_by(&gauge, vec![], &[TABS], |settings| {
        settings.pacing.policy = Some(microprotocol::pacing::Policy::Finish);
    });
    let (_human, _session) = watching(&rig);
    let (_, mica) = rig.start(&rig.client());
    announce(&mica, TABS);
    mica.says(window_limit(reset));
    mica.says(prompt());
    wait_for("the try", || probes(&mica) == 1);

    // still rejected: limited again, and no second try within the wait
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(window_limit(reset));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    thread::sleep(Duration::from_millis(3500));
    assert_eq!(probes(&mica), 1, "one try per wait");
}

#[test]
fn a_stale_rejected_figure_gets_one_try_across_the_queue_not_one_each() {
    // 044714: one probe per wait across the queue, so the second held agent
    // (no floor of its own) is not tried within the wait either
    let gauge = FakeGauge::default();
    let reset = LocalTime::now().epoch + 3600;
    let mut stale = limits("rejected", 1.0, Some(reset));
    stale.observed_at -= 660;
    gauge.set_usage(vec![stale]);
    let rig = resumed_by(&gauge, vec![], &[TABS, NOTES], |settings| {
        settings.pacing.policy = Some(microprotocol::pacing::Policy::Finish);
    });
    let (_human, _session) = watching(&rig);
    let held: Vec<Fake> = [TABS, NOTES]
        .iter()
        .map(|id| {
            let (_, mica) = rig.start(&rig.client());
            announce(&mica, id);
            mica.says(window_limit(reset));
            mica.says(prompt());
            mica
        })
        .collect();
    let tries = || held.iter().map(probes).sum::<usize>();
    wait_for("the try", || tries() >= 1);

    // the one tried is still rejected: limited again, at its prompt
    let tried = held.iter().find(|mica| probes(mica) == 1).unwrap();
    tried.says(json!({"type":"title","activity":"working"}));
    tried.says(window_limit(reset));
    tried.says(json!({"type":"title","activity":"idle"}));
    tried.says(prompt());
    thread::sleep(Duration::from_millis(3500));
    assert_eq!(tries(), 1, "one try per wait, across the queue");
}

#[test]
fn a_harness_with_a_heat_reading_writes_the_heat_log_each_minute() {
    let gauge = FakeGauge::default();
    gauge.set_level(Some(1));
    let rig = resumed_by(&gauge, vec![], &[TABS], |settings| settings.thermal = true);
    let dir = rig.root.path().join("state/thermal");
    let logged = || {
        std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.file_name().to_string_lossy().ends_with(".jsonl"))
                    .count()
            })
            .unwrap_or(0)
    };
    wait_for("the heat log", || logged() > 0);
    // a second line is no new file; the lock stays held with the harness
    assert!(dir.join(".writer.lock").exists());
    drop(rig);
}

#[test]
fn an_agent_waiting_in_the_resume_queue_is_not_archived_by_another() {
    const BOSS: &str = "2026-11-13-080000+1100-boss";
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(60))],
        &[TABS, BOSS],
        |settings| settings.resume = Resume::Ask,
    );
    let (human, _) = watching(&rig);
    assert_eq!(states(&queue(&human)), ["held"]);

    let (_, boss) = rig.start(&rig.client());
    announce(&boss, BOSS);
    let name = &TABS[23..];
    boss.says(json!({"type":"archive-conversation","req":"a1","agent":name}));
    let said = super::starting::answer(&boss, "a1");
    assert_eq!(said["type"], "tool-answer", "{said}");
    assert_eq!(said["ok"], false, "{said}");
    assert!(
        said["detail"].as_str().unwrap().contains("about to resume"),
        "{said}"
    );
    assert!(rig.archiver.calls().is_empty());
}

/// 145316: a rig that resumes an idle agent on `TABS`, with mail on and a short settle
fn resumed_idle_with_mail(
    tweak: impl FnOnce(&mut Settings),
) -> (Rig, FakeGauge, Watcher, Fake, Fake) {
    // an idle agent with nothing to hand in starts as a standing one
    let root = booked(Vec::new(), &[TABS]);
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    std::fs::write(
        root.path().join("ms/.microspace/config.toml"),
        "[agents]\nstanding = [\"tabs\"]\n",
    )
    .unwrap();
    let gauge = FakeGauge::default();
    let rig = gauged_over(&gauge, root, |settings| {
        settings.mail_prompts = true;
        settings.lock_check = Duration::from_millis(50);
        settings.mail_timing.settle = Duration::from_millis(300);
        settings.mail_timing.backoff = vec![Duration::from_millis(300), Duration::from_millis(600)];
        tweak(settings);
    });
    wait_for("the start", || rig.spawned() == 1);
    let mica = rig.fake(0);
    announce(&mica, TABS);
    let human = rig.client();
    let mover = rig.mover(&human);
    (rig, gauge, human, mover, mica)
}

/// 145316: after a restart, an idle agent resumed through the queue with its mail posted while
/// MICA still starts, and the settle time gone by, is nudged at its first prompt
#[test]
fn mail_posted_while_a_resumed_idle_agent_starts_nudges_at_its_first_prompt() {
    let (rig, _gauge, human, mover, mica) = resumed_idle_with_mail(|_| {});
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    human.settle();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(super::mail::prompts(&mica), 0, "not at its prompt yet");
    mica.says(prompt());
    wait_for("the nudge at the first prompt", || super::mail::prompts(&mica) == 1);
}

/// 145316: the same, with the pacer holding the first prompt (the subscription's window
/// rejected): the nudge goes when the window opens and a slot is free
#[test]
fn a_resumed_idle_agents_nudge_held_by_the_pacer_goes_when_a_slot_frees() {
    let (rig, gauge, human, mover, mica) = resumed_idle_with_mail(|settings| {
        settings.pacing.policy = Some(microprotocol::pacing::Policy::Finish);
    });
    gauge.set_usage(vec![limits("rejected", 1.0, Some(LocalTime::now().epoch + 3600))]);
    rig.report(&mover, &[("m1.md", Some(TABS))], None);
    human.settle();
    std::thread::sleep(Duration::from_millis(600));
    mica.says(prompt());
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(super::mail::prompts(&mica), 0, "held by the pacer");
    gauge.set_usage(vec![limits("allowed", 0.1, None)]);
    // the grant runs on the pacer's minute tick; a pacing change runs it now
    human.send(json!({"type":"pacing-set","policy":"finish"}));
    wait_for("the nudge once a slot is free", || super::mail::prompts(&mica) == 1);
}

#[test]
fn a_red_alert_holds_the_resume_queue_and_marks_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("red-alert.toml");
    std::fs::write(
        &record,
        "topic = \"the cap\"\nstarted = \"2026-12-15T22:19:00+08:00\"\nby = \"human\"\n",
    )
    .unwrap();
    let file = record.clone();
    let (rig, _gauge) = resumed(
        vec![book(TABS, AgentState::Working, ago(60))],
        &[TABS],
        move |settings| settings.red_alert_file = Some(file),
    );
    wait_for("the mark", || {
        Remembered::read(rig.root.path())
            .unwrap()
            .stops
            .iter()
            .any(|stop| stop.stamp == stamp(TABS))
    });
    assert_eq!(rig.spawned(), 0, "the alert holds the start");
    // ending the alert lets nobody go: the mark still holds the start
    std::fs::remove_file(&record).unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(rig.spawned(), 0, "the mark holds the start after the end");
}
