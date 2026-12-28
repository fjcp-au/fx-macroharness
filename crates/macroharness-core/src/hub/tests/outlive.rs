//! An agent that is standing or kept awake outlives its last watcher
//! (175802): a `detach` or a dropped client that leaves it with no watcher
//! ends a plain agent (`last-watcher-left`) but not these two; only a `stop`
//! ends them.

use super::keepawake::FakeAwake;
use super::mail::listed;
use super::*;

const TABS: &str = "2026-11-05-100000+1100-tabs";

/// a root whose microspace `ms` has the conversation `TABS`, standing by
/// its config when `standing`, and kept awake by its `meta.json` when `awake`
fn root_with(standing: bool, awake: bool) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let dir = root.path().join("ms/.microspace/convos").join(TABS);
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = json!({"format":"mica-conversation-meta","version":2,
                          "last-active":"2026-11-19T10:00:00+11:00"});
    if awake {
        meta["stay-awake"] = json!(true);
    }
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    if standing {
        std::fs::write(
            root.path().join("ms/.microspace/config.toml"),
            "[agents]\nstanding = [\"tabs\"]\n",
        )
        .unwrap();
    }
    root
}

/// a rig that has started `TABS` by itself (it is standing or kept awake),
/// with a client `a` attached to its session;
/// `awake`: MICA tells the hub it is kept awake, as it does at its start
/// (`meta-changed`; the `meta.json` only gets the agent started)
fn started(
    root: tempfile::TempDir,
    grace: Duration,
    awake: bool,
) -> (Rig, Watcher, String, Fake) {
    let rig = Rig::gauged(
        root,
        |settings| {
            settings.state_dir = settings.root.join("state");
            settings.grace = grace;
        },
        Some(Box::new(FakeAwake::default())),
    );
    wait_for("the start", || rig.spawned() == 1);
    let mica = rig.fake(0);
    mica.says(prompt());
    if awake {
        mica.says(json!({"type":"meta-changed","stay_awake":true}));
    }
    let a = rig.client();
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } =
        a.until(|line| matches!(line, Outbound::Sessions { .. }))
    else {
        unreachable!()
    };
    let session = sessions
        .iter()
        .find(|info| info.session != "resume" && info.summary.is_some())
        .map(|info| info.session.clone())
        .expect("the agent's session is listed");
    if awake {
        wait_for("the kept-awake mark", || {
            listed(&a, &session)["stay_awake"] == true
        });
    }
    a.attach(&session);
    (rig, a, session, mica)
}

/// how many watchers the listing gives the session
fn watchers(a: &Watcher, session: &str) -> usize {
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } =
        a.until(|line| matches!(line, Outbound::Sessions { .. }))
    else {
        unreachable!()
    };
    sessions
        .iter()
        .find(|info| info.session == session)
        .map_or(usize::MAX, |info| info.watchers)
}

fn detach_the_last(a: &Watcher, session: &str) {
    a.send(json!({"type":"detach","session":session}));
    a.until(|line| matches!(line, Outbound::Detached { .. }));
}

#[test]
fn a_kept_awake_agent_survives_its_last_detach() {
    let (rig, a, session, mica) = started(root_with(false, true), Duration::from_secs(30), true);
    detach_the_last(&a, &session);
    a.quiet();
    assert!(!mica.closed());
    assert_eq!(watchers(&a, &session), 0, "still listed, with no watcher");
    drop(rig);
}

#[test]
fn a_standing_agent_survives_its_last_detach() {
    let (rig, a, session, mica) = started(root_with(true, false), Duration::from_secs(30), false);
    detach_the_last(&a, &session);
    a.quiet();
    assert!(!mica.closed());
    assert_eq!(watchers(&a, &session), 0);
    assert_eq!(listed(&a, &session)["standing"], true);
    drop(rig);
}

#[test]
fn a_kept_awake_agent_survives_its_last_clients_drop() {
    let grace = Duration::from_millis(300);
    let (rig, a, session, mica) = started(root_with(false, true), grace, true);
    let b = rig.client();
    a.0.input.lose();
    // past the grace period the client is gone, and the agent runs on
    wait_for("the drop", || watchers(&b, &session) == 0);
    assert!(!mica.closed());
    drop(rig);
}

#[test]
fn a_standing_agent_survives_its_last_clients_drop() {
    let grace = Duration::from_millis(300);
    let (rig, a, session, mica) = started(root_with(true, false), grace, false);
    let b = rig.client();
    a.0.input.lose();
    wait_for("the drop", || watchers(&b, &session) == 0);
    assert!(!mica.closed());
    assert_eq!(listed(&b, &session)["standing"], true);
    drop(rig);
}

#[test]
fn a_stop_still_ends_a_kept_awake_agent_with_no_watcher() {
    let (rig, a, session, mica) = started(root_with(false, true), Duration::from_secs(30), true);
    detach_the_last(&a, &session);
    a.quiet();
    assert!(!mica.closed());
    a.send(json!({"type":"stop","session":session}));
    a.until(|line| matches!(line, Outbound::Stopped { .. }));
    wait_for("the stop to close MICA", || mica.closed());
    drop(rig);
}
