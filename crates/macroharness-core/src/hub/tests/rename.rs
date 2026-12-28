//! `rename-conversation` through the hub: a running agent's own MICA renames
//! it (when its `hello` offers `rename-agent`), and its answer reaches the
//! requester alone; an older MICA is refused; one no session runs is renamed
//! by MICA's command, tried once more by its session when it went live
//! meanwhile; and what the harness keeps per agent follows the new name.

use std::path::Path;

use super::*;
use macroharness_spaces::convo_rename::{RenameDone, Renamed, Renamer};
use macroharness_wire::wire::ConversationRenamed;

const STAMP: &str = "2026-11-05-100000+1100";
const TABS: &str = "2026-11-05-100000+1100-tabs";
const RENAMED: &str = "2026-11-05-100000+1100-code-reviewer";

/// MICA's `--rename-agent`, as the tests see it: each call noted, and the
/// directory renamed; or the outcome the test sets; or held, for the test
/// to finish
#[derive(Clone, Default)]
pub(super) struct FakeRenamer {
    calls: Arc<Mutex<Vec<(PathBuf, String, String)>>>,
    outcome: Arc<Mutex<Option<Renamed>>>,
    /// held calls' callbacks, while `hold` is set
    pub(super) hold: Arc<AtomicBool>,
    held: Arc<Mutex<Vec<RenameDone>>>,
}

impl Renamer for FakeRenamer {
    fn rename(&mut self, microspace: PathBuf, target: String, name: String, done: RenameDone) {
        self.calls
            .lock()
            .unwrap()
            .push((microspace.clone(), target.clone(), name.clone()));
        if self.hold.load(Ordering::SeqCst) {
            self.held.lock().unwrap().push(done);
            return;
        }
        let outcome = self.outcome.lock().unwrap().clone();
        thread::spawn(move || {
            done(outcome.unwrap_or_else(|| rename_on_disk(&microspace, &target, &name)));
        });
    }
}

impl FakeRenamer {
    pub(super) fn calls(&self) -> Vec<(PathBuf, String, String)> {
        self.calls.lock().unwrap().clone()
    }

    /// the held call ends with `outcome`
    pub(super) fn release(&self, outcome: Renamed) {
        let done = self.held.lock().unwrap().pop().expect("a held rename");
        done(outcome);
    }
}

/// the slug MICA gives a name, for these tests' names
fn slug(name: &str) -> String {
    name.to_lowercase().replace(' ', "-")
}

/// what MICA does: the directory takes the name's slug, and its record the
/// name
fn rename_on_disk(microspace: &Path, stamp: &str, name: &str) -> Renamed {
    let convos = microspace.join(".microspace/convos");
    let old = std::fs::read_dir(&convos)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with(stamp))
        .expect("the conversation")
        .path();
    let new = format!("{stamp}-{}", slug(name));
    std::fs::rename(&old, convos.join(&new)).unwrap();
    write_meta(&convos.join(&new), name);
    Renamed::Done(new)
}

fn write_meta(dir: &Path, name: &str) {
    std::fs::write(
        dir.join("meta.json"),
        json!({"format":"mica-conversation-meta","version":2,"name":name,"last-active":"2026-11-05T10:00:00+11:00"})
            .to_string(),
    )
    .unwrap();
}

fn convo_dir(root: &Path, id: &str, name: &str) -> PathBuf {
    let dir = root.join("ms/.microspace/convos").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    write_meta(&dir, name);
    dir
}

/// everything the hub has for `client` so far, read and dropped
fn drain(client: &Watcher) {
    client.send(json!({"type":"ping","req":"drain"}));
    while client.line()
        != (Outbound::Pong {
            req: Some("drain".into()),
        })
    {}
}

/// MICA's hello, offering a live rename or not, and its conversation
fn up(mica: &Fake, client: &Watcher, renames: bool) {
    let features: Vec<&str> = if renames {
        vec!["rename-agent"]
    } else {
        vec![]
    };
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":features}));
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    drain(client);
}

fn rename(client: &Watcher, req: &str, conversation: &str, name: &str) {
    client.send(json!({"type":"rename-conversation","req":req,"location":"ms","conversation":conversation,"name":name}));
}

/// the `rename-agent` lines MICA was sent
fn asked(mica: &Fake) -> Vec<Value> {
    mica.received()
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["type"] == "rename-agent")
        .collect()
}

fn renamed(req: &str, renamed: &str, pending: bool) -> Outbound {
    Outbound::ConversationRenamed(Box::new(ConversationRenamed {
        req: Some(req.into()),
        location: "ms".into(),
        conversation: TABS.into(),
        renamed: renamed.into(),
        stamp: STAMP.into(),
        pending,
    }))
}

#[test]
fn a_running_agent_is_renamed_by_its_own_mica_and_only_the_requester_is_answered() {
    let rig = Rig::new();
    convo_dir(rig.root.path(), TABS, "Tabs");
    let (a, b) = (rig.client(), rig.client());
    let (session, mica) = rig.start(&a);
    b.next();
    b.attach(&session);
    up(&mica, &a, true);
    drain(&b);

    rename(&a, "n", STAMP, "Code Reviewer");
    a.quiet();
    assert_eq!(
        asked(&mica),
        [json!({"type":"rename-agent","req":"maha-1","name":"Code Reviewer"})]
    );
    // its answer is the harness's, out of the stream: no watcher sees it
    mica.says(json!({"type":"agent-renamed","req":"maha-1","ok":true,"conversation":RENAMED}));
    assert_eq!(a.next(), renamed("n", RENAMED, false));
    b.quiet();
    // the move itself: every client's row takes the new title
    mica.says(json!({"type":"conversation-changed","id":"code-reviewer","stamp":STAMP}));
    assert_eq!(a.event()["type"], "conversation-changed");
    let Outbound::SessionUpdated { summary, .. } = a.next_updated() else {
        unreachable!()
    };
    assert_eq!(summary["title"], "code-reviewer");
    assert_eq!(summary["conversation"], STAMP);
    assert!(rig.renamer.calls().is_empty());

    // mid-turn: held by MICA until its next prompt
    rename(&a, "p", TABS, "Later");
    a.quiet();
    mica.says(json!({"type":"agent-renamed","req":"maha-2","ok":true,"pending":true}));
    assert_eq!(a.next(), renamed("p", "", true));
    // refused: MICA's words reach the requester
    rename(&a, "q", STAMP, "Taken");
    a.quiet();
    mica.says(json!({"type":"agent-renamed","req":"maha-3","ok":false,"detail":"the name taken is in use"}));
    assert_eq!(a.error(), "the name taken is in use");
    // the other watcher saw the move, and none of MICA's answers
    b.send(json!({"type":"ping","req":"end"}));
    loop {
        match b.line() {
            Outbound::Pong { .. } => break,
            Outbound::Event { payload, .. } => assert_ne!(payload["type"], "agent-renamed"),
            Outbound::ConversationRenamed(_) | Outbound::Error { .. } => {
                panic!("an answer for another client")
            }
            _ => {}
        }
    }
}

#[test]
fn a_rename_asked_of_an_agent_that_ends_unanswered_is_an_error() {
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(50));
    convo_dir(rig.root.path(), TABS, "Tabs");
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    up(&mica, &a, true);
    rename(&a, "n", STAMP, "Code Reviewer");
    a.quiet();
    // a second, while the first is out, is refused
    rename(&a, "m", STAMP, "Other");
    assert_eq!(a.error(), format!("{TABS} is being renamed"));
    mica.events.exited(Some(101));
    let mut seen = Vec::new();
    loop {
        match a.next() {
            Outbound::Error { message, req, .. } => {
                assert_eq!(req.as_deref(), Some("n"));
                seen.push(message);
                break;
            }
            Outbound::SessionEnded { session: ended, .. } => assert_eq!(ended, session),
            _ => {}
        }
    }
    assert_eq!(
        seen,
        [format!("{TABS} ended before its rename was answered")]
    );
}

#[test]
fn an_agent_whose_mica_has_not_said_hello_is_starting() {
    let rig = Rig::new();
    convo_dir(rig.root.path(), TABS, "Tabs");
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    // its conversation known, but no `hello` yet
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    drain(&a);
    rename(&a, "n", STAMP, "Code Reviewer");
    assert_eq!(
        a.error(),
        format!("{TABS} is starting; rename it once it is up")
    );
    assert!(asked(&mica).is_empty());
    assert!(rig.renamer.calls().is_empty());
}

#[test]
fn an_older_mica_is_refused_while_its_agent_runs() {
    let rig = Rig::new();
    convo_dir(rig.root.path(), TABS, "Tabs");
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    up(&mica, &a, false);
    rename(&a, "n", STAMP, "Code Reviewer");
    assert_eq!(
        a.error(),
        "this agent's MICA is too old to rename while active; stop it, then rename"
    );
    assert!(asked(&mica).is_empty());
    assert!(rig.renamer.calls().is_empty());
}

#[test]
fn a_folder_whose_microspace_is_a_link_is_no_microspace_to_rename_in() {
    let rig = Rig::new();
    convo_dir(rig.root.path(), TABS, "Tabs");
    let linked = rig.root.path().join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(rig.root.path().join("ms/.microspace"), linked.join(".microspace")).unwrap();
    let a = rig.client();
    a.send(json!({"type":"rename-conversation","req":"n","location":"linked","conversation":STAMP,"name":"Code Reviewer"}));
    assert_eq!(a.error(), "linked is not a microspace");
    assert!(rig.renamer.calls().is_empty());
}

#[test]
fn a_migrated_agent_is_renamed_by_its_stamp_and_keeps_its_id() {
    let rig = Rig::new();
    let package = super::delete::package_dir(&rig, "tabs.agent-test", STAMP);
    // MICA's answer: the agent's new name (its package stays where it is)
    *rig.renamer.outcome.lock().unwrap() = Some(Renamed::Done(RENAMED.into()));
    let a = rig.client();
    let told = |req: &str| {
        Outbound::ConversationRenamed(Box::new(ConversationRenamed {
            req: Some(req.into()),
            location: "ms".into(),
            conversation: "tabs.agent-test".into(),
            renamed: "tabs.agent-test".into(),
            stamp: STAMP.into(),
            pending: false,
        }))
    };
    for (req, asked) in [("n", "tabs.agent-test"), ("m", STAMP), ("o", "tabs")] {
        rename(&a, req, asked, "Code Reviewer");
        assert_eq!(a.next(), told(req), "asked by {asked}");
    }
    assert!(package.is_dir());
    let ms = rig.root.path().join("ms");
    let call = (ms, STAMP.to_owned(), "Code Reviewer".to_owned());
    assert_eq!(rig.renamer.calls(), [call.clone(), call.clone(), call]);
}

#[test]
fn renaming_a_copy_is_refused_so_the_other_keeps_its_name() {
    let rig = Rig::new();
    let (copy, other) = super::delete::copied_package(&rig, STAMP);
    let a = rig.client();
    rename(&a, "n", &copy, "Code Reviewer");
    assert_eq!(
        a.error(),
        format!("{copy} is a copy (another agent has its stamp): make a new agent from it, or move it to the Bin")
    );
    assert!(other.is_dir());
    assert!(rig.renamer.calls().is_empty());
}

#[test]
fn an_inactive_conversation_is_renamed_by_micas_command() {
    let rig = Rig::new();
    convo_dir(rig.root.path(), TABS, "Tabs");
    let a = rig.client();
    rename(&a, "n", TABS, "Code Reviewer");
    assert_eq!(a.next(), renamed("n", RENAMED, false));
    assert!(rig
        .root
        .path()
        .join("ms/.microspace/convos")
        .join(RENAMED)
        .is_dir());
    // by the stamp, whatever name it was asked by
    assert_eq!(
        rig.renamer.calls(),
        [(
            rig.root.path().join("ms"),
            STAMP.to_owned(),
            "Code Reviewer".to_owned()
        )]
    );

    // refused: its words reach the requester
    *rig.renamer.outcome.lock().unwrap() =
        Some(Renamed::Refused("the name \"tabs\" is taken".into()));
    rename(&a, "m", STAMP, "Tabs");
    assert_eq!(a.error(), "the name \"tabs\" is taken");
    // not a conversation here
    rename(&a, "o", "nope", "x");
    assert_eq!(a.error(), "no conversation \"nope\" here");
}

#[test]
fn one_that_went_live_meanwhile_is_renamed_by_its_session() {
    let rig = Rig::new();
    convo_dir(rig.root.path(), TABS, "Tabs");
    rig.renamer.hold.store(true, Ordering::SeqCst);
    let a = rig.client();
    rename(&a, "n", STAMP, "Code Reviewer");
    a.quiet();
    // it starts while MICA's command waits, and the command finds it held
    let (_, mica) = rig.start(&a);
    up(&mica, &a, true);
    rig.renamer.release(Renamed::Locked("held".into()));
    a.quiet();
    assert_eq!(
        asked(&mica),
        [json!({"type":"rename-agent","req":"maha-1","name":"Code Reviewer"})]
    );
    mica.says(json!({"type":"agent-renamed","req":"maha-1","ok":true,"conversation":RENAMED}));
    assert_eq!(a.next(), renamed("n", RENAMED, false));

    // held, and no session of ours: the command's words
    mica.events.exited(Some(0));
    drain(&a);
    rename(&a, "o", STAMP, "Again");
    a.quiet();
    rig.renamer.release(Renamed::Locked(
        "another live session holds the conversation".into(),
    ));
    assert_eq!(a.error(), "another live session holds the conversation");
}

#[test]
fn what_the_harness_keeps_follows_a_rename_by_the_stamp() {
    let log = tempfile::tempdir().unwrap();
    let dir = log.path().to_owned();
    let rig = Rig::with(move |settings| settings.audit_dir = Some(dir));
    let old = convo_dir(rig.root.path(), TABS, "Tabs");
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    up(&mica, &a, true);

    // a `/rename-agent` typed in the transcript: MICA moves it and says so
    std::fs::rename(&old, old.with_file_name(RENAMED)).unwrap();
    write_meta(&old.with_file_name(RENAMED), "Code Reviewer");
    mica.says(json!({"type":"conversation-changed","id":"code-reviewer","stamp":STAMP}));
    drain(&a);
    // the next entry gives the agent by its new name
    mica.says(json!({"type":"approve","command":"install-binaries","detail":""}));
    a.event();
    a.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    drain(&a);
    // the session is still found by its stamp: a rename of it asks MICA
    rename(&a, "n", STAMP, "Third Name");
    a.quiet();
    assert_eq!(asked(&mica).len(), 1);
    rig.shutdown();

    let all: Vec<Value> = microprotocol_util::audit::segments(log.path())
        .unwrap()
        .iter()
        .flat_map(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        .collect();
    let renames: Vec<&Value> = all
        .iter()
        .filter(|entry| entry["kind"] == "agent" && entry["event"] == "renamed")
        .collect();
    assert_eq!(renames.len(), 1, "{all:?}");
    assert_eq!(renames[0]["from"], TABS);
    assert_eq!(renames[0]["to"], RENAMED);
    assert_eq!(renames[0]["conversation"], STAMP);
    assert_eq!(renames[0]["agent"], "ms/code-reviewer");
    let approval = all
        .iter()
        .find(|entry| entry["kind"] == "approval")
        .unwrap();
    assert_eq!(approval["agent"], "ms/code-reviewer");
    assert_eq!(approval["conversation"], STAMP);
}
