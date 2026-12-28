//! Copies made new (`new-agent-from-copy`), and agents following their
//! packages to another microspace, or stopped when the package left the
//! macrospace (`hub::moving`; item 084226)

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

use microprotocol::file_session::RelinkReason;

use super::*;
use macroharness_spaces::convo_copy::{Copier, Made, MadeDone};
use macroharness_spaces::convo_rename::Renamed;
use macroharness_wire::wire::Reason;

const STAMP: &str = "2026-11-05-100000+1100";
const NEW: &str = "2026-12-02-120000+1100";

/// MICA's `--new-agent-from-copy`, as the tests see it: each call noted,
/// answered with a new stamp, or the outcome the test sets
#[derive(Clone, Default)]
pub(super) struct FakeCopier {
    calls: Arc<Mutex<Vec<(PathBuf, String)>>>,
    outcome: Arc<Mutex<Option<Made>>>,
}

impl Copier for FakeCopier {
    fn make(&mut self, microspace: PathBuf, path: String, done: MadeDone) {
        self.calls.lock().unwrap().push((microspace, path));
        let outcome = self.outcome.lock().unwrap().clone();
        thread::spawn(move || done(outcome.unwrap_or_else(|| Made::Done(NEW.into()))));
    }
}

impl FakeCopier {
    fn calls(&self) -> Vec<(PathBuf, String)> {
        self.calls.lock().unwrap().clone()
    }

    fn answer(&self, made: Made) {
        *self.outcome.lock().unwrap() = Some(made);
    }
}

/// a refusal's reason (none for a plain error)
fn reason(out: Outbound) -> Option<Reason> {
    match out {
        Outbound::Error { reason, .. } => reason,
        other => panic!("not an error: {other:?}"),
    }
}

fn ask_copy(a: &Watcher, path: &str) {
    a.send(json!({"type":"new-agent-from-copy","req":"n","location":"ms","path":path}));
}

#[test]
fn a_copy_is_made_new_then_the_listing_follows() {
    let rig = Rig::new();
    let (copy, _) = super::delete::copied_package(&rig, STAMP);
    let a = rig.client();
    ask_copy(&a, &copy);
    assert_eq!(
        a.next(),
        Outbound::NewAgentMade {
            req: Some("n".into()),
            location: "ms".into(),
            path: copy.clone(),
            conversation: NEW.into(),
        }
    );
    assert!(matches!(a.next(), Outbound::Conversations { req: None, .. }));
    // MICA's one-shot runs in the microspace, on the package's path
    assert_eq!(rig.copier.calls(), [(rig.root.path().join("ms"), copy)]);
}

#[test]
fn a_path_that_is_no_package_is_refused_not_found() {
    let rig = Rig::new();
    super::delete::package_dir(&rig, "docs/tabs.agent-test", STAMP);
    let a = rig.client();
    for path in [
        "nope.agent-test",
        "docs",
        "../ms/docs/tabs.agent-test",
        "/ms/docs/tabs.agent-test",
        "",
    ] {
        ask_copy(&a, path);
        assert_eq!(reason(a.next()), Some(RelinkReason::NotFound.into()), "{path}");
    }
    assert!(rig.copier.calls().is_empty());
}

#[test]
fn a_held_copy_is_refused_held_elsewhere_and_micas_refusal_is_passed_on() {
    let rig = Rig::new();
    let (copy, _) = super::delete::copied_package(&rig, STAMP);
    let package = rig.root.path().join("ms").join(&copy);
    let a = rig.client();
    {
        let _lock = hold(&package.join("conversation"));
        ask_copy(&a, &copy);
        assert_eq!(reason(a.next()), Some(RelinkReason::HeldElsewhere.into()));
        assert!(rig.copier.calls().is_empty());
    }
    // a lock taken while MICA's command waited
    rig.copier.answer(Made::Locked("held".into()));
    ask_copy(&a, &copy);
    assert_eq!(reason(a.next()), Some(RelinkReason::HeldElsewhere.into()));
    // any other refusal is MICA's text, with no reason
    rig.copier.answer(Made::Refused("not a copy".into()));
    ask_copy(&a, &copy);
    assert_eq!(a.next(), Outbound::error(Some("n".into()), None, "not a copy"));
}

/// a second microspace, `other`, with a `team/` folder
fn other(rig: &Rig) -> PathBuf {
    let other = rig.root.path().join("other");
    std::fs::create_dir_all(other.join(".microspace")).unwrap();
    std::fs::create_dir_all(other.join("team")).unwrap();
    other
}

/// an agent at its prompt on the package at `docs/tabs.agent-test`
fn agent_on_package(rig: &Rig, a: &Watcher) -> (String, Fake, PathBuf) {
    let package = super::delete::package_dir(rig, "docs/tabs.agent-test", STAMP);
    let (session, mica) = rig.start(a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    a.event();
    mica.says(prompt());
    a.event();
    (session, mica, package)
}

/// the audit's `event` rows in `dir`: each one's target, by and reason
fn audited(dir: &std::path::Path, event: &str) -> Vec<(String, String, String)> {
    let all = super::audit::entries(dir);
    super::audit::of_kind(&all, "harness")
        .iter()
        .filter(|entry| entry["event"] == event)
        .map(|entry| {
            let field = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
            (field("target"), field("by"), field("reason"))
        })
        .collect()
}

/// `rescan` of `location`: the agent at its prompt comes down first
fn rescan_moving(a: &Watcher, location: &str, session: &str) {
    a.send(json!({"type":"rescan","req":"r","location":location}));
    assert_eq!(
        a.next(),
        Outbound::GateResolved {
            session: session.into(),
            gate: "prompt".into(),
        }
    );
    assert!(matches!(a.next(), Outbound::Rescanned { .. }));
    assert!(matches!(a.next(), Outbound::Conversations { .. }));
}

/// the old session ends `restarting`, a new one in `location` in its place
pub(super) fn restarted_in(a: &Watcher, session: &str, location: &str) {
    let Outbound::SessionStarted {
        session: new,
        location: there,
        ..
    } = a.next()
    else {
        panic!("not session-started")
    };
    assert_eq!(there, location);
    assert_eq!(
        a.next(),
        Outbound::SessionEnding {
            session: session.into(),
            reason: EndReason::Restarting,
            replaced_by: Some(new.clone()),
        }
    );
    assert!(matches!(
        a.next(),
        Outbound::SessionEnded { replaced_by: Some(ref by), .. } if *by == new
    ));
    assert!(matches!(
        a.next(),
        Outbound::Attached { session: ref on, .. } if *on == new
    ));
}

#[test]
fn an_agent_whose_package_moves_to_another_microspace_restarts_there() {
    let rig = Rig::new();
    let other = other(&rig);
    let a = rig.client();
    let (session, mica, package) = agent_on_package(&rig, &a);
    std::fs::rename(&package, other.join("team/tabs.agent-test")).unwrap();
    rescan_moving(&a, "other", &session);
    assert!(mica.closed());
    assert_eq!(rig.spawned(), 1, "the new MICA waits for the old one's exit");
    mica.events.exited(Some(0));
    restarted_in(&a, &session, "other");
    // in its new microspace, its home the folder now holding its package
    let moved = rig.fake(1);
    assert_eq!(moved.launch.dir, other);
    assert_eq!(moved.launch.args, ["--cwd", "team", STAMP]);
    assert!(rig.renamer.calls().is_empty(), "its name is free there");
}

#[test]
fn a_moved_agent_whose_name_is_taken_yields_before_it_restarts() {
    let rig = Rig::new();
    let other = other(&rig);
    // `other` has a Tabs of its own
    let theirs = other.join("lead/tabs.agent-test");
    std::fs::create_dir_all(theirs.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":"2026-11-01-090000+1100","name":"Tabs"});
    std::fs::write(theirs.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-01T09:00:00+11:00"});
    std::fs::write(theirs.join("conversation/meta.json"), meta.to_string()).unwrap();
    let a = rig.client();
    let (session, mica, package) = agent_on_package(&rig, &a);
    std::fs::rename(&package, other.join("team/tabs.agent-test")).unwrap();
    rig.renamer.hold.store(true, std::sync::atomic::Ordering::SeqCst);
    rescan_moving(&a, "other", &session);
    mica.events.exited(Some(0));
    a.quiet();
    // renamed once its MICA is gone, before any new one starts
    assert_eq!(
        rig.renamer.calls(),
        [(other.clone(), STAMP.to_owned(), "Tabs-2".to_owned())]
    );
    assert_eq!(rig.spawned(), 1);
    rig.renamer.release(Renamed::Done("tabs-2".into()));
    restarted_in(&a, &session, "other");
    assert_eq!(rig.fake(1).launch.dir, other);
}

#[test]
fn an_agent_whose_package_left_the_macrospace_is_stopped() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, mica, package) = agent_on_package(&rig, &a);
    std::fs::remove_dir_all(&package).unwrap();
    rescan_moving(&a, "ms", &session);
    assert!(mica.closed());
    mica.events.exited(Some(0));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    assert_eq!(rig.spawned(), 1);
}

#[test]
fn a_stopped_agent_whose_package_left_the_macrospace_loses_its_mark_so_audited() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = super::stopping::rig_with(move |settings| settings.audit_dir = Some(audit));
    let a = rig.client();
    let package = super::delete::package_dir(&rig, "docs/tabs.agent-test", STAMP);
    let (_session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    mica.says(prompt());
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    std::fs::remove_dir_all(&package).unwrap();
    a.send(json!({"type":"rescan","req":"r","location":"ms"}));
    a.settle();
    assert!(mica.closed());
    mica.events.exited(Some(0));
    a.settle();
    rig.shutdown();
    let reasons: Vec<String> = audited(dir.path(), "agent-stop-dropped")
        .into_iter()
        .map(|(_, by, reason)| format!("{by}: {reason}"))
        .collect();
    assert_eq!(reasons, [format!("{}: its package left the macrospace", microprotocol::agents::STARTER_FELIX)]);
}

#[test]
fn a_working_agent_moves_only_once_its_turn_ends() {
    let rig = Rig::new();
    let other = other(&rig);
    let a = rig.client();
    let package = super::delete::package_dir(&rig, "docs/tabs.agent-test", STAMP);
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    a.event();
    mica.says(json!({"type":"title","activity":"working"}));
    a.event();
    std::fs::rename(&package, other.join("team/tabs.agent-test")).unwrap();
    a.send(json!({"type":"rescan","req":"r","location":"other"}));
    assert!(matches!(a.next(), Outbound::Rescanned { .. }));
    assert!(matches!(a.next(), Outbound::Conversations { .. }));
    assert!(!mica.closed(), "mid-turn, it is left to work");
    // its turn ends: now it comes down, and starts where its package is
    mica.says(prompt());
    a.event();
    assert!(matches!(a.next(), Outbound::GateResolved { .. }));
    assert!(mica.closed());
    mica.events.exited(Some(0));
    restarted_in(&a, &session, "other");
}

#[test]
fn a_stopped_agent_moved_to_another_microspace_stays_stopped_there() {
    use macroharness_sessions::viewer::Remembered;
    use microprotocol::agents::StopState;

    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = super::stopping::rig_with(move |settings| settings.audit_dir = Some(audit));
    let other = other(&rig);
    let a = rig.client();
    let package = super::delete::package_dir(&rig, "docs/tabs.agent-test", STAMP);
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    mica.says(json!({"type":"title","activity":"working"}));
    a.send(json!({"type":"queue","session":session,"text":"and tabs"}));
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    // its turn ends: stopped, its queued line held
    mica.says(prompt());
    a.settle();
    std::fs::rename(&package, other.join("team/tabs.agent-test")).unwrap();
    a.send(json!({"type":"rescan","req":"r","location":"other"}));
    a.settle();
    assert!(mica.closed());
    mica.events.exited(Some(0));
    wait_for("the moved agent", || rig.spawned() == 2);
    let moved = rig.fake(1);
    assert_eq!(moved.launch.dir, other);
    moved.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    moved.says(prompt());
    a.settle();
    // still stopped in its new microspace: the line waits
    assert!(moved.received().is_empty(), "{:?}", moved.received());
    let kept = Remembered::read(rig.root.path()).unwrap().stops;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!((kept[0].microspace.as_str(), kept[0].stamp.as_str()), ("other", STAMP));
    assert_eq!(kept[0].stop.state, StopState::Stopped);
    rig.shutdown();
    // the move is audited, the mark's maker kept
    let moved = audited(dir.path(), "agent-stop-moved");
    assert_eq!(moved.len(), 1, "{moved:?}");
    let (target, by, reason) = &moved[0];
    assert!(target.starts_with("other/"), "{target}");
    assert_eq!((by.as_str(), reason.as_str()), (microprotocol::agents::STARTER_FELIX, "moved here from ms"));
}

#[test]
fn a_package_moved_within_its_microspace_is_left_to_mica() {
    let rig = Rig::new();
    let a = rig.client();
    let (_session, mica, package) = agent_on_package(&rig, &a);
    std::fs::rename(&package, rig.root.path().join("ms/tabs.agent-test")).unwrap();
    a.send(json!({"type":"rescan","req":"r","location":"ms"}));
    assert!(matches!(a.next(), Outbound::Rescanned { .. }));
    assert!(matches!(a.next(), Outbound::Conversations { .. }));
    assert!(!mica.closed());
}

#[test]
fn an_agent_whose_package_holds_another_stamps_agent_json_is_not_taken_down() {
    // git swapped in an older agent.json (stamp OLD); meta.json, which only
    // the harness writes, says the agent running is STAMP (083150)
    const OLD: &str = "2026-11-01-090000+1100";
    let rig = Rig::new();
    let package = super::delete::package_dir(&rig, "docs/tabs.agent-test", OLD);
    let meta = json!({"format":"mica-conversation-meta","version":2,"stamp":STAMP,"name":"Tabs",
        "last-active":"2026-11-05T10:00:00+11:00"});
    std::fs::write(package.join("conversation/meta.json"), meta.to_string()).unwrap();
    let a = rig.client();
    let (_session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    a.event();
    mica.says(prompt());
    a.event();
    a.send(json!({"type":"rescan","req":"r","location":"ms"}));
    // no gate resolved: the agent stays up
    assert!(matches!(a.next(), Outbound::Rescanned { .. }));
    let Outbound::Conversations { items, .. } = a.next() else {
        panic!("not conversations")
    };
    assert!(!mica.closed(), "taken down as moved");
    let stamps: Vec<&str> = items.iter().filter(|item| item.location == "ms").map(|item| item.stamp.as_str()).collect();
    assert_eq!(stamps.iter().filter(|stamp| **stamp == STAMP).count(), 1, "{stamps:?}");
    assert!(!stamps.contains(&OLD), "{stamps:?}");
}
