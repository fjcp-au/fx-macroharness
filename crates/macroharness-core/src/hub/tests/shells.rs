//! A folder session's shells through the hub, MICA 3.74.0 or later: its
//! toolbox holds them, so the agent's own shell calls that reach maha are
//! refused, a worker stop goes to MICA, its harness line offers
//! `agent-shells`, and the book never holds a shell. The shell link itself is
//! `shell_link.rs`.

use super::viewer::sent_up;
use super::*;
use macroharness_sessions::viewer::Remembered;
use macroharness_terminal::shells::REFUSED;
use microprotocol::agents::AgentState;
use microprotocol::resume::RememberedAgent;
use microprotocol::ui_events::{HARNESS_FEATURE_AGENT_SHELLS, HARNESS_FEATURE_RESUME_SHELLS};

/// a rig whose agent sessions have shells
fn shells_rig() -> Rig {
    Rig::with(|settings| settings.shells = true)
}

/// the next event of `kind`, past MICA's other lines, the gates resolved
/// and the diagnostics
pub(super) fn frame(client: &Watcher, kind: &str) -> Value {
    loop {
        match client.next() {
            Outbound::Event { payload, .. } if payload["type"] == kind => return payload,
            Outbound::Event { .. }
            | Outbound::Diagnostic { .. }
            | Outbound::GateResolved { .. } => {}
            other => panic!("waiting for {kind}, got {other:?}"),
        }
    }
}

/// what MICA was sent of `kind`
pub(super) fn told(mica: &Fake, kind: &str) -> Vec<Value> {
    sent_up(mica)
        .into_iter()
        .filter(|line| line["type"] == kind)
        .collect()
}

impl Rig {
    /// `client` starts a folder session, and its MICA says `hello`.
    /// Returns the session and MICA
    pub(super) fn folder_session(&self, client: &Watcher) -> (String, Fake) {
        let (session, mica) = self.start(client);
        mica.says(json!({"type":"hello","protocol":2,"version":"t"}));
        client.settle();
        (session, mica)
    }
}

#[test]
fn the_agents_own_shell_calls_are_refused_failed_and_no_shell_is_spawned() {
    let rig = shells_rig();
    let client = rig.client();
    let (_session, mica) = rig.folder_session(&client);
    mica.says(json!({"type":"shell-run","call":"c1","command":"ls","cwd":".","timeout":60}));
    mica.says(json!({"type":"shell-wait","call":"c2","shell":"1","timeout":60}));
    mica.says(json!({"type":"shell-interrupt","call":"c3","shell":"1"}));
    wait_for("three refusals", || told(&mica, "shell-refused").len() == 3);
    for (refused, call) in told(&mica, "shell-refused").iter().zip(["c1", "c2", "c3"]) {
        assert_eq!(
            (&refused["call"], &refused["reason"], &refused["detail"]),
            (&json!(call), &json!("failed"), &json!(REFUSED))
        );
    }
    assert_eq!(rig.spawned(), 1, "MICA alone");
}

#[test]
fn micas_worker_lines_go_nowhere() {
    let rig = shells_rig();
    let client = rig.client();
    let (_session, mica) = rig.folder_session(&client);
    mica.says(json!({"type":"worker","id":"20261201130000-aaa1","kind":"run-once",
        "what":"command","label":"ls","state":"queued","status":"needs-approval"}));
    client.send(json!({"type":"ping","req":"p1"}));
    loop {
        match client.line() {
            Outbound::Pong { req } if req.as_deref() == Some("p1") => break,
            Outbound::Event { payload, .. } if payload["type"] == "worker" => {
                panic!("relayed: {payload}")
            }
            _ => {}
        }
    }
}

#[test]
fn a_worker_stop_goes_to_mica() {
    let rig = shells_rig();
    let client = rig.client();
    let (session, mica) = rig.folder_session(&client);
    client.input(&session, json!({"type":"worker-stop","worker":"20261201130000-zzz9"}));
    wait_for("MICA's", || !told(&mica, "worker-stop").is_empty());
}

// The running shells are the agent's (the suite's design repo's
// `docs/2026-12-03-agent-owns-its-shells-design.md`, 122005): the toolbox
// keeps them in the package, and the book never holds them

const TABS: &str = "2026-11-05-100000+1100";

/// a shells rig in a macrospace, so its agents are booked
fn booked_rig() -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    Rig::over(root, |settings| {
        settings.shells = true;
        // never the user's own state
        settings.state_dir = settings.root.join("state");
    })
}

/// the book's entry for the conversation `stamp`, as on disk
fn entry(rig: &Rig, stamp: &str) -> Option<RememberedAgent> {
    Remembered::read(rig.root.path())
        .ok()?
        .agents
        .into_iter()
        .find(|entry| entry.stamp == stamp)
}

/// wait until the entry for `stamp` satisfies `ok`
fn entry_has(rig: &Rig, stamp: &str, what: &str, ok: impl Fn(&RememberedAgent) -> bool) {
    wait_for(what, || entry(rig, stamp).is_some_and(|entry| ok(&entry)));
}

#[test]
fn a_folder_agent_with_shells_is_offered_agent_shells_not_resume_shells() {
    let rig = shells_rig();
    let (_, mica) = rig.folder_session(&rig.client());
    let harness: Value = serde_json::from_str(&mica.received_all()[0]).unwrap();
    let features = harness["features"].as_array().unwrap();
    assert!(features.contains(&json!(HARNESS_FEATURE_AGENT_SHELLS)), "{harness}");
    assert!(!features.contains(&json!(HARNESS_FEATURE_RESUME_SHELLS)), "{harness}");
}

#[test]
fn the_book_never_names_a_shell_and_is_stamped_alive() {
    let rig = booked_rig();
    let client = rig.client();
    let (_session, mica) = rig.folder_session(&client);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS}));
    mica.says(json!({"type":"title","activity":"working"}));
    entry_has(&rig, TABS, "booked", |entry| entry.state == AgentState::Working);
    mica.says(json!({"type":"title","activity":"idle"}));
    entry_has(&rig, TABS, "synced, no shells", |entry| {
        entry.state == AgentState::Idle && entry.shells.is_empty()
    });
    wait_for("alive", || {
        Remembered::read(rig.root.path()).is_ok_and(|book| book.alive.is_some())
    });
    let root = rig.shutdown_keeping_root();
    let book = Remembered::read(root.path()).unwrap();
    assert!(book.agents.iter().all(|entry| entry.shells.is_empty()), "{book:?}");
}
