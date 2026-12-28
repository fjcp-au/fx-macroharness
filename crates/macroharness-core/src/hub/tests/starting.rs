//! Agents starting agents: a folder agent's `start-agent` and `list-agents`,
//! answered by the hub and seen by no client (`hub::starting`).

use super::*;
use microprotocol::agents::{AgentEntry, AgentState, AgentStatus, Role};
use microprotocol::ui_events::ORIGIN_AGENT;
use std::sync::Once;

/// the asking agent's conversation, and the one it starts
const CALLER: &str = "2026-11-05-100000+1100-tabs";
pub(super) const CALLER_STAMP: &str = "2026-11-05-100000+1100";
pub(super) const NEW_STAMP: &str = "2026-11-20-090000+1100";
pub(super) const NEW: &str = "2026-11-20-090000+1100-scout";

/// this test binary counts as a MICA, as it holds the locks itself
fn as_mica() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| microharness_convos::lock::accept_program_prefix("macroharness_core-"));
}

fn rig() -> Rig {
    let rig = Rig::with(|settings| settings.state_dir = settings.root.join("state"));
    // a start's role needs a folder at some level (054519): `review` has one here
    std::fs::create_dir_all(rig.root.path().join(".macrospace/roles/review")).unwrap();
    rig
}

/// a conversation of `microspace` under the rig's root, its meta `extra`
pub(super) fn convo(rig: &Rig, microspace: &str, id: &str, extra: Value) -> PathBuf {
    let dir = rig
        .root
        .path()
        .join(microspace)
        .join(".microspace/convos")
        .join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = json!({"format":"mica-conversation-meta","version":2});
    meta.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    dir
}

/// a conversation of `ms`, held as a MICA holds it
pub(super) fn held(rig: &Rig, id: &str, extra: Value) -> microharness_convos::Lock {
    as_mica();
    hold(&convo(rig, "ms", id, extra))
}

/// an agent session at `ms`, its conversation announced: its client, id and
/// fake
pub(super) fn caller(rig: &Rig) -> (Watcher, String, Fake) {
    convo(rig, "ms", CALLER, json!({"name":"Tabs"}));
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":CALLER_STAMP}));
    a.event();
    (a, session, mica)
}

/// the `start-agent` of request `s1` (for `Scout`, a review, to look at x),
/// with `extra` fields over it
pub(super) fn ask(mica: &Fake, extra: Value) {
    let mut line = json!({
        "type":"start-agent","req":"s1","name":"Scout","provider":"","model":"",
        "role":"review","task":"look at x"
    });
    line.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    mica.says(line);
}

/// what the hub has sent the fake, past its `harness` line
pub(super) fn told(fake: &Fake) -> Vec<Value> {
    fake.received()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// the answer with this `req` the fake has been sent, once it has
pub(super) fn answer(fake: &Fake, req: &str) -> Value {
    let found = || told(fake).into_iter().find(|line| line["req"] == req);
    wait_for("an answer", || found().is_some());
    found().unwrap()
}

/// the value after `flag` in a fake's command line
fn flag(fake: &Fake, flag: &str) -> Option<String> {
    let args = &fake.launch.args;
    let at = args.iter().position(|arg| arg == flag)?;
    args.get(at + 1).cloned()
}

fn refused(answer: &Value, reason: &str) {
    assert_eq!(answer["type"], "start-refused", "{answer}");
    assert_eq!(answer["reason"], reason, "{answer}");
}

#[test]
fn an_agent_is_offered_start_agent_in_its_harness_line() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    assert!(mica.received_all()[0].contains("start-agent"));
}

#[test]
fn a_start_is_answered_once_the_agent_is_up_and_recorded() {
    let rig = rig();
    // the user level defines the role, so the answer warns of nothing
    std::fs::create_dir_all(rig.root.path().join("no-user-config/roles/review")).unwrap();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({"provider":"fast","model":"small"}));
    // a new agent session, with no watcher, started as a client's start is
    let Outbound::SessionStarted { session: new, .. } = a.next() else {
        panic!("not session-started")
    };
    // MICA makes the conversation, and writes the starter and role in
    convo(
        &rig,
        "ms",
        NEW,
        json!({"name":"Scout","starter":format!("ms/{CALLER_STAMP}"),"role":"review"}),
    );
    let scout = rig.fake(1);
    assert_eq!(flag(&scout, "--name").as_deref(), Some("Scout"));
    assert_eq!(flag(&scout, "--pin-provider").as_deref(), Some("fast"));
    assert_eq!(flag(&scout, "--pin-model").as_deref(), Some("small"));
    assert_eq!(flag(&scout, "--role").as_deref(), Some("review"));
    // an older MICA's start-agent carries neither: neither flag is passed
    assert_eq!(flag(&scout, "--tier"), None);
    assert_eq!(flag(&scout, "--home"), None);
    assert_eq!(
        flag(&scout, "--starter").unwrap(),
        format!("ms/{CALLER_STAMP}")
    );
    // nothing is answered before it says which conversation it has
    a.quiet();
    assert!(told(&mica).is_empty());
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    let said = answer(&mica, "s1");
    assert_eq!(
        said,
        json!({"type":"agent-started","req":"s1","address":"ms/scout","session":new})
    );
    // no client sees either line
    a.quiet();
    // its summary carries its starter (as the agent's current address) and role
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = a.next() else {
        panic!("not sessions")
    };
    let summary = sessions
        .iter()
        .find(|info| info.session == new)
        .and_then(|info| info.summary.clone())
        .unwrap();
    assert_eq!(summary["starter"], "ms/tabs");
    assert_eq!(summary["role"], "review");
    // the old run log is not written (the audit trail has the start)
    assert!(!rig.root.path().join("state/reports").exists());
}

/// a start for `role`, answered once its agent is up: the caller's client
/// and fake, the answer, and the new agent's fake
fn started_as(rig: &Rig, role: &str) -> (Watcher, Fake, Value, Fake) {
    let (a, _session, mica) = caller(rig);
    ask(&mica, json!({"role":role}));
    let Outbound::SessionStarted { .. } = a.next() else {
        panic!("not session-started")
    };
    convo(rig, "ms", NEW, json!({"name":"Scout","starter":format!("ms/{CALLER_STAMP}"),"role":role}));
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    let said = answer(&mica, "s1");
    (a, mica, said, scout)
}

#[test]
fn a_start_takes_any_role_name_and_list_agents_shows_it() {
    let rig = rig();
    std::fs::create_dir_all(rig.root.path().join("ms/.microspace/roles/code-reviewer")).unwrap();
    let (_a, mica, said, scout) = started_as(&rig, "code-reviewer");
    assert_eq!(flag(&scout, "--role").as_deref(), Some("code-reviewer"));
    assert_eq!(said["type"], "agent-started", "{said}");
    assert!(said.get("warning").is_none(), "{said}");
    // a session here holding no lock isn't listed: an inactive agent of the role is
    convo(&rig, "ms", "2026-11-02-100000+1100-checker", json!({"role":"code-reviewer"}));
    let entry = listed(&mica, "l1", |entry| entry.address == "ms/checker");
    assert_eq!(entry.role.as_str(), "code-reviewer");
}

#[test]
fn a_role_no_level_defines_is_refused_naming_the_defined_ones() {
    // 054519 (001219): the agent would run with no role instructions
    let rig = rig();
    std::fs::create_dir_all(rig.root.path().join(".macrospace/roles/designer")).unwrap();
    let (_a, _session, mica) = caller(&rig);
    ask(&mica, json!({"role":"design"}));
    let said = answer(&mica, "s1");
    refused(&said, "other");
    let detail = said["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("\"design\""), "{said}");
    assert!(detail.ends_with("the defined roles: designer, review"), "{said}");
    // nothing was started: only the caller's own session was spawned
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1);
}

/// the macrospace's `config.toml` (mitp's file for a macrospace level's list), naming `folder`
fn packages_at_macrospace(rig: &Rig, folder: &str) {
    let text = format!("[level]\npackages = [{folder:?}]\n");
    std::fs::write(rig.root.path().join(".macrospace/config.toml"), text).unwrap();
}

#[test]
fn a_role_only_in_a_package_starts() {
    // 050103: a level's `[level] packages` folders count as part of the level
    let rig = rig();
    let package = rig.root.path().join("installed");
    std::fs::create_dir_all(package.join("roles/wow-role")).unwrap();
    packages_at_macrospace(&rig, package.to_str().unwrap());
    let (_a, _mica, said, scout) = started_as(&rig, "wow-role");
    assert_eq!(flag(&scout, "--role").as_deref(), Some("wow-role"));
    assert_eq!(said["type"], "agent-started", "{said}");
}

#[test]
fn a_missing_package_folder_refuses_the_start_naming_key_and_file() {
    let rig = rig();
    packages_at_macrospace(&rig, "/no/such/installed/folder");
    let (_a, _session, mica) = caller(&rig);
    ask(&mica, json!({"role":"review"}));
    let said = answer(&mica, "s1");
    refused(&said, "other");
    let detail = said["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("[level] packages") && detail.contains("config.toml"), "{said}");
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1);
}

#[test]
fn other_the_default_role_is_never_warned_of() {
    let rig = rig();
    let (_a, _mica, said, _scout) = started_as(&rig, "other");
    assert_eq!(said["type"], "agent-started", "{said}");
    assert!(said.get("warning").is_none(), "{said}");
}

#[test]
fn an_empty_role_is_other() {
    let rig = rig();
    let (_a, _mica, said, scout) = started_as(&rig, "");
    assert_eq!(flag(&scout, "--role").as_deref(), Some("other"));
    assert_eq!(said["type"], "agent-started", "{said}");
    assert!(said.get("warning").is_none(), "{said}");
}

#[test]
fn a_role_that_is_no_folder_name_is_refused() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    ask(&mica, json!({"role":"../x"}));
    let said = answer(&mica, "s1");
    refused(&said, "other");
    assert!(said["detail"].as_str().unwrap().contains("not a role name"), "{said}");
    // only the caller's own session was spawned
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1);
}

/// the summary of session `id`, as a client's `list` has it
pub(super) fn summary_of(a: &Watcher, id: &str) -> Value {
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = a.next() else {
        panic!("not sessions")
    };
    sessions
        .iter()
        .find(|info| info.session == id)
        .and_then(|info| info.summary.clone())
        .unwrap()
}

#[test]
fn an_overlong_meta_tier_or_home_is_left_out_of_the_summary() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({"provider":"fast","model":"small"}));
    let Outbound::SessionStarted { session: new, .. } = a.next() else {
        panic!("not session-started")
    };
    // a hand-edited meta's too-long values: unknown, as MICA's would be
    convo(
        &rig,
        "ms",
        NEW,
        json!({"name":"Scout","tier":"t".repeat(201),"home":"d".repeat(1025)}),
    );
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    answer(&mica, "s1");
    a.quiet();
    let summary = summary_of(&a, &new);
    assert!(summary.get("tier").is_none(), "{summary}");
    assert!(summary.get("home").is_none(), "{summary}");
}

#[test]
fn a_start_with_a_tier_and_a_home_pins_the_tier_and_passes_the_home() {
    let rig = rig();
    std::fs::create_dir_all(rig.root.path().join("ms/docs")).unwrap();
    let (a, _session, mica) = caller(&rig);
    ask(
        &mica,
        json!({"provider":"fast","model":"small","tier":"small","home":"docs"}),
    );
    let Outbound::SessionStarted { session: new, .. } = a.next() else {
        panic!("not session-started")
    };
    convo(
        &rig,
        "ms",
        NEW,
        json!({"name":"Scout","role":"review","tier":"small","home":"docs"}),
    );
    let scout = rig.fake(1);
    assert_eq!(flag(&scout, "--tier").as_deref(), Some("small"));
    assert_eq!(flag(&scout, "--home").as_deref(), Some("docs"));
    assert_eq!(
        flag(&scout, "--pin-provider"),
        None,
        "the tier replaces the pair"
    );
    assert_eq!(flag(&scout, "--pin-model"), None);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    answer(&mica, "s1");
    a.quiet();
    // before MICA tells its own, the meta's pin and home stand in
    let summary = summary_of(&a, &new);
    assert_eq!(summary["tier"], "small");
    assert_eq!(summary["home"], "docs");
    // then MICA's word wins: the resolved tier, and the home it tells
    scout.says(json!({"type":"provider-changed","name":"fast","tier":"large"}));
    scout.says(json!({"type":"cwd-changed","cwd":".","home":"."}));
    wait_for("MICA's home", || summary_of(&a, &new)["home"] == ".");
    assert_eq!(summary_of(&a, &new)["tier"], "large");
    // an older MICA tells a provider and no tier: none, not the stale pin
    scout.says(json!({"type":"provider-changed","name":"fast"}));
    wait_for("no tier", || summary_of(&a, &new).get("tier").is_none());
}

#[test]
fn a_started_agents_row_names_its_package_from_the_start() {
    let rig = rig();
    std::fs::create_dir_all(rig.root.path().join("ms/docs")).unwrap();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({}));
    // before MICA says a word: the package its name makes (113131)
    let Outbound::SessionStarted {
        session: new,
        summary,
        ..
    } = a.next()
    else {
        panic!("not session-started")
    };
    let summary = summary.unwrap();
    // (a debug build's test suffix: the sandbox refuses writes under `*.agent`)
    assert_eq!(summary["package"], "scout.agent-test", "{summary}");
    // started in a home: its package is there
    ask(&mica, json!({"req":"s2","name":"Helper","home":"docs"}));
    let Outbound::SessionStarted { summary, .. } = a.next() else {
        panic!("not session-started")
    };
    let summary = summary.unwrap();
    assert_eq!(summary["package"], "docs/helper.agent-test", "{summary}");
    // its conversation known: the package found on disk wins
    super::delete::package_dir(&rig, "team/scout.agent-test", NEW_STAMP);
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    answer(&mica, "s1");
    wait_for("the package on disk", || {
        summary_of(&a, &new)["package"] == "team/scout.agent-test"
    });
}

#[test]
fn a_package_missed_at_the_first_output_keeps_its_guess_and_is_read_later() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({}));
    let Outbound::SessionStarted { session: new, .. } = a.next() else {
        panic!("not session-started")
    };
    // the first output names a conversation whose package isn't listed yet
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    answer(&mica, "s1");
    a.quiet();
    // the made package stands, so the row keeps its name (150942)
    assert_eq!(summary_of(&a, &new)["package"], "scout.agent-test");
    // the package is listed: a later output reads it, and it wins
    super::delete::package_dir(&rig, "team/scout.agent-test", NEW_STAMP);
    scout.says(json!({"type":"provider-changed","name":"fast"}));
    wait_for("the package on disk", || {
        summary_of(&a, &new)["package"] == "team/scout.agent-test"
    });
}

#[test]
fn a_package_read_is_tried_at_most_a_few_times_inside_a_window_and_a_gap_apart() {
    let gap = macroharness_spaces::conversations::MISS_RESCAN_GAP;
    let mut tries = PackageTries::default();
    assert!(tries.due(), "the first try is due at once");
    tries.last = Some(Instant::now());
    assert!(!tries.due(), "not within the gap of the last");
    tries.last = Some(Instant::now() - gap - Duration::from_millis(1));
    assert!(tries.due(), "a gap after the last");
    tries.count = PACKAGE_TRIES;
    assert!(!tries.due(), "never past the cap, so the guess stays");
    tries.count = 0;
    tries.born = Instant::now() - PACKAGE_TRY_WINDOW - Duration::from_secs(1);
    assert!(!tries.due(), "never after the window");
}

#[test]
fn a_package_that_is_not_listed_costs_a_scan_only_a_gap_apart_and_none_when_watched() {
    for (watched, relist) in [(false, Duration::ZERO), (true, Duration::from_secs(3600))] {
        let rig = Rig::with(|settings| {
            settings.state_dir = settings.root.join("state");
            settings.relist = relist;
        });
        std::fs::create_dir_all(rig.root.path().join(".macrospace/roles/review")).unwrap();
        let (a, _session, mica) = caller(&rig);
        ask(&mica, json!({}));
        let Outbound::SessionStarted { .. } = a.next() else {
            panic!("not session-started")
        };
        let scout = rig.fake(1);
        scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
        answer(&mica, "s1");
        a.quiet();
        let convos = rig.root.path().join("ms/.microspace/convos");
        let scans = || macroharness_spaces::conversations::caller_scans(&convos);
        let before = scans();
        // outputs follow at once, the package still not listed
        for _ in 0..8 {
            scout.says(json!({"type":"provider-changed","name":"fast"}));
        }
        a.quiet();
        let rose = scans() - before;
        if watched {
            assert_eq!(rose, 0, "a watched store's try is a lookup");
        } else {
            assert!(rose <= 1, "tries a gap apart, not one per output: {rose}");
        }
    }
}

#[test]
fn an_agent_with_no_start_name_is_not_read_again() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    // its conversation has no package (an old-store one), and no `name`
    // came with its start: nothing to guess from, nothing to retry
    let convos = rig.root.path().join("ms/.microspace/convos");
    let before = macroharness_spaces::conversations::caller_scans(&convos);
    for _ in 0..5 {
        mica.says(json!({"type":"provider-changed","name":"fast"}));
    }
    // each line reaches the watcher as an event: take them before the ping
    for _ in 0..5 {
        a.event();
    }
    a.quiet();
    assert_eq!(
        macroharness_spaces::conversations::caller_scans(&convos),
        before
    );
}

#[test]
fn a_new_agent_in_a_subfolder_shows_there_before_mica_tells_its_own() {
    let rig = rig();
    std::fs::create_dir_all(rig.root.path().join("ms/docs")).unwrap();
    let a = rig.client();
    a.send(json!({"type":"start","kind":"agent","location":"ms",
        "payload":{"cwd":"./docs/","home":"docs/"}}));
    let Outbound::Started { session, .. } = a.next() else {
        panic!("not started")
    };
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    // before MICA says a word: the start's folder, never the root
    let summary = summary_of(&a, &session);
    assert_eq!(summary["cwd"], "docs", "{summary}");
    assert_eq!(summary["home"], "docs", "{summary}");
    // its conversation known, its meta holding another home: the start's wins
    convo(&rig, "ms", NEW, json!({"name":"Scout","home":"elsewhere"}));
    let mica = rig.fake(0);
    mica.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    a.event();
    let summary = summary_of(&a, &session);
    assert_eq!(summary["cwd"], "docs", "{summary}");
    assert_eq!(summary["home"], "docs", "{summary}");
    // then MICA's word wins
    mica.says(json!({"type":"cwd-changed","cwd":"docs/api","home":"."}));
    a.event();
    let summary = summary_of(&a, &session);
    assert_eq!(summary["cwd"], "docs/api", "{summary}");
    assert_eq!(summary["home"], ".", "{summary}");
}

#[test]
fn once_mica_tells_its_folder_the_starts_never_stands_in_even_for_one_too_long() {
    let rig = rig();
    std::fs::create_dir_all(rig.root.path().join("ms/docs")).unwrap();
    let a = rig.client();
    a.send(json!({"type":"start","kind":"agent","location":"ms",
        "payload":{"cwd":"docs","home":"docs"}}));
    let Outbound::Started { session, .. } = a.next() else {
        panic!("not started")
    };
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    let mica = rig.fake(0);
    let long = "d".repeat(1025);
    mica.says(json!({"type":"cwd-changed","cwd":long,"home":long}));
    a.event();
    let summary = summary_of(&a, &session);
    assert_eq!(summary.get("cwd"), None, "{summary}");
    assert_ne!(summary["home"], "docs", "{summary}");
}

#[test]
fn a_start_with_a_home_outside_the_microspace_is_refused() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({"home":".."}));
    let said = answer(&mica, "s1");
    refused(&said, "other");
    assert_eq!(said["detail"], "home \"..\" is outside the microspace");
    a.quiet();
}

#[test]
fn the_task_is_the_new_agents_first_line_at_its_first_prompt_and_only_then() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    convo(&rig, "ms", NEW, json!({"name":"Scout"}));
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    answer(&mica, "s1");
    // held, not sent, until MICA is at a prompt
    a.quiet();
    assert!(scout.received().is_empty());
    scout.says(prompt());
    a.quiet();
    assert_eq!(
        scout.received(),
        [json!({"type":"line","text":"look at x","origin":ORIGIN_AGENT}).to_string()]
    );
    // the next prompt has nothing more to send
    scout.says(prompt());
    a.quiet();
    assert_eq!(scout.received().len(), 1);
}

#[test]
fn an_empty_task_sends_nothing() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({"task":"  "}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    answer(&mica, "s1");
    scout.says(prompt());
    a.quiet();
    assert!(scout.received().is_empty());
}

#[test]
fn a_restart_before_the_first_prompt_keeps_the_task() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    convo(&rig, "ms", NEW, json!({"name":"Scout"}));
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    answer(&mica, "s1");
    scout.says(json!({"type":"restart-requested"}));
    scout.events.exited(Some(0));
    wait_for("the replacement", || {
        rig.spawner.spawned.lock().unwrap().len() == 3
    });
    let replacement = rig.fake(2);
    replacement.says(prompt());
    wait_for("the task", || !replacement.received().is_empty());
    assert_eq!(
        replacement.received(),
        [json!({"type":"line","text":"look at x","origin":ORIGIN_AGENT}).to_string()]
    );
    assert!(scout.received().is_empty());
}

/// another agent, which a started agent's `/agent X` switches to
const SWITCHED_TO: &str = "2026-12-03-200000+1100";

/// a start not yet up whose agent switches is refused, never answered
/// with the other agent, and its task stays with it
#[test]
fn a_start_whose_agent_switches_before_it_is_up_is_refused() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    let scout = rig.fake(1);
    scout.says(json!({"type":"switch-requested","agent":SWITCHED_TO}));
    let said = answer(&mica, "s1");
    refused(&said, "other");
    assert!(
        said["detail"].as_str().unwrap().contains("switched"),
        "{said}"
    );
    wait_for("the other agent", || rig.spawned() == 3);
    let other = rig.fake(2);
    other.says(json!({"type":"conversation-changed","id":"notes","stamp":SWITCHED_TO}));
    other.says(prompt());
    std::thread::sleep(Duration::from_millis(300));
    assert!(other.received().is_empty(), "{:?}", other.received());
    let answers = told(&mica).iter().filter(|line| line["req"] == "s1").count();
    assert_eq!(answers, 1);
}

/// unlike a restart, a switch before the first prompt leaves the task
/// with the agent it was given to
#[test]
fn a_switch_before_the_first_prompt_leaves_the_task() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    convo(&rig, "ms", NEW, json!({"name":"Scout"}));
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    assert_eq!(answer(&mica, "s1")["type"], "agent-started");
    scout.says(json!({"type":"switch-requested","agent":SWITCHED_TO}));
    wait_for("the other agent", || rig.spawned() == 3);
    let other = rig.fake(2);
    other.says(prompt());
    std::thread::sleep(Duration::from_millis(300));
    assert!(other.received().is_empty(), "{:?}", other.received());
    assert!(scout.received().is_empty());
}

#[test]
fn a_microspace_outside_the_macrospace_or_unknown_is_refused() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    // a folder in the macrospace that is no microspace
    std::fs::create_dir_all(rig.root.path().join("plain")).unwrap();
    for (n, microspace) in ["nowhere", "plain", "../elsewhere", "/nowhere/else"]
        .into_iter()
        .enumerate()
    {
        let req = format!("u{n}");
        ask(&mica, json!({"req":req,"microspace":microspace}));
        let said = answer(&mica, &req);
        refused(&said, "unknown-microspace");
        // the full sentence: MICA shows start-agent's detail as it is
        assert_eq!(
            said["detail"],
            format!("no microspace {microspace:?} in this macrospace; the known ones: ms")
        );
    }
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1);
}

/// a link to a microspace, and a folder whose `.microspace` is a link, are
/// no microspaces to start an agent in
#[test]
fn a_linked_microspace_is_refused() {
    use std::os::unix::fs::symlink;
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    let root = rig.root.path();
    symlink(root.join("ms"), root.join("linked")).unwrap();
    std::fs::create_dir(root.join("fake")).unwrap();
    symlink(root.join("ms/.microspace"), root.join("fake/.microspace")).unwrap();
    for (n, microspace) in ["linked", "fake"].into_iter().enumerate() {
        let req = format!("l{n}");
        ask(&mica, json!({"req":req,"microspace":microspace}));
        refused(&answer(&mica, &req), "unknown-microspace");
    }
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1);
}

#[test]
fn another_microspace_of_the_macrospace_may_be_named_by_path() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    std::fs::create_dir_all(rig.root.path().join("other/.microspace")).unwrap();
    ask(&mica, json!({"microspace":"other"}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    let scout = rig.fake(1);
    // started over there, as the caller's agent
    assert_eq!(scout.launch.dir.file_name().unwrap(), "other");
    assert_eq!(
        flag(&scout, "--starter").unwrap(),
        format!("ms/{CALLER_STAMP}")
    );
}

#[test]
fn a_full_microspace_refuses_and_lists_its_agents() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    // a lock short of the cap, and the asking agent's own session, which holds none
    let _alpha = held(
        &rig,
        "2026-11-01-100000+1100-alpha",
        json!({"name":"Alpha"}),
    );
    let _beta = held(
        &rig,
        "2026-11-02-100000+1100-beta",
        json!({"role":"coding"}),
    );
    let _gamma = held(
        &rig,
        "2026-11-03-100000+1100-gamma",
        json!({"starter":microprotocol::agents::STARTER_FELIX}),
    );
    let _others = more_locks(&rig, 4);
    ask(&mica, json!({}));
    let said = answer(&mica, "s1");
    refused(&said, "microspace-full");
    let active: Vec<AgentEntry> = serde_json::from_value(said["active"].clone()).unwrap();
    let addresses: Vec<&str> = active.iter().map(|entry| entry.address.as_str()).collect();
    assert_eq!(addresses, full_addresses());
    assert_eq!(active[1].role, Role::new("coding"));
    assert_eq!(active[2].starter, microprotocol::agents::STARTER_FELIX);
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1);
}

#[test]
fn the_cap_is_the_settings_agent_cap() {
    let rig = Rig::with(|settings| {
        settings.state_dir = settings.root.join("state");
        settings.agent_cap = 2;
    });
    let (_a, _session, mica) = caller(&rig);
    // the asking agent's session and one lock: two, the cap
    let _alpha = held(&rig, "2026-11-01-100000+1100-alpha", json!({}));
    ask(&mica, json!({}));
    let said = answer(&mica, "s1");
    refused(&said, "microspace-full");
    let detail = said["detail"].as_str().unwrap();
    assert!(detail.ends_with("the most is 2"), "{detail}");
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1);
}

#[test]
fn a_file_agents_lock_is_counted_and_a_session_with_no_lock_yet_too() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    let _alpha = held(&rig, "2026-11-01-100000+1100-alpha", json!({}));
    let _beta = held(&rig, "2026-11-02-100000+1100-beta", json!({}));
    let _file = held(
        &rig,
        "2026-11-03-100000+1100-notes",
        json!({"about":{"kind":"file","path":"a.md"}}),
    );
    let _others = more_locks(&rig, 5);
    // two locks short of the cap, and the caller: room for one more
    ask(&mica, json!({}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    rig.fake(1)
        .says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    assert_eq!(answer(&mica, "s1")["type"], "agent-started");
    // the new session holds no lock yet in this test: it counts, and that fills the cap
    ask(&mica, json!({"req":"s2","name":"Other"}));
    refused(&answer(&mica, "s2"), "microspace-full");
}

#[test]
fn a_name_in_use_is_refused_whatever_its_case_or_spacing() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    convo(&rig, "ms", "2026-11-01-100000+1100-scout", json!({}));
    ask(&mica, json!({"name":"SCOUT"}));
    refused(&answer(&mica, "s1"), "name-taken");
    ask(&mica, json!({"req":"s2","name":"!!"}));
    refused(&answer(&mica, "s2"), "other");
    assert_eq!(rig.spawner.spawned.lock().unwrap().len(), 1);
}

#[test]
fn a_name_held_by_an_inactive_agent_names_it_and_the_next_free_suffix() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    convo(&rig, "ms", "2026-11-01-100000+1100-designer-2", json!({}));
    convo(&rig, "ms", "2026-11-02-100000+1100-designer-3", json!({}));
    ask(&mica, json!({"name":"designer-3"}));
    let said = answer(&mica, "s1");
    refused(&said, "name-taken");
    assert_eq!(
        said["detail"],
        "designer-3 is taken by ms/designer-3 (inactive: mail wakes it with its old context); \
         designer-4 is free"
    );
}

#[test]
fn a_name_held_by_an_active_agent_says_to_mail_it() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    let _designer = held(&rig, "2026-11-02-100000+1100-designer-3", json!({}));
    ask(&mica, json!({"name":"Designer 3"}));
    let said = answer(&mica, "s1");
    refused(&said, "name-taken");
    assert_eq!(
        said["detail"],
        "designer-3 is taken by ms/designer-3 (active: mail it the work); designer-2 is free"
    );
}

#[test]
fn a_name_held_by_a_file_agent_names_its_file() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    convo(
        &rig,
        "ms",
        "2026-11-03-100000+1100-notes",
        json!({"about":{"kind":"file","path":"docs/x.md"}}),
    );
    ask(&mica, json!({"name":"notes"}));
    let said = answer(&mica, "s1");
    refused(&said, "name-taken");
    assert_eq!(said["detail"], "notes is taken by a file agent on docs/x.md; notes-2 is free");
}

#[test]
fn an_agent_that_exits_on_a_bad_provider_or_model_says_so() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({"provider":"nope"}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    let first = rig.fake(1);
    first.events.stderr("unknown provider \"nope\"");
    first.events.exited(Some(2));
    let said = answer(&mica, "s1");
    refused(&said, "bad-provider");
    assert_eq!(said["detail"], "unknown provider \"nope\"");

    ask(&mica, json!({"req":"s2","name":"Second","model":"huge"}));
    wait_for("the second", || {
        rig.spawner.spawned.lock().unwrap().len() == 3
    });
    let second = rig.fake(2);
    second.events.stderr("no model \"huge\"");
    second.events.exited(Some(2));
    let said = answer(&mica, "s2");
    refused(&said, "bad-model");
    assert_eq!(said["detail"], "no model \"huge\"");
}

#[test]
fn an_agent_that_exits_with_no_words_is_refused_as_other() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    rig.fake(1).events.exited(Some(3));
    let said = answer(&mica, "s1");
    refused(&said, "other");
    assert!(
        said["detail"].as_str().unwrap().contains("code 3"),
        "{said}"
    );
}

#[test]
fn an_agent_that_never_comes_up_is_refused_and_stopped() {
    let rig = Rig::with(|settings| {
        settings.state_dir = settings.root.join("state");
        settings.start_timeout = Duration::from_millis(100);
    });
    std::fs::create_dir_all(rig.root.path().join(".macrospace/roles/review")).unwrap();
    let (a, _session, mica) = caller(&rig);
    ask(&mica, json!({}));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    let scout = rig.fake(1);
    let said = answer(&mica, "s1");
    refused(&said, "other");
    wait_for("it to be stopped", || scout.closed());
}

#[test]
fn list_agents_lists_the_microspaces_active_agents_then_the_inactive() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    let _alpha = held(
        &rig,
        "2026-11-01-100000+1100-alpha",
        json!({
            "name":"Alpha","provider":"p","model":"m","starter":microprotocol::agents::STARTER_FELIX,"role":"coding",
            "tier":"large","started":"2026-11-01 10:00:00+11:00"
        }),
    );
    let _beta = held(
        &rig,
        "2026-11-02-100000+1100-beta",
        json!({"starter":format!("ms/{CALLER_STAMP}"),"role":"design"}),
    );
    // not held: inactive, listed after the active
    convo(&rig, "ms", "2026-11-03-100000+1100-idle", json!({}));
    mica.says(json!({"type":"list-agents","req":"l1"}));
    let said = answer(&mica, "l1");
    assert_eq!(said["type"], "agents");
    let agents: Vec<AgentEntry> = serde_json::from_value(said["agents"].clone()).unwrap();
    assert_eq!(
        agents,
        [
            AgentEntry {
                name: "Alpha".into(),
                address: "ms/alpha".into(),
                starter: microprotocol::agents::STARTER_FELIX.into(),
                role: Role::new("coding"),
                provider: "p/m".into(),
                tier: Some("large".into()),
                state: AgentState::Unknown,
                // held by a MICA outside this harness
                status: Some(AgentStatus::ActiveElsewhere),
                started: Some("2026-11-01 10:00:00+11:00".into()),
                file: None,
                limit: None,
                stop: None,
            },
            AgentEntry {
                name: "beta".into(),
                address: "ms/beta".into(),
                starter: "ms/tabs".into(),
                role: Role::new("design"),
                provider: String::new(),
                tier: None,
                state: AgentState::Unknown,
                status: Some(AgentStatus::ActiveElsewhere),
                started: None,
                file: None,
                limit: None,
                stop: None,
            },
            AgentEntry {
                name: "idle".into(),
                address: "ms/idle".into(),
                starter: String::new(),
                role: Role::default(),
                provider: String::new(),
                tier: None,
                state: AgentState::Unknown,
                status: Some(AgentStatus::Inactive),
                started: None,
                file: None,
                limit: None,
                stop: None,
            },
        ]
    );
}

#[test]
fn list_agents_lists_the_inactive_newest_first_and_a_stopped_one_with_mail() {
    // the hub counts the mail it prompts for
    let rig = Rig::with(|settings| {
        settings.state_dir = settings.root.join("state");
        settings.mail_prompts = true;
        settings.mail_timing.settle = Duration::ZERO;
    });
    let (a, _session, mica) = caller(&rig);
    let _alpha = held(&rig, "2026-11-01-100000+1100-alpha", json!({}));
    convo(
        &rig,
        "ms",
        "2026-11-02-100000+1100-old",
        json!({"role":"review","starter":microprotocol::agents::STARTER_FELIX,"tier":"small","provider":"p","model":"m"}),
    );
    convo(&rig, "ms", "2026-11-03-100000+1100-helper", json!({"role":"coding"}));
    // the helper is stopped, and has mail waiting
    a.send(json!({"type":"stop-after-turn","agent":"ms/helper"}));
    a.settle();
    let mover = rig.mover(&a);
    rig.report(&mover, &[("m1.md", Some("2026-11-03-100000+1100"))], None);
    // the report may land after the ask: ask until it has
    let asked = std::cell::Cell::new(0);
    let list = || -> Vec<AgentEntry> {
        asked.set(asked.get() + 1);
        let req = format!("l{}", asked.get());
        mica.says(json!({"type":"list-agents","req":req}));
        serde_json::from_value(answer(&mica, &req)["agents"].clone()).unwrap()
    };
    wait_for("the helper's mail counted", || {
        list()
            .iter()
            .any(|entry| entry.status == Some(AgentStatus::StoppedHasMail))
    });
    let agents = list();
    // the caller runs here and holds no lock: it is neither
    let found: Vec<(&str, Role, Option<AgentStatus>)> = agents
        .iter()
        .map(|entry| (entry.address.as_str(), entry.role.clone(), entry.status))
        .collect();
    assert_eq!(
        found,
        [
            ("ms/alpha", Role::default(), Some(AgentStatus::ActiveElsewhere)),
            ("ms/helper", Role::new("coding"), Some(AgentStatus::StoppedHasMail)),
            ("ms/old", Role::new("review"), Some(AgentStatus::Inactive)),
        ]
    );
    let old = &agents[2];
    assert_eq!(
        (old.starter.as_str(), old.tier.as_deref(), old.provider.as_str(), old.state),
        (microprotocol::agents::STARTER_FELIX, Some("small"), "p/m", AgentState::Unknown)
    );
    assert!(agents[1].stop.is_some());
}

#[test]
fn normal_mail_starts_an_inactive_agent_at_once_whatever_the_settle_wait() {
    // 161441: a long `mail-wait` holds mail for a running agent only; mail
    // for an agent that is not running starts it at once; the first nudge
    // after the start still waits the settle
    let rig = Rig::with(|settings| {
        settings.state_dir = settings.root.join("state");
        settings.mail_prompts = true;
        settings.mail_timing.settle = Duration::from_secs(30);
    });
    let a = rig.client();
    convo(&rig, "ms", "2026-11-03-100000+1100-helper", json!({"role":"coding"}));
    let mover = rig.mover(&a);
    // the mover is the one spawn so far
    assert_eq!(rig.spawned(), 1, "only the mover");
    rig.report(&mover, &[("m1.md", Some("2026-11-03-100000+1100"))], None);
    wait_for("the helper started for its mail, well inside 30 s", || rig.spawned() == 2);
    let args = rig.fake(1).launch.args.join(" ");
    assert!(args.contains("2026-11-03-100000+1100"), "started on {args}");
}

/// `mica`'s `list-agents` of its own microspace, answered: the one entry
/// `wanted` picks
fn listed(mica: &Fake, req: &str, wanted: impl Fn(&AgentEntry) -> bool) -> AgentEntry {
    mica.says(json!({"type":"list-agents","req":req}));
    let agents: Vec<AgentEntry> = serde_json::from_value(answer(mica, req)["agents"].clone()).unwrap();
    let all: Vec<String> = agents.iter().map(|entry| format!("{} ({})", entry.address, entry.role)).collect();
    agents.into_iter().find(wanted).unwrap_or_else(|| panic!("no such entry in {all:?}"))
}

#[test]
fn list_agents_gives_the_status_of_a_folder_agent_this_harness_runs() {
    let rig = rig();
    // its MICA reports the test's own pid: the lock the test holds is its
    *rig.spawner.pid.lock().unwrap() = Some(std::process::id());
    let (_a, _session, mica) = caller(&rig);
    as_mica();
    let _lock = hold(&rig.root.path().join("ms/.microspace/convos").join(CALLER));
    let tabs = |entry: &AgentEntry| entry.address == "ms/tabs";
    // before its first state
    let entry = listed(&mica, "l1", tabs);
    assert_eq!((entry.state, entry.status), (AgentState::Unknown, Some(AgentStatus::Starting)));
    mica.says(prompt());
    let entry = listed(&mica, "l2", tabs);
    assert_eq!((entry.state, entry.status), (AgentState::Idle, Some(AgentStatus::Idle)));
}

#[test]
fn list_agents_gives_the_status_of_a_file_agent() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    let root = rig.root.path();
    std::fs::write(root.join("ms/docs/a.md"), "# A\n").unwrap();
    let id = "2026-11-13-100000+1100-notes";
    let about = macroharness_spaces::files::linked(&root.join("ms"), "docs/a.md");
    super::files::conversation(root, id, &about);
    as_mica();
    let _lock = hold(&super::files::convos(root).join(id));
    // the file's agent reports the test's own pid: the lock is its
    *rig.spawner.pid.lock().unwrap() = Some(std::process::id());
    let b = rig.client();
    let (_file, agent) = rig.start(&b);
    agent.says(json!({"type":"conversation-changed","id":id,"stamp":"2026-11-13-100000+1100"}));
    b.event();
    // the agent's lines come on its own connection: list until they land
    let asked = std::cell::Cell::new(0);
    let listed_as = |state: AgentState, status: AgentStatus| {
        super::wait_for("the file agent's listed state", || {
            asked.set(asked.get() + 1);
            let entry = listed(&mica, &format!("l{}", asked.get()), |entry| entry.file.is_some());
            entry.state == state && entry.status.as_ref() == Some(&status)
        });
    };
    agent.says(json!({"type":"title","activity":"working"}));
    listed_as(AgentState::Working, AgentStatus::WaitingOnAi);
    agent.says(json!({"type":"title","activity":"idle"}));
    agent.says(prompt());
    listed_as(AgentState::Idle, AgentStatus::Idle);
}

#[test]
fn list_agents_names_another_microspace_and_refuses_an_unknown_one() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    as_mica();
    let _other = hold(&convo(
        &rig,
        "other",
        "2026-11-01-100000+1100-omega",
        json!({"name":"Omega"}),
    ));
    mica.says(json!({"type":"list-agents","req":"l1","microspace":"other"}));
    let said = answer(&mica, "l1");
    assert_eq!(said["agents"][0]["address"], "other/omega");
    mica.says(json!({"type":"list-agents","req":"l2","microspace":"nowhere"}));
    let said = answer(&mica, "l2");
    refused(&said, "unknown-microspace");
    // the known ones alone (MICA names what was asked): the caller's own,
    // the only one with a session
    assert_eq!(said["detail"], "the known ones: ms");
    // the caller's own: none are held
    mica.says(json!({"type":"list-agents","req":"l3"}));
    assert!(answer(&mica, "l3")["agents"]
        .as_array()
        .is_none_or(Vec::is_empty));
}

#[test]
fn list_agents_all_lists_every_known_microspace_grouped_in_code_order() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    // `other` is known by its microbox alone; `stray` is known to nobody
    let _omega = hold(&convo(&rig, "other", "2026-11-01-100000+1100-omega", json!({})));
    let _stray = hold(&convo(&rig, "stray", "2026-11-01-100000+1100-stray", json!({})));
    let _alpha = held(&rig, "2026-11-02-100000+1100-alpha", json!({}));
    let mover = rig.mover(&a);
    let root = rig.root.path();
    let inbox = |dir: &str, code: &str| {
        json!({"path":root.join(dir).display().to_string(),"address":code,"state":"ok",
            "waiting":0,"held":0,"inbox":0,"inbox_messages":[]})
    };
    mover.says(json!({"type":"microboxes","microboxes":[inbox("other", "aaa"), inbox("ms", "ms")]}));
    let addresses = |said: &Value| -> Vec<String> {
        let agents: Vec<AgentEntry> = serde_json::from_value(said["agents"].clone()).unwrap();
        agents.into_iter().map(|agent| agent.address).collect()
    };
    // the report may land after the ask: ask until it has
    let asked = std::cell::Cell::new(0);
    wait_for("both microspaces listed", || {
        asked.set(asked.get() + 1);
        let req = format!("all{}", asked.get());
        mica.says(json!({"type":"list-agents","req":req,"microspace":"all"}));
        addresses(&answer(&mica, &req)).len() == 2
    });
    mica.says(json!({"type":"list-agents","req":"l1","microspace":" all "}));
    assert_eq!(addresses(&answer(&mica, "l1")), ["aaa/omega", "ms/alpha"]);
    // an unknown one names them all, by code
    mica.says(json!({"type":"list-agents","req":"l2","microspace":"nowhere"}));
    assert_eq!(answer(&mica, "l2")["detail"], "the known ones: aaa, ms");
}

#[test]
fn list_agents_all_wins_over_a_microspace_coded_all() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    let _omega = hold(&convo(&rig, "other", "2026-11-01-100000+1100-omega", json!({})));
    let _alpha = held(&rig, "2026-11-02-100000+1100-alpha", json!({}));
    let mover = rig.mover(&a);
    let path = rig.root.path().join("other").display().to_string();
    mover.says(json!({"type":"microboxes","microboxes":[{"path":path,"address":"all",
        "state":"ok","waiting":0,"held":0,"inbox":0,"inbox_messages":[]}]}));
    let addresses = |said: &Value| -> Vec<String> {
        let agents: Vec<AgentEntry> = serde_json::from_value(said["agents"].clone()).unwrap();
        agents.into_iter().map(|agent| agent.address).collect()
    };
    // the report may land after the ask: ask until it has
    let asked = std::cell::Cell::new(0);
    wait_for("the microbox's microspace listed", || {
        asked.set(asked.get() + 1);
        let req = format!("all{}", asked.get());
        mica.says(json!({"type":"list-agents","req":req,"microspace":"all"}));
        addresses(&answer(&mica, &req)).len() == 2
    });
    // every known microspace's, not the one coded `all` alone
    mica.says(json!({"type":"list-agents","req":"l1","microspace":"all"}));
    assert_eq!(addresses(&answer(&mica, "l1")), ["all/omega", "ms/alpha"]);
}

#[test]
fn a_scratch_microspace_is_known_only_to_its_own_agents() {
    let rig = rig();
    let (a, _session, mica) = caller(&rig);
    let (_location, _scratch_session, scratch) = rig.scratch_new(&a, None);
    // not in the macrospace: not known to the caller
    mica.says(json!({"type":"list-agents","req":"l1","microspace":"nowhere"}));
    assert_eq!(answer(&mica, "l1")["detail"], "the known ones: ms");
    // its own agent knows its own, beside the macrospace's
    scratch.says(json!({"type":"list-agents","req":"l2","microspace":"nowhere"}));
    let detail = answer(&scratch, "l2")["detail"].as_str().unwrap().to_owned();
    assert!(detail.starts_with("the known ones: "), "{detail}");
    assert!(detail.contains("ms"), "{detail}");
    assert_ne!(detail, "the known ones: ms");
}

const FILE_ID: &str = "2026-11-13-100000+1100-notes";
const FILE_STAMP: &str = "2026-11-13-100000+1100";

/// the agent of the file `docs/a.md`, running and holding its
/// conversation's lock as a MICA does (its session's pid is the lock's):
/// its client, its fake and the lock
fn file_agent(rig: &Rig) -> (Watcher, Fake, microharness_convos::Lock) {
    as_mica();
    let root = rig.root.path();
    std::fs::write(root.join("ms/docs/a.md"), "# A\n").unwrap();
    super::files::conversation(
        root,
        FILE_ID,
        &macroharness_spaces::files::linked(&root.join("ms"), "docs/a.md"),
    );
    let a = rig.client();
    *rig.spawner.pid.lock().unwrap() = Some(std::process::id());
    let (_session, mica) = rig.start(&a);
    *rig.spawner.pid.lock().unwrap() = None;
    mica.says(json!({"type":"conversation-changed","id":FILE_ID,"stamp":FILE_STAMP}));
    a.event();
    let lock = hold(&super::files::convos(root).join(FILE_ID));
    (a, mica, lock)
}

#[test]
fn a_file_agent_is_offered_start_agent_and_starts_a_helper_as_its_starter() {
    let rig = rig();
    let (a, mica, _lock) = file_agent(&rig);
    assert!(mica.received_all()[0].contains("start-agent"));
    ask(&mica, json!({}));
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    // the file's agent, then the helper: its starter is the file
    // conversation
    let scout = rig.fake(1);
    assert_eq!(
        flag(&scout, "--starter").unwrap(),
        format!("ms/{FILE_STAMP}")
    );
    convo(
        &rig,
        "ms",
        NEW,
        json!({"name":"Scout","starter":format!("ms/{FILE_STAMP}"),"role":"review"}),
    );
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    let said = answer(&mica, "s1");
    assert_eq!(said["type"], "agent-started", "{said}");
    assert_eq!(said["address"], "ms/scout");
}

#[test]
fn list_agents_lists_a_file_agent_with_its_file() {
    let rig = rig();
    let (_a, mica, _lock) = file_agent(&rig);
    let _alpha = held(&rig, "2026-11-01-100000+1100-alpha", json!({}));
    mica.says(json!({"type":"list-agents","req":"l1"}));
    let said = answer(&mica, "l1");
    let agents: Vec<AgentEntry> = serde_json::from_value(said["agents"].clone()).unwrap();
    let found: Vec<(&str, Option<&str>)> = agents
        .iter()
        .map(|entry| (entry.address.as_str(), entry.file.as_deref()))
        .collect();
    assert_eq!(found, [("ms/alpha", None), ("ms/notes", Some("docs/a.md"))]);
}

#[test]
fn a_file_conversation_nobody_holds_is_listed_inactive_with_its_file() {
    let rig = rig();
    as_mica();
    let root = rig.root.path();
    std::fs::write(root.join("ms/docs/a.md"), "# A\n").unwrap();
    super::files::conversation(
        root,
        FILE_ID,
        &macroharness_spaces::files::linked(&root.join("ms"), "docs/a.md"),
    );
    let (_a, _session, mica) = caller(&rig);
    // no lock: nobody holds it
    mica.says(json!({"type":"list-agents","req":"l1"}));
    let agents: Vec<AgentEntry> =
        serde_json::from_value(answer(&mica, "l1")["agents"].clone()).unwrap();
    let found: Vec<(&str, Option<&str>, Option<AgentStatus>)> = agents
        .iter()
        .map(|entry| (entry.address.as_str(), entry.file.as_deref(), entry.status))
        .collect();
    assert_eq!(found, [("ms/notes", Some("docs/a.md"), Some(AgentStatus::Inactive))]);
}

#[test]
fn file_agents_count_towards_the_cap_and_are_listed_as_active_in_a_refusal() {
    let rig = rig();
    let (a, mica, _lock) = file_agent(&rig);
    let _alpha = held(&rig, "2026-11-01-100000+1100-alpha", json!({}));
    let _beta = held(&rig, "2026-11-02-100000+1100-beta", json!({}));
    let _gamma = held(&rig, "2026-11-03-100000+1100-gamma", json!({}));
    let _others = more_locks(&rig, 5);
    // a lock short of the cap, the file's own counted once: room for one more
    ask(&mica, json!({}));
    a.until(|line| matches!(line, Outbound::SessionStarted { .. }));
    // the helper holds no lock yet in this test: it counts, and that fills the cap
    ask(&mica, json!({"req":"s2","name":"Other"}));
    let said = answer(&mica, "s2");
    refused(&said, "microspace-full");
    let active: Vec<AgentEntry> = serde_json::from_value(said["active"].clone()).unwrap();
    let addresses: Vec<&str> = active.iter().map(|entry| entry.address.as_str()).collect();
    let mut expected: Vec<String> = full_addresses().into_iter().filter(|a| a != "ms/a4").collect();
    expected.push("ms/notes".into());
    assert_eq!(addresses, expected);
}

/// locks held by agents `a<first>` up to one short of the cap, dated by
/// their number, to fill a microspace up to the cap
fn more_locks(rig: &Rig, first: usize) -> Vec<microharness_convos::Lock> {
    (first..CAP)
        .map(|n| held(rig, &format!("2026-11-{n:02}-100000+1100-a{n}"), json!({})))
        .collect()
}

/// the addresses of `alpha`, `beta`, `gamma` and the agents of
/// `more_locks(rig, 4)`, in the order a refusal lists them
fn full_addresses() -> Vec<String> {
    let mut addresses: Vec<String> = ["ms/alpha", "ms/beta", "ms/gamma"].map(String::from).into();
    addresses.extend((4..CAP).map(|n| format!("ms/a{n}")));
    addresses
}

#[test]
fn a_start_agent_line_it_cannot_read_is_refused_as_other() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    ask(&mica, json!({"name": 5}));
    let said = answer(&mica, "s1");
    refused(&said, "other");
    assert!(said["detail"].as_str().unwrap().contains("can't read"), "{said}");
}

#[test]
fn a_list_agents_line_it_cannot_read_is_answered_with_none() {
    let rig = rig();
    let (_a, _session, mica) = caller(&rig);
    mica.says(json!({"type":"list-agents","req":"l1","microspace":5}));
    let said = answer(&mica, "l1");
    assert_eq!(said["type"], "agents", "{said}");
    assert_eq!(said["agents"], json!([]), "{said}");
}
