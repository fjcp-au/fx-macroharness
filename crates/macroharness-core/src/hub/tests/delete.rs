//! `delete-conversation` through the hub: an inactive conversation goes at
//! once; a running one's session is stopped first, and it goes once the
//! instance has exited; one held outside this harness, and every failure
//! of MICA's command, is an `error`.

use std::path::Path;

use super::*;
use macroharness_spaces::convo_delete::{DeleteDone, Deleted, Deleter};

const TABS: &str = "2026-11-05-100000+1100-tabs";
const OLDER: &str = "2026-11-01-100000+1100";

/// MICA's `--delete-convo`, as the tests see it: each call noted and the
/// directory removed (a failure when `fail` names one)
#[derive(Clone, Default)]
pub(super) struct FakeDeleter {
    calls: Arc<Mutex<Vec<(PathBuf, String)>>>,
    fail: Arc<Mutex<Option<String>>>,
    cleared: Arc<AtomicBool>,
    /// MICA off macOS: removed, with no Bin
    no_bin: Arc<AtomicBool>,
    /// a deletion that never finishes
    pub(super) hang: Arc<AtomicBool>,
    /// how long each deletion takes
    delay: Arc<Mutex<Duration>>,
}

impl Deleter for FakeDeleter {
    fn delete(&mut self, microspace: PathBuf, id: String, done: DeleteDone) {
        if self.hang.load(Ordering::SeqCst) {
            return;
        }
        let this = self.clone();
        let delay = *self.delay.lock().unwrap();
        thread::spawn(move || {
            thread::sleep(delay);
            done(this.run(&microspace, &id));
        });
    }
}

impl FakeDeleter {
    fn run(&self, microspace: &Path, id: &str) -> Result<Deleted, String> {
        if let Some(message) = self.fail.lock().unwrap().clone() {
            return Err(message);
        }
        // a package goes whole, from its place in the microspace
        let dir = if id.ends_with(".agent-test") {
            microspace.join(id)
        } else {
            microspace.join(".microspace/convos").join(id)
        };
        std::fs::remove_dir_all(dir).map_err(|err| err.to_string())?;
        self.calls
            .lock()
            .unwrap()
            .push((microspace.to_owned(), id.to_owned()));
        Ok(Deleted {
            deleted: id.into(),
            bin: (!self.no_bin.load(Ordering::SeqCst)).then(|| in_the_bin(id)),
            mail_recipient_cleared: self.cleared.load(Ordering::SeqCst),
        })
    }
}

impl FakeDeleter {
    fn calls(&self) -> Vec<(PathBuf, String)> {
        self.calls.lock().unwrap().clone()
    }
}

fn convo_dir(rig: &Rig, id: &str) -> PathBuf {
    let dir = rig.root.path().join("ms/.microspace/convos").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("meta.json"),
        json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-05T10:00:00+11:00"})
            .to_string(),
    )
    .unwrap();
    dir
}

/// a folder agent's package at `rel` in the microspace (as a migration
/// makes one), with `stamp`
pub(super) fn package_dir(rig: &Rig, rel: &str, stamp: &str) -> PathBuf {
    let package = rig.root.path().join("ms").join(rel);
    std::fs::create_dir_all(package.join("conversation")).unwrap();
    let agent = json!({"format":"fx-agent","version":1,"stamp":stamp,"name":"Tabs"});
    std::fs::write(package.join("agent.json"), agent.to_string()).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"last-active":"2026-11-05T10:00:00+11:00"});
    std::fs::write(package.join("conversation/meta.json"), meta.to_string()).unwrap();
    package
}

#[test]
fn a_migrated_agent_is_deleted_by_its_id_its_stamp_or_its_slug() {
    let rig = Rig::new();
    let a = rig.client();
    for (req, asked) in [
        ("d", "tabs.agent-test"),
        ("e", "2026-11-05-100000+1100"),
        ("f", "tabs"),
    ] {
        let package = package_dir(&rig, "tabs.agent-test", "2026-11-05-100000+1100");
        a.send(json!({"type":"delete-conversation","req":req,"location":"ms","conversation":asked}));
        // answered by its id, never "no conversation here"
        assert_eq!(a.next(), removed(req, "tabs.agent-test", false), "asked by {asked}");
        assert!(!package.exists(), "asked by {asked}");
    }
    // MICA is asked by the package's id
    let ms = rig.root.path().join("ms");
    assert_eq!(
        rig.deleter.calls(),
        vec![
            (ms.clone(), "tabs.agent-test".to_owned()),
            (ms.clone(), "tabs.agent-test".to_owned()),
            (ms, "tabs.agent-test".to_owned()),
        ]
    );
}

#[test]
fn a_running_migrated_agent_is_stopped_before_it_is_deleted() {
    let rig = Rig::new();
    let package = package_dir(&rig, "tabs.agent-test", "2026-11-05-100000+1100");
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":"2026-11-05-100000+1100"}));
    a.event();
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":"tabs.agent-test"}));
    // its session is found by the package's stamp, not its id
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    a.quiet();
    assert!(package.exists());
    mica.events.exited(Some(0));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    assert_eq!(a.next(), removed("d", "tabs.agent-test", false));
    assert!(!package.exists());
}

/// two packages of one stamp, both copies (since mitp 7.0.0): one's id, and
/// the other's folder
pub(super) fn copied_package(rig: &Rig, stamp: &str) -> (String, PathBuf) {
    let first = package_dir(rig, "tabs.agent-test", stamp);
    let second = package_dir(rig, "docs/tabs.agent-test", stamp);
    let convos = macroharness_spaces::conversations::directory(&rig.root.path().join("ms"));
    let copies = macroharness_spaces::conversations::known_where(&convos, |e| e.copy);
    assert_eq!(copies.len(), 2, "both are copies");
    let copy = copies[0].id.clone();
    let other = if copy == "tabs.agent-test" { second } else { first };
    (copy, other)
}

#[test]
fn deleting_a_copy_leaves_the_other_and_a_session_on_the_stamp_alone() {
    let rig = Rig::new();
    let stamp = "2026-11-05-100000+1100";
    let (copy, other) = copied_package(&rig, stamp);
    let a = rig.client();
    let (_session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":stamp}));
    a.event();
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":copy}));
    // no session ends: MICA deletes the copy by its id at once
    assert_eq!(a.next(), removed("d", &copy, false));
    assert!(other.exists());
    assert_eq!(rig.deleter.calls(), [(rig.root.path().join("ms"), copy)]);
}

/// where the fake MICA says it put `id`
fn in_the_bin(id: &str) -> String {
    format!("/home/user/.Trash/{id}")
}

fn removed(req: &str, id: &str, cleared: bool) -> Outbound {
    Outbound::ConversationRemoved {
        req: Some(req.into()),
        location: "ms".into(),
        conversation: id.into(),
        bin: Some(in_the_bin(id)),
        mail_recipient_cleared: cleared,
    }
}

#[test]
fn the_answer_says_where_in_the_bin_it_went_or_nothing_when_mica_removed_it() {
    let rig = Rig::new();
    convo_dir(&rig, OLDER);
    let package = package_dir(&rig, "tabs.agent-test", "2026-11-05-100000+1100");
    let a = rig.client();
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":"tabs"}));
    let Outbound::ConversationRemoved { bin, .. } = a.next() else {
        panic!("not removed")
    };
    assert_eq!(bin.as_deref(), Some("/home/user/.Trash/tabs.agent-test"));
    assert!(!package.exists());

    // off macOS MICA removes it: no `bin`
    rig.deleter.no_bin.store(true, Ordering::SeqCst);
    a.send(json!({"type":"delete-conversation","req":"e","location":"ms","conversation":OLDER}));
    let Outbound::ConversationRemoved { bin, .. } = a.next() else {
        panic!("not removed")
    };
    assert_eq!(bin, None);
}

#[test]
fn an_inactive_conversation_is_deleted_at_once_by_its_stamp_or_name() {
    let rig = Rig::new();
    let older = convo_dir(&rig, OLDER);
    let tabs = convo_dir(&rig, TABS);
    let a = rig.client();
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":OLDER}));
    assert_eq!(a.next(), removed("d", OLDER, false));
    assert!(!older.exists());

    // by its stamp, with MICA clearing the mail recipient
    rig.deleter.cleared.store(true, Ordering::SeqCst);
    a.send(json!({"type":"delete-conversation","req":"e","location":"ms","conversation":"2026-11-05-100000+1100"}));
    assert!(matches!(a.next(), Outbound::MicrospacesChanged { .. }));
    assert_eq!(a.next(), removed("e", TABS, true));
    assert!(!tabs.exists());
    assert_eq!(
        rig.deleter.calls(),
        vec![
            (rig.root.path().join("ms"), OLDER.to_owned()),
            (rig.root.path().join("ms"), TABS.to_owned()),
        ]
    );
}

#[test]
fn a_running_conversation_is_stopped_and_deleted_once_its_instance_has_exited() {
    let rig = Rig::new();
    let tabs = convo_dir(&rig, TABS);
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":"2026-11-05-100000+1100"}));
    a.event();
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":"2026-11-05-100000+1100"}));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    assert!(mica.closed());
    // MICA still holds the conversation: nothing is removed yet
    a.quiet();
    assert!(tabs.exists());
    assert!(rig.deleter.calls().is_empty());

    mica.events.exited(Some(0));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    assert_eq!(a.next(), removed("d", TABS, false));
    assert!(!tabs.exists());
}

#[test]
fn a_deletion_that_never_finishes_does_not_block_the_hub() {
    let rig = Rig::new();
    convo_dir(&rig, TABS);
    rig.deleter.hang.store(true, Ordering::SeqCst);
    let (a, b) = (rig.client(), rig.client());
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":TABS}));
    // everyone is still answered, the requester too
    a.quiet();
    b.quiet();
}

#[test]
fn a_slow_failed_deletion_is_answered_when_it_ends_while_the_hub_works() {
    let rig = Rig::new();
    convo_dir(&rig, TABS);
    *rig.deleter.delay.lock().unwrap() = Duration::from_millis(300);
    *rig.deleter.fail.lock().unwrap() =
        Some("agent not moved to the Bin (timeout): took too long".into());
    let a = rig.client();
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":TABS}));
    // the hub answers a ping while it runs
    a.quiet();
    assert_eq!(
        a.error(),
        "agent not moved to the Bin (timeout): took too long"
    );
}

#[test]
fn a_conversation_held_outside_this_harness_is_refused() {
    let rig = Rig::new();
    let held = convo_dir(&rig, TABS);
    let _lock = hold(&held);
    let a = rig.client();
    a.send(json!({"type":"delete-conversation","location":"ms","conversation":TABS}));
    assert_eq!(
        a.error(),
        format!("conversation {TABS} is open in a session another harness runs")
    );
    assert!(held.exists());
    assert!(rig.deleter.calls().is_empty());
}

#[test]
fn a_folder_whose_microspace_is_a_link_is_no_microspace_to_delete_in() {
    let rig = Rig::new();
    let held = convo_dir(&rig, TABS);
    let linked = rig.root.path().join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(rig.root.path().join("ms/.microspace"), linked.join(".microspace")).unwrap();
    let a = rig.client();
    a.send(json!({"type":"delete-conversation","location":"linked","conversation":TABS}));
    assert_eq!(a.error(), "linked is not a microspace");
    assert!(held.exists());
    assert!(rig.deleter.calls().is_empty());
}

#[test]
fn what_cannot_be_deleted_is_an_error() {
    let rig = Rig::new();
    convo_dir(&rig, OLDER);
    convo_dir(&rig, "2026-11-01-100000+1100-twin");
    let a = rig.client();
    // not a conversation, not a microspace, ambiguous
    a.send(json!({"type":"delete-conversation","location":"ms","conversation":"nope"}));
    assert_eq!(a.error(), "no conversation \"nope\" here");
    std::fs::create_dir_all(rig.root.path().join("plain")).unwrap();
    for location in ["plain", "../x"] {
        a.send(json!({"type":"delete-conversation","location":location,"conversation":OLDER}));
        a.error();
    }
    a.send(json!({"type":"delete-conversation","location":"ms","conversation":"2026-11-01"}));
    assert_eq!(
        a.error(),
        "\"2026-11-01\" matches more than one conversation"
    );

    // MICA's command refuses: its words reach the requester
    *rig.deleter.fail.lock().unwrap() =
        Some("agent not moved to the Bin (locked): a session holds it".into());
    a.send(json!({"type":"delete-conversation","location":"ms","conversation":OLDER}));
    assert_eq!(
        a.error(),
        "agent not moved to the Bin (locked): a session holds it"
    );
    assert!(rig.deleter.calls().is_empty());
}
