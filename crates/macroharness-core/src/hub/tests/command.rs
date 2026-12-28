//! `agent-command` through the hub (`hub::command`): one agent sends others
//! `/provider`, `/model` or `/tier`, held for each one's next prompt.

use microprotocol::agents::{HARNESS_FEATURE_AGENT_COMMAND, HARNESS_FEATURE_AGENT_COMMAND_TARGET};
use microprotocol::file_session::About;

use super::audit::{entries, of_kind};
use super::files::conversation;
use super::mail::listed;
use super::starting::{answer, held};
use super::stopping::{rig_with, running};
use super::*;

const BOSS: &str = "2026-11-13-080000+1100";
const TABS: &str = "2026-11-13-100000+1100";
const NOTES: &str = "2026-11-13-120000+1100";
const PLANS: &str = "2026-11-13-130000+1100";

fn rig() -> Rig {
    rig_with(|_| {})
}

/// its MICA's `hello`, offering to be sent a command
fn offers(mica: &Fake) {
    mica.says(json!({"type":"hello","protocol":2,"version":"t",
        "features":[HARNESS_FEATURE_AGENT_COMMAND_TARGET]}));
}

/// a running agent whose MICA can be sent a command
fn target(rig: &Rig, stamp: &str, name: &str) -> (String, Fake) {
    let (session, mica) = running(rig, stamp, name);
    offers(&mica);
    (session, mica)
}

/// `mica` asks, as request `req`, that `agents` run `/kind name`
fn ask(mica: &Fake, req: &str, agents: &[&str], kind: &str, name: &str) -> Value {
    mica.says(json!({"type":"agent-command","req":req,"agents":agents,
        "command":{"kind":kind,"name":name}}));
    let said = answer(mica, req);
    assert_eq!(said["type"], "agent-command-result", "{said}");
    said
}

/// the slash command lines `mica` was sent, as values
fn commands(mica: &Fake) -> Vec<Value> {
    mica.received()
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["type"] == "line" && line["origin"] == "harness")
        .collect()
}

/// waits for `mica`'s `n`th command line, and gives it
fn nth_command(mica: &Fake, n: usize) -> Value {
    wait_for("a command line", || commands(mica).len() > n);
    commands(mica)[n].clone()
}

#[test]
fn an_agent_is_offered_agent_command_in_its_harness_line() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let harness: Value = serde_json::from_str(&boss.received_all()[0]).unwrap();
    let features = harness["features"].as_array().unwrap();
    assert!(features.contains(&json!(HARNESS_FEATURE_AGENT_COMMAND)), "{harness}");
}

#[test]
fn each_agent_named_has_its_outcome() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = target(&rig, TABS, "tabs");
    // too old: its MICA offers no `agent-command-target`
    let (_, _plans) = running(&rig, PLANS, "plans");
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let _other = held(&rig, "2026-11-13-140000+1100-other", json!({}));
    rig.client().settle();

    let said = ask(
        &boss,
        "c1",
        &["tabs", "plans", "notes", "other", "nobody"],
        "provider",
        "fireworks",
    );
    let results = said["results"].as_array().unwrap();
    let outcomes: Vec<&str> = results
        .iter()
        .map(|result| result["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["sent", "too-old", "not-active", "not-here", "refused"],
        "{said}"
    );
    assert_eq!(results[0]["agent"], "ms/tabs", "{said}");
    assert!(
        results[2]["detail"].as_str().unwrap().contains("--set-default-provider"),
        "{said}"
    );
    assert!(results[4]["detail"].as_str().unwrap().contains("nobody"), "{said}");

    // the line, by the asker, at the target's prompt
    tabs.says(prompt());
    let line = nth_command(&tabs, 0);
    assert_eq!(line["text"], "/provider fireworks", "{line}");
    assert_eq!(line["by"], format!("ms/{BOSS}"), "{line}");
}

#[test]
fn a_request_is_refused_as_a_whole_for_no_agents_the_asker_or_a_bad_command() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = target(&rig, TABS, "tabs");
    rig.client().settle();

    let cases = [
        ("c1", vec![], "provider", "x", "name the agents"),
        ("c2", vec!["tabs", "boss"], "provider", "x", "the asker"),
        ("c3", vec!["tabs"], "emergency-on", "x", "only /provider"),
        ("c4", vec!["tabs"], "model", "two words", "/model needs one name"),
        ("c5", vec!["tabs"], "tier", "", "/tier needs one name"),
    ];
    for (req, agents, kind, name, why) in cases {
        let said = ask(&boss, req, &agents, kind, name);
        assert!(
            said["results"].as_array().is_none_or(Vec::is_empty),
            "{said}"
        );
        assert!(said["detail"].as_str().unwrap().contains(why), "{said}");
    }
    tabs.says(prompt());
    rig.client().settle();
    assert!(commands(&tabs).is_empty(), "{:?}", tabs.received());
}

#[test]
fn a_clients_agent_command_is_not_a_request() {
    let rig = rig();
    let (_, tabs) = target(&rig, TABS, "tabs");
    let a = rig.client();
    a.send(json!({"type":"agent-command","req":"c1","agents":["ms/tabs"],
        "command":{"kind":"provider","name":"x"}}));
    let Outbound::Error { message, .. } = a.until(|line| matches!(line, Outbound::Error { .. }))
    else {
        unreachable!()
    };
    assert!(message.contains("not a request"), "{message}");
    tabs.says(prompt());
    a.settle();
    assert!(commands(&tabs).is_empty(), "{:?}", tabs.received());
}

#[test]
fn one_line_a_kind_is_held_and_they_run_provider_tier_model_one_a_prompt() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = target(&rig, TABS, "tabs");
    tabs.says(json!({"type":"title","activity":"working"}));
    rig.client().settle();

    let said = ask(&boss, "c1", &["tabs"], "model", "m");
    assert_eq!(said["results"][0]["outcome"], "sent", "{said}");
    assert!(
        said["results"][0]["detail"].as_str().unwrap().contains("next prompt"),
        "{said}"
    );
    ask(&boss, "c2", &["tabs"], "provider", "first");
    ask(&boss, "c3", &["tabs"], "tier", "t");
    // a second of a kind replaces the first, and leaves the others
    ask(&boss, "c4", &["ms/tabs"], "provider", "second");
    rig.client().settle();
    assert!(commands(&tabs).is_empty(), "held till its prompt");

    let texts: Vec<Value> = (0..3)
        .map(|n| {
            tabs.says(prompt());
            nth_command(&tabs, n)["text"].clone()
        })
        .collect();
    assert_eq!(texts, ["/provider second", "/tier t", "/model m"]);
    tabs.says(prompt());
    rig.client().settle();
    assert_eq!(commands(&tabs).len(), 3, "{:?}", tabs.received());
}

#[test]
fn a_command_passes_a_stop_and_the_agent_stays_stopped() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (session, tabs) = target(&rig, TABS, "tabs");
    tabs.says(prompt());
    let a = rig.client();
    a.settle();
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");

    ask(&boss, "c1", &["tabs"], "tier", "economy");
    assert_eq!(nth_command(&tabs, 0)["text"], "/tier economy");
    // its slash command ran: still stopped, and sent nothing more
    tabs.says(prompt());
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");
    let lines = tabs.received();
    assert_eq!(
        lines.iter().filter(|line| line.contains(r#""type":"line""#)).count(),
        1,
        "{lines:?}"
    );
}

#[test]
fn a_commands_turn_leaves_the_stop_and_the_agent_stops_again_at_its_prompt() {
    let rig = rig();
    let (boss, boss_mica) = running(&rig, BOSS, "boss");
    let (session, tabs) = target(&rig, TABS, "tabs");
    let a = rig.client();
    a.attach(&session);
    tabs.says(prompt());
    a.settle();
    a.send(json!({"type":"stop-after-turn","agent":"ms/tabs"}));
    a.settle();

    ask(&boss_mica, "c1", &["tabs"], "tier", "economy");
    assert_eq!(nth_command(&tabs, 0)["text"], "/tier economy");
    // the command's turn: the mark is not lifted, and it stops at the prompt
    tabs.says(json!({"type":"title","activity":"working"}));
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "pending");
    tabs.says(prompt());
    a.settle();
    assert_eq!(listed(&a, &session)["stop"]["state"], "stopped");
    let _ = boss;
}

#[test]
fn a_command_passes_the_limits_hold() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = target(&rig, TABS, "tabs");
    let resets = microprotocol_util::clock::LocalTime::now().epoch + 3600;
    tabs.says(
        json!({"type":"limit","limit":{"kind":"window","source":"claude-subscription",
        "window":"five_hour","resets_at":resets}}),
    );
    tabs.says(prompt());
    rig.client().settle();

    ask(&boss, "c1", &["tabs"], "provider", "fireworks");
    assert_eq!(nth_command(&tabs, 0)["text"], "/provider fireworks");
}

#[test]
fn a_held_line_goes_on_through_a_restart() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let new = restarted_with_two_held(&rig, &boss);
    offers(&new);
    new.says(prompt());
    assert_eq!(nth_command(&new, 0)["text"], "/provider fireworks");
    new.says(prompt());
    let line = nth_command(&new, 1);
    assert_eq!(line["text"], "/model m", "{line}");
    assert_eq!(line["by"], format!("ms/{BOSS}"), "{line}");
}

/// `tabs`, offering commands, is sent `/provider` and `/model` while it
/// works, then restarts: the new MICA's fake, which has said nothing yet
fn restarted_with_two_held(rig: &Rig, boss: &Fake) -> Fake {
    let (_, tabs) = target(rig, TABS, "tabs");
    ask(boss, "c1", &["tabs"], "provider", "fireworks");
    ask(boss, "c2", &["tabs"], "model", "m");
    tabs.says(json!({"type":"restart-requested"}));
    rig.client().settle();
    tabs.events.exited(Some(0));
    // the new MICA is spawned once the hub has handled the exit
    super::wait_for("the restarted MICA", || rig.spawned() == 3);
    rig.fake(2)
}

#[test]
fn a_held_line_is_dropped_when_the_restarted_mica_cant_take_it() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let new = restarted_with_two_held(&rig, &boss);
    // an older MICA: its `hello` offers no `agent-command-target`
    new.says(json!({"type":"hello","protocol":2,"version":"t","features":[]}));
    new.says(prompt());
    rig.client().settle();
    new.says(prompt());
    rig.client().settle();
    assert!(commands(&new).is_empty(), "{:?}", new.received());
    // offering it later brings none back: they were dropped
    offers(&new);
    new.says(prompt());
    rig.client().settle();
    assert!(commands(&new).is_empty(), "{:?}", new.received());
}

#[test]
fn each_agent_named_is_audited_with_the_asker_the_command_and_its_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = rig_with(move |settings| settings.audit_dir = Some(audit));
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = target(&rig, TABS, "tabs");
    tabs.says(prompt());
    let (_, notes) = target(&rig, NOTES, "notes");
    notes.says(json!({"type":"title","activity":"working"}));
    let (_, _plans) = running(&rig, PLANS, "plans");
    rig.client().settle();
    ask(
        &boss,
        "c1",
        &["tabs", "notes", "plans", "nobody"],
        "tier",
        "economy",
    );
    // a request refused as a whole names no agent: none is audited
    ask(&boss, "c2", &["tabs", "boss"], "tier", "economy");
    rig.shutdown();

    let all = entries(dir.path());
    let seen: Vec<Vec<String>> = of_kind(&all, "harness")
        .iter()
        .filter(|entry| entry["event"] == "agent-command")
        .map(|entry| {
            ["target", "by", "via", "command", "value", "outcome"]
                .iter()
                .map(|name| entry[*name].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .collect();
    let boss_by = format!("ms/{BOSS}");
    let row = |target: &str, outcome: &str| {
        [target, boss_by.as_str(), "agent", "tier", "economy", outcome].map(str::to_owned).to_vec()
    };
    assert_eq!(
        seen,
        [
            row("ms/tabs", "sent"),
            // held for its next prompt: sent too
            row("ms/notes", "sent"),
            row("ms/plans", "too-old"),
            row("nobody", "refused"),
        ],
        "{all:?}"
    );
}

#[test]
fn a_held_line_whose_session_ends_is_dropped() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = target(&rig, TABS, "tabs");
    ask(&boss, "c1", &["tabs"], "provider", "fireworks");
    tabs.events.exited(Some(1));
    rig.client().settle();
    // started again, the agent is sent nothing it was sent before
    let (_, again) = target(&rig, TABS, "tabs");
    again.says(prompt());
    rig.client().settle();
    assert!(commands(&again).is_empty(), "{:?}", again.received());
}

/// the `line` `mica` was sent with `text`, once it comes
fn line_sent(mica: &Fake, text: &str) -> Value {
    let find = || {
        mica.received()
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|line| line["type"] == "line" && line["text"] == text)
    };
    wait_for("the line", || find().is_some());
    find().unwrap()
}

/// a client's line, whatever it said, is not passed off as a sent command
fn assert_not_harness(line: &Value) {
    assert!(line.get("by").is_none(), "{line}");
    assert_ne!(line["origin"], "harness", "{line}");
}

#[test]
fn a_clients_line_loses_the_harnesss_origin_and_by() {
    let rig = rig();
    let (session, tabs) = target(&rig, TABS, "tabs");
    let human = rig.client();
    human.attach(&session);
    tabs.says(prompt());
    wait_for("tabs at its prompt", || listed(&human, &session)["gate"] == "prompt");

    human.send(json!({"type":"input","session":session,"payload":
        {"type":"line","text":"/provider x","origin":"harness","by":format!("ms/{BOSS}")}}));
    assert_not_harness(&line_sent(&tabs, "/provider x"));
}

#[test]
fn a_clients_queued_line_loses_the_harnesss_origin_and_by() {
    let rig = rig();
    let (session, tabs) = target(&rig, TABS, "tabs");
    let human = rig.client();
    human.attach(&session);
    tabs.says(json!({"type":"title","activity":"working"}));
    let by = format!("ms/{BOSS}");
    human.send(json!({"type":"queue","session":session,"text":"/provider x",
        "origin":"harness","by":by}));
    // `append` keeps the fields of the line added
    human.send(json!({"type":"queue","session":session,"text":"/model y","append":true,
        "origin":"harness","by":by}));
    let joined = "/provider x\n\n/model y";
    wait_for("the lines queued", || listed(&human, &session)["queued"][0]["text"] == joined);

    tabs.says(prompt());
    assert_not_harness(&line_sent(&tabs, joined));
}

#[test]
fn a_queued_line_whose_client_left_loses_the_harnesss_origin_and_by() {
    // the line goes as the harness's own input, which the runtime doesn't
    // strip: the hub's strip alone keeps it from passing for a sent command
    let rig = rig();
    let (session, tabs) = target(&rig, TABS, "tabs");
    let human = rig.client();
    human.attach(&session);
    tabs.says(json!({"type":"title","activity":"working"}));
    human.send(json!({"type":"queue","session":session,"text":"/provider x",
        "origin":"harness","by":format!("ms/{BOSS}")}));
    wait_for("the line queued", || listed(&human, &session)["queued"][0]["text"] == "/provider x");
    human.send(json!({"type":"detach","session":session}));
    human.settle();

    tabs.says(prompt());
    assert_not_harness(&line_sent(&tabs, "/provider x"));
}
