//! The queue tool's `queue-start`: an agent started by a loopback client,
//! unwatched, with an agent's guards, held task and an honest starter
//! (`hub::starting`, 024738).

use super::starting::{convo, NEW, NEW_STAMP};
use super::*;
use microprotocol::ui_events::ORIGIN_AGENT;

fn rig() -> Rig {
    let rig = Rig::with(|settings| settings.state_dir = settings.root.join("state"));
    std::fs::create_dir_all(rig.root.path().join(".macrospace/roles/review")).unwrap();
    rig
}

/// a remote client from this Mac's loopback, its hello already read
fn loopback(rig: &Rig) -> Watcher {
    let watcher = Watcher(rig.handle.connect_remote_from(true));
    assert!(matches!(watcher.next(), Outbound::Hello { .. }));
    watcher
}

/// `queue-start` `req` (for `Scout`, a review, to look at x), with `extra`
/// fields over it
fn ask(client: &Watcher, req: &str, extra: Value) {
    let mut line = json!({
        "type":"queue-start","req":req,"microspace":"ms","name":"Scout",
        "role":"review","task":"look at x"
    });
    line.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    client.send(line);
}

/// the answer to a `queue-start`, past any other line
fn reply(client: &Watcher) -> Value {
    loop {
        let line = client.line();
        if matches!(
            line,
            Outbound::AgentStarted { .. } | Outbound::StartRefused { .. } | Outbound::Error { .. }
        ) {
            return serde_json::to_value(&line).unwrap();
        }
    }
}

fn refused(answer: &Value, reason: &str) {
    assert_eq!(answer["type"], "start-refused", "{answer}");
    assert_eq!(answer["reason"], reason, "{answer}");
}

fn spawned(rig: &Rig) -> usize {
    rig.spawner.spawned.lock().unwrap().len()
}

fn flag(fake: &Fake, flag: &str) -> Option<String> {
    let args = &fake.launch.args;
    let at = args.iter().position(|arg| arg == flag)?;
    args.get(at + 1).cloned()
}

#[test]
fn a_loopback_start_runs_unwatched_with_the_queue_tool_as_its_starter() {
    let rig = rig();
    let queue = loopback(&rig);
    ask(&queue, "q1", json!({}));
    wait_for("the new agent's MICA", || spawned(&rig) == 1);
    let scout = rig.fake(0);
    assert_eq!(flag(&scout, "--name").as_deref(), Some("Scout"));
    assert_eq!(flag(&scout, "--role").as_deref(), Some("review"));
    // honest: the queue tool of the microspace it starts in
    assert_eq!(flag(&scout, "--starter").as_deref(), Some("ms/queue-tool"));
    convo(
        &rig,
        "ms",
        NEW,
        json!({"name":"Scout","starter":"ms/queue-tool","role":"review"}),
    );
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    let said = reply(&queue);
    assert_eq!(said["type"], "agent-started", "{said}");
    assert_eq!(said["req"], "q1");
    assert_eq!(said["address"], "ms/scout");
    // the client's goodbye ends nothing: the agent has no watcher to lose
    queue.0.input.close();
    let other = rig.client();
    other.quiet();
    assert!(!scout.closed());
    assert!(!scout.killed());
    // the task goes at its first prompt, once
    assert!(scout.received().is_empty());
    scout.says(prompt());
    other.quiet();
    assert_eq!(
        scout.received(),
        [json!({"type":"line","text":"look at x","origin":ORIGIN_AGENT}).to_string()]
    );
}

#[test]
fn a_client_that_is_not_on_loopback_is_refused() {
    let rig = rig();
    for client in [rig.remote(), rig.client()] {
        ask(&client, "q1", json!({}));
        refused(&reply(&client), "not-offered");
    }
    assert_eq!(spawned(&rig), 0);
}

#[test]
fn a_start_with_no_microspace_is_refused() {
    let rig = rig();
    let queue = loopback(&rig);
    ask(&queue, "q1", json!({"microspace":""}));
    refused(&reply(&queue), "unknown-microspace");
    ask(&queue, "q2", json!({"microspace":"nowhere"}));
    refused(&reply(&queue), "unknown-microspace");
    assert_eq!(spawned(&rig), 0);
}

#[test]
fn the_role_and_a_taken_name_refuse_as_for_an_agent() {
    let rig = rig();
    let queue = loopback(&rig);
    // a role no level defines, named in the detail
    ask(&queue, "q1", json!({"role":"nonesuch"}));
    let said = reply(&queue);
    refused(&said, "other");
    assert!(said["detail"].as_str().unwrap_or_default().contains("nonesuch"), "{said}");
    // a name an inactive agent holds
    convo(&rig, "ms", "2026-11-01-100000+1100-scout", json!({"name":"Scout"}));
    ask(&queue, "q2", json!({}));
    refused(&reply(&queue), "name-taken");
    assert_eq!(spawned(&rig), 0);
}

#[test]
fn the_audit_entry_names_the_queue_tool_as_who_started_it() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = Rig::with(move |settings| {
        settings.state_dir = settings.root.join("state");
        settings.audit_dir = Some(audit);
    });
    std::fs::create_dir_all(rig.root.path().join(".macrospace/roles/review")).unwrap();
    let queue = loopback(&rig);
    ask(&queue, "q1", json!({"starter":"ms/someone-else"}));
    wait_for("the new agent's MICA", || spawned(&rig) == 1);
    let scout = rig.fake(0);
    convo(
        &rig,
        "ms",
        NEW,
        json!({"name":"Scout","starter":"ms/queue-tool","role":"review"}),
    );
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    assert_eq!(reply(&queue)["type"], "agent-started");
    rig.shutdown();
    let all = super::audit::entries(dir.path());
    let by: Vec<Value> = super::audit::of_kind(&all, "agent")
        .iter()
        .filter(|entry| entry["event"] == "started")
        .map(|entry| entry["by"].clone())
        .collect();
    assert_eq!(by, [json!("ms/queue-tool")], "{all:?}");
}

#[test]
fn the_cap_refuses_a_start() {
    let rig = Rig::with(|settings| {
        settings.state_dir = settings.root.join("state");
        settings.agent_cap = 1;
    });
    std::fs::create_dir_all(rig.root.path().join(".macrospace/roles/review")).unwrap();
    let queue = loopback(&rig);
    ask(&queue, "q1", json!({}));
    wait_for("the first start", || spawned(&rig) == 1);
    // the first holds no lock yet, but counts: the cap is full
    ask(&queue, "q2", json!({"name":"Other"}));
    refused(&reply(&queue), "microspace-full");
    assert_eq!(spawned(&rig), 1);
}

#[test]
fn two_quick_starts_of_one_name_start_one_agent() {
    let rig = rig();
    let queue = loopback(&rig);
    ask(&queue, "q1", json!({}));
    ask(&queue, "q2", json!({}));
    let said = reply(&queue);
    refused(&said, "name-taken");
    assert_eq!(said["req"], "q2");
    assert_eq!(spawned(&rig), 1);
}

#[test]
fn a_client_gone_before_the_answer_leaves_the_agent_running() {
    let rig = rig();
    let queue = loopback(&rig);
    ask(&queue, "q1", json!({}));
    wait_for("the new agent's MICA", || spawned(&rig) == 1);
    queue.0.input.close();
    let scout = rig.fake(0);
    convo(&rig, "ms", NEW, json!({"name":"Scout","starter":"ms/queue-tool","role":"review"}));
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    let other = rig.client();
    other.quiet();
    assert!(!scout.closed());
    assert!(!scout.killed());
}

#[test]
fn the_share_port_is_in_the_macrospaces_config_while_it_shares() {
    let rig = Rig::new();
    let file = rig.root.path().join(".macrospace/share-port.local");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let a = rig.client();
    assert!(!file.exists());
    a.send(json!({"type":"share","req":"r1","token":"t0k"}));
    assert!(matches!(a.next(), Outbound::Shared { port: 49152, .. }));
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "49152");
    a.send(json!({"type":"unshare","req":"r2"}));
    assert!(matches!(a.next(), Outbound::Unshared { .. }));
    a.quiet();
    assert!(!file.exists());
}

#[test]
fn a_new_agent_is_refused_while_a_red_alert_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("red-alert.toml");
    std::fs::write(
        &record,
        "topic = \"the cap\"\nstarted = \"2026-12-15T22:19:00+08:00\"\nby = \"human\"\n",
    )
    .unwrap();
    let rig = Rig::with(move |settings| {
        settings.state_dir = settings.root.join("state");
        settings.red_alert_file = Some(record.clone());
    });
    std::fs::create_dir_all(rig.root.path().join(".macrospace/roles/review")).unwrap();
    let queue = loopback(&rig);
    ask(&queue, "q1", json!({}));
    refused(&reply(&queue), "red-alert");
    assert_eq!(spawned(&rig), 0);
}
