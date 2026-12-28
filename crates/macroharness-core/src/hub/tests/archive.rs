//! `archive-conversation` through the hub: an inactive agent is archived by
//! MICA's command, by the human, and the requester alone is answered; one this
//! harness runs, a copy, one being deleted, renamed or archived already, one
//! another harness holds, or a file agent whose file is open, is refused; and
//! a start, a deletion or a rename of an agent being archived is refused
//! until MICA's command is over.

use std::path::Path;

use super::*;
use macroharness_spaces::convo_archive::{
    ArchiveDone, Archived, Archiver, Refused, SweepDone, Swept,
};

const STAMP: &str = "2026-11-05-100000+1100";
const TABS: &str = "2026-11-05-100000+1100-tabs";

/// a sweep asked of the fake: the microspaces, and the days
pub(super) type Sweep = (Vec<PathBuf>, u64);

/// MICA's `--archive-agent`, as the tests see it: each call noted, and the
/// outcome the test sets (archived, by default); or held, for the test to
/// finish; and its `--sweep-archive`, each sweep noted, every microspace
/// swept with the outcome the test sets (nothing deleted, by default)
#[derive(Clone, Default)]
pub(super) struct FakeArchiver {
    pub(super) calls: Arc<Mutex<Vec<(PathBuf, String, String)>>>,
    pub(super) sweeps: Arc<Mutex<Vec<Sweep>>>,
    pub(super) swept: Arc<Mutex<Option<Result<Swept, Refused>>>>,
    pub(super) outcome: Arc<Mutex<Option<Result<Archived, Refused>>>>,
    /// held calls' callbacks, while `hold` is set
    pub(super) hold: Arc<AtomicBool>,
    held: Arc<Mutex<Vec<ArchiveDone>>>,
}

impl Archiver for FakeArchiver {
    fn archive(&mut self, microspace: PathBuf, id: String, by: String, done: ArchiveDone) {
        self.calls
            .lock()
            .unwrap()
            .push((microspace, id.clone(), by));
        if self.hold.load(Ordering::SeqCst) {
            self.held.lock().unwrap().push(done);
            return;
        }
        let outcome = self
            .outcome
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Ok(archived(&id, false)));
        thread::spawn(move || done(outcome));
    }

    fn sweep(&mut self, microspaces: Vec<PathBuf>, days: u64, done: SweepDone) {
        self.sweeps.lock().unwrap().push((microspaces.clone(), days));
        let outcome = self.swept.lock().unwrap().clone().unwrap_or(Ok(Swept::default()));
        let swept = microspaces
            .into_iter()
            .map(|dir| (dir, outcome.clone()))
            .collect();
        thread::spawn(move || done(swept));
    }
}

impl FakeArchiver {
    pub(super) fn calls(&self) -> Vec<(PathBuf, String, String)> {
        self.calls.lock().unwrap().clone()
    }

    /// the held call ends with `outcome`
    pub(super) fn release(&self, outcome: Result<Archived, Refused>) {
        let done = self.held.lock().unwrap().pop().expect("a held archive");
        done(outcome);
    }
}

pub(super) fn archived(id: &str, cleared: bool) -> Archived {
    Archived {
        conversation: id.into(),
        archived: format!(".microspace/convos/z_archive/{id}"),
        mail_recipient_cleared: cleared,
    }
}

fn convo_dir(root: &Path) {
    let dir = root.join("ms/.microspace/convos").join(TABS);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("meta.json"),
        json!({"format":"mica-conversation-meta","version":2,"name":"Tabs","last-active":"2026-11-05T10:00:00+11:00"})
            .to_string(),
    )
    .unwrap();
}

fn archive(client: &Watcher, req: &str, conversation: &str) {
    client.send(json!({"type":"archive-conversation","req":req,"location":"ms","conversation":conversation}));
}

fn told(req: &str, cleared: bool) -> Outbound {
    let done = archived(TABS, cleared);
    Outbound::ConversationArchived {
        req: Some(req.into()),
        location: "ms".into(),
        conversation: TABS.into(),
        archived: done.archived,
        mail_recipient_cleared: cleared,
    }
}

fn start_on(client: &Watcher, conversation: &str) {
    client.send(json!({"type":"start","req":"s","kind":"agent","location":"ms","payload":{"conversation":conversation}}));
}

fn started(client: &Watcher) {
    assert!(matches!(client.next(), Outbound::Started { .. }));
    assert!(matches!(client.next(), Outbound::SessionStarted { .. }));
}

#[test]
fn an_inactive_agent_is_archived_by_micas_command_for_human_and_only_the_requester_is_told() {
    let rig = Rig::new();
    convo_dir(rig.root.path());
    let (a, b) = (rig.client(), rig.client());
    b.quiet();

    archive(&a, "n", STAMP);
    assert_eq!(a.next(), told("n", false));
    b.quiet();
    // by the id resolved, whatever it was asked by; by the human, the menu
    assert_eq!(
        rig.archiver.calls(),
        [(
            rig.root.path().join("ms"),
            TABS.to_owned(),
            microprotocol::agents::STARTER_FELIX.to_owned()
        )]
    );

    // MICA's refusal: its words reach the requester
    *rig.archiver.outcome.lock().unwrap() = Some(Err(Refused {
        kind: "io".into(),
        message: "can't move it: disk full".into(),
    }));
    archive(&a, "m", TABS);
    assert_eq!(a.error(), "can't move it: disk full");
    // not an agent here
    archive(&a, "o", "nope");
    assert_eq!(a.error(), "no conversation \"nope\" here");
    assert_eq!(rig.archiver.calls().len(), 2);
}

#[test]
fn a_cleared_mail_recipient_tells_everyone_of_the_microspaces_before_the_requester_is_answered() {
    let rig = Rig::new();
    convo_dir(rig.root.path());
    *rig.archiver.outcome.lock().unwrap() = Some(Ok(archived(TABS, true)));
    let a = rig.client();
    archive(&a, "n", STAMP);
    assert!(matches!(a.next(), Outbound::MicrospacesChanged { .. }));
    assert_eq!(a.next(), told("n", true));
}

#[test]
fn one_being_deleted_renamed_or_held_by_another_harness_is_refused() {
    let rig = Rig::new();
    convo_dir(rig.root.path());
    let a = rig.client();

    let dir = rig.root.path().join("ms/.microspace/convos").join(TABS);
    let lock = hold(&dir);
    archive(&a, "m", TABS);
    assert_eq!(
        a.error(),
        format!("conversation {TABS} is open in a session another harness runs")
    );
    drop(lock);

    rig.renamer.hold.store(true, Ordering::SeqCst);
    a.send(json!({"type":"rename-conversation","req":"r","location":"ms","conversation":TABS,"name":"Other"}));
    a.quiet();
    archive(&a, "n", TABS);
    assert_eq!(a.error(), format!("{TABS} is being renamed"));

    // a fresh one, with no rename held
    let rig = Rig::new();
    convo_dir(rig.root.path());
    let a = rig.client();
    rig.deleter.hang.store(true, Ordering::SeqCst);
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":TABS}));
    a.quiet();
    archive(&a, "o", TABS);
    assert_eq!(a.error(), format!("{TABS} is being moved to the Bin"));
    a.send(json!({"type":"rename-conversation","req":"f","location":"ms","conversation":TABS,"name":"Other"}));
    assert_eq!(a.error(), format!("{TABS} is being moved to the Bin"));
    // MICA's command running is marked as a deletion waiting on a stop
    a.send(json!({"type":"delete-conversation","req":"e","location":"ms","conversation":TABS}));
    assert_eq!(a.error(), format!("{TABS} is being moved to the Bin"));
    assert!(rig.archiver.calls().is_empty());
}

#[test]
fn an_agent_on_a_file_is_archived_though_its_file_is_open_in_an_editor() {
    const ID: &str = "2026-11-13-100000+1100-notes";
    let rig = Rig::new();
    std::fs::create_dir_all(rig.root.path().join(".macrospace")).unwrap();
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    let root = rig.root.path();
    super::files::conversation(
        root,
        ID,
        &macroharness_spaces::files::linked(&root.join("ms"), "docs/a.md"),
    );
    let a = rig.client();
    rig.edit(&a, "docs/a.md");
    a.quiet();
    // the editor runs no agent: nothing holds the conversation
    archive(&a, "n", ID);
    wait_for("the archive", || rig.archiver.calls().len() == 1);
    assert_eq!(rig.archiver.calls()[0].1, ID);
}

#[test]
fn one_running_here_is_refused_until_it_stops() {
    let rig = Rig::new();
    convo_dir(rig.root.path());
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":[]}));
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    // what MICA said, read and dropped
    a.send(json!({"type":"ping","req":"drain"}));
    while a.line()
        != (Outbound::Pong {
            req: Some("drain".into()),
        })
    {}
    archive(&a, "n", STAMP);
    assert_eq!(a.error(), format!("{TABS} is running here: stop it first"));
    assert!(rig.archiver.calls().is_empty());
}

#[test]
fn archiving_a_copy_is_refused_so_the_other_is_left_alone() {
    let rig = Rig::new();
    let (copy, other) = super::delete::copied_package(&rig, STAMP);
    let a = rig.client();
    archive(&a, "n", &copy);
    assert_eq!(
        a.error(),
        format!("{copy} is a copy (another agent has its stamp): make a new agent from it, or move it to the Bin")
    );
    assert!(other.is_dir());
    assert!(rig.archiver.calls().is_empty());
}

#[test]
fn an_agent_being_archived_takes_no_start_and_no_second_archive_until_micas_answer() {
    let rig = Rig::new();
    convo_dir(rig.root.path());
    rig.archiver.hold.store(true, Ordering::SeqCst);
    let a = rig.client();
    archive(&a, "n", STAMP);
    a.quiet();

    archive(&a, "m", TABS);
    assert_eq!(a.error(), format!("{TABS} is being archived"));
    start_on(&a, "tabs");
    assert_eq!(a.error(), format!("{TABS} is being archived"));
    assert_eq!(rig.spawned(), 0);
    // a new agent is no start on it
    start_on(&a, "-");
    started(&a);
    assert_eq!(rig.spawned(), 1);
    // nor a deletion or a rename
    a.send(json!({"type":"delete-conversation","req":"d","location":"ms","conversation":TABS}));
    assert_eq!(a.error(), format!("{TABS} is being archived"));
    a.send(json!({"type":"rename-conversation","req":"r","location":"ms","conversation":STAMP,"name":"Other"}));
    assert_eq!(a.error(), format!("{TABS} is being archived"));

    // MICA's command found it held meanwhile: its words, and the mark goes
    rig.archiver.release(Err(Refused {
        kind: "locked".into(),
        message: "another live session holds the agent".into(),
    }));
    assert_eq!(a.error(), "another live session holds the agent");
    start_on(&a, STAMP);
    started(&a);
    assert_eq!(rig.spawned(), 2);
}
