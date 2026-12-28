//! Who comes back on reopening (item 034624, revising 123420): an agent
//! that was mid-turn, one kept awake, and one idle with running shells;
//! any other agent open when the last harness stopped stays inactive,
//! asleep or not, after a quit or a crash; a run file an older maha wrote
//! (`asleep`, `restoring`) still reads.

use microprotocol::agents::{Stop, StopState};
use macroharness_sessions::viewer::RememberedStop;

use super::super::super::run_notes::RunFile;
use super::*;

/// the last run's file at `root`, as an older maha wrote it: `live` agents
/// of `ms` (id, asleep), quit or crashed, restoring or not
fn last_run(root: &Path, live: &[(&str, bool)], quit: bool, restoring: bool) {
    let live: Vec<Value> = live
        .iter()
        .map(|(id, asleep)| json!({"microspace":"ms","stamp":stamp(id),"asleep":asleep}))
        .collect();
    let mut file = json!({"started":"2026-11-29 09:00:00+08:00","live":live,"restoring":restoring});
    if quit {
        file["quit_at"] = json!("2026-11-29 17:46:12+08:00");
    }
    std::fs::write(RunFile::file(root), file.to_string()).unwrap();
}

/// conversation `id` of `ms` under `root`, kept awake (`/stay-awake`)
fn kept_awake(root: &Path, id: &str) {
    std::fs::write(
        root.join("ms/.microspace/convos").join(id).join("meta.json"),
        json!({"format":"mica-conversation-meta","version":2,
               "last-active":"2026-11-19T10:00:00+11:00","stay-awake":true})
        .to_string(),
    )
    .unwrap();
}

/// this run's `live` stamps, as its file keeps them
fn live_now(rig: &Rig) -> Vec<String> {
    RunFile::read(rig.root.path())
        .map(|run| run.live.into_iter().map(|agent| agent.stamp).collect())
        .unwrap_or_default()
}

/// each entry's reason, in the snapshot's order
fn whys(snapshot: &Value) -> Vec<String> {
    snapshot["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["why"].as_str().unwrap().to_owned())
        .collect()
}

/// a `hello` naming `features`
fn hello(features: &[&str]) -> Value {
    json!({"type":"hello","protocol":2,"version":"t","features":features})
}

/// the `pause` answers a MICA was sent
fn pauses(mica: &Fake) -> usize {
    sent_lines(mica).iter().filter(|line| line["type"] == "pause").count()
}

#[test]
fn an_idle_agent_open_at_the_quit_or_the_crash_stays_inactive_asleep_or_not() {
    for (quit, restoring) in [(true, false), (false, false), (false, true)] {
        let root = booked(vec![], &[TABS, NOTES]);
        last_run(root.path(), &[(TABS, false), (NOTES, true)], quit, restoring);
        let rig = gauged_over(&FakeGauge::default(), root, |_| {});
        let (human, _) = watching(&rig);
        queue_where(&human, |q| q["entries"].as_array().unwrap().is_empty());
        thread::sleep(A_FEW_CHECKS);
        assert_eq!(rig.spawned(), 0, "quit {quit}, restoring {restoring}");
        wait_for("live, empty", || live_now(&rig).is_empty());
    }
}

#[test]
fn a_kept_awake_agent_comes_back_standing_and_awake_open_at_the_quit_or_not() {
    let root = booked(vec![], &[TABS, NOTES]);
    for id in [TABS, NOTES] {
        kept_awake(root.path(), id);
    }
    // TABS open and asleep at the quit; NOTES not open
    last_run(root.path(), &[(TABS, true)], true, false);
    let rig = gauged_over(&FakeGauge::default(), root, |settings| {
        settings.resume = Resume::Ask;
    });
    let (human, session) = watching(&rig);
    let held = queue(&human);
    assert_eq!(whys(&held), ["standing", "standing"]);
    let mut queued = stamps(&held);
    queued.sort();
    assert_eq!(queued, [stamp(TABS), stamp(NOTES)]);

    request(&human, &session, json!({"type":"resume-go"}));
    wait_for("both starts", || rig.spawned() == 2);
    let micas: Vec<Fake> = (0..2).map(|at| rig.fake(at)).collect();
    for mica in &micas {
        let id = mica.launch.args[0].clone();
        mica.says(hello(&["pause", "unpause", "stay-awake"]));
        announce(mica, &id);
        mica.says(prompt());
    }
    thread::sleep(A_FEW_CHECKS);
    for mica in &micas {
        assert_eq!(pauses(mica), 0, "{:?} stays awake", mica.launch.args);
    }
}

#[test]
fn a_cut_agent_comes_back_mid_turn_and_a_stopped_or_idle_one_does_not() {
    let root = booked(
        vec![book(TABS, AgentState::Working, ago(60))],
        &[TABS, NOTES, DOCS],
    );
    let mut remembered = Remembered::read(root.path()).unwrap();
    remembered.stops = vec![RememberedStop {
        microspace: "ms".into(),
        stamp: stamp(NOTES).into(),
        stop: Stop {
            state: StopState::Stopped,
            by: "ms/2026-11-01-100000+1100".into(),
            at: "2026-11-29 10:00:00+11:00".into(),
                cause: String::new(),
        },
    }];
    remembered.save(root.path()).unwrap();
    last_run(root.path(), &[(TABS, false), (NOTES, false), (DOCS, false)], true, false);
    let rig = gauged_over(&FakeGauge::default(), root, |settings| {
        settings.resume = Resume::Ask;
    });
    let (human, _) = watching(&rig);
    let held = queue(&human);
    assert_eq!(stamps(&held), [stamp(TABS)]);
    assert_eq!(whys(&held), ["mid-turn"]);
}
