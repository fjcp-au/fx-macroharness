//! Agent lines through the hub (`hub::agent_lines`): each line of the
//! allowed list answered with one `tool-answer`, its checks, and every
//! other wire request from an agent refused and recorded.

use microprotocol::file_session::About;

use super::audit::{entries, of_kind};
use super::files::conversation;
use super::starting::answer;
use super::*;

const BOSS: &str = "2026-11-13-080000+1100";
const TABS: &str = "2026-11-13-100000+1100";
const NOTES: &str = "2026-11-13-120000+1100";

fn rig() -> Rig {
    rig_with(|_| {})
}

fn rig_with(more: impl FnOnce(&mut Settings)) -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/test-state")).unwrap();
    std::fs::create_dir_all(root.path().join("ms/.microspace/mail")).unwrap();
    Rig::over(root, |settings| {
        settings.summary_interval = Duration::ZERO;
        settings.stop_timeout = Duration::from_millis(50);
        more(settings);
    })
}

/// a folder agent of `ms`, running in a session of its own
fn running(rig: &Rig, stamp: &str, name: &str) -> (String, Fake) {
    conversation(rig.root.path(), &format!("{stamp}-{name}"), &About::Folder);
    let (session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":name,"stamp":stamp}));
    (session, mica)
}

/// as `running`, then idle at its prompt
fn idle(rig: &Rig, stamp: &str, name: &str) -> (String, Fake) {
    let (session, mica) = running(rig, stamp, name);
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    (session, mica)
}

/// the line's answer, checked as a `tool-answer` for it
fn answered(fake: &Fake, req: &str, line: &str) -> Value {
    let said = answer(fake, req);
    assert_eq!(said["type"], "tool-answer", "{said}");
    assert_eq!(said["line"], line, "{said}");
    said
}

fn refused_with(said: &Value, words: &str) {
    assert_eq!(said["ok"], false, "{said}");
    assert!(said["detail"].as_str().unwrap().contains(words), "{said}");
}

fn blank() -> String {
    json!({"type":"line","text":""}).to_string()
}

#[test]
fn an_agent_is_offered_a_feature_per_line() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let harness: Value = serde_json::from_str(&boss.received_all()[0]).unwrap();
    let features = harness["features"].as_array().unwrap();
    for line in [
        "microspaces",
        "make-microspace",
        "pause",
        "unpause",
        "nominate",
        "relink",
        "repair",
        "mover-deliver",
        "mover-restart",
        "resume-go",
        "restart-agent",
        "archive-conversation",
    ] {
        assert!(features.contains(&json!(format!("line-{line}"))), "{line}: {harness}");
    }
}

#[test]
fn microspaces_is_answered_with_the_list() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    boss.says(json!({"type":"microspaces","req":"l1"}));
    let said = answered(&boss, "l1", "microspaces");
    assert_eq!(said["ok"], true, "{said}");
    assert_eq!(said["result"]["type"], "microspaces", "{said}");
    let items = said["result"]["items"].as_array().unwrap();
    assert!(items.iter().any(|item| item["location"] == "ms"), "{said}");
}

#[test]
fn pause_puts_another_agent_to_sleep_and_unpause_wants_one_asleep() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = idle(&rig, TABS, "tabs");
    rig.client().settle();

    // asleep already, or not: `unpause` is the request's own refusal
    boss.says(json!({"type":"unpause","req":"u1","agent":"tabs"}));
    refused_with(&answered(&boss, "u1", "unpause"), "isn't asleep");

    boss.says(json!({"type":"pause","req":"p1","agent":"ms/tabs"}));
    let said = answered(&boss, "p1", "pause");
    assert_eq!(said["ok"], true, "{said}");
    assert_eq!(said["result"]["type"], "pausing", "{said}");
    wait_for("the first blank Enter", || tabs.received().contains(&blank()));

    // itself, mid-turn: not idle
    boss.says(json!({"type":"pause","req":"p2"}));
    refused_with(&answered(&boss, "p2", "pause"), "isn't idle");

    // an agent that runs nowhere
    boss.says(json!({"type":"pause","req":"p3","agent":"nobody"}));
    assert_eq!(answered(&boss, "p3", "pause")["ok"], false);
}

#[test]
fn an_idle_pause_sleeps_every_other_idle_agent_of_the_microspace() {
    let rig = rig();
    let (_, boss) = idle(&rig, BOSS, "boss");
    let (_, tabs) = idle(&rig, TABS, "tabs");
    let (_, notes) = running(&rig, NOTES, "notes");
    notes.says(json!({"type":"title","activity":"working"}));
    rig.client().settle();

    boss.says(json!({"type":"pause","req":"p1","idle":true}));
    let said = answered(&boss, "p1", "pause");
    assert_eq!(said["ok"], true, "{said}");
    let paused = said["result"]["paused"].as_array().unwrap();
    assert_eq!(paused.len(), 1, "{said}");
    assert!(paused[0].as_str().unwrap().starts_with("ms/"), "{said}");
    let awake = said["result"]["awake"].as_array().unwrap();
    assert_eq!(awake.len(), 1, "{said}");
    wait_for("tabs's blank Enter", || tabs.received().contains(&blank()));
    assert!(!boss.received().contains(&blank()), "never the caller");
    assert!(!notes.received().contains(&blank()), "never a working agent");
}

#[test]
fn nominate_is_only_for_the_callers_own_microspace() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let other = rig.root.path().join("other/.microspace");
    std::fs::create_dir_all(other.join("mail")).unwrap();
    let far = other.join(format!("convos/{TABS}-far"));
    std::fs::create_dir_all(&far).unwrap();
    let meta = json!({"format":"mica-conversation-meta","version":2,"about":About::Folder});
    std::fs::write(far.join("meta.json"), meta.to_string()).unwrap();

    boss.says(json!({"type":"nominate","req":"n1","agent":"other/far"}));
    refused_with(&answered(&boss, "n1", "nominate"), "another microspace");

    // its own: the request goes through
    boss.says(json!({"type":"nominate","req":"n2"}));
    let said = answered(&boss, "n2", "nominate");
    assert_eq!(said["ok"], true, "{said}");
    assert_eq!(said["result"]["type"], "nominated", "{said}");
}

#[test]
fn make_microspace_refuses_a_microspace_and_a_dot_macrospace_and_makes_a_folder() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    std::fs::create_dir_all(rig.root.path().join("Code Base")).unwrap();

    boss.says(json!({"type":"make-microspace","req":"m1","location":"ms"}));
    refused_with(&answered(&boss, "m1", "make-microspace"), "a microspace already");
    boss.says(json!({"type":"make-microspace","req":"m2","location":".macrospace"}));
    refused_with(&answered(&boss, "m2", "make-microspace"), ".macrospace");
    boss.says(json!({"type":"make-microspace","req":"m3","location":"Code Base/.MacroSpace/x"}));
    refused_with(&answered(&boss, "m3", "make-microspace"), ".macrospace");
    boss.says(json!({"type":"make-microspace","req":"m4","location":"../outside"}));
    assert_eq!(answered(&boss, "m4", "make-microspace")["ok"], false);
    assert!(rig.maker.plans().is_empty());

    boss.says(json!({"type":"make-microspace","req":"m5","location":"Code Base"}));
    wait_for("the plan", || !rig.maker.plans().is_empty());
    std::fs::create_dir_all(rig.root.path().join("Code Base/.microspace/mail")).unwrap();
    rig.maker.finish(0, Ok(()));
    let said = answered(&boss, "m5", "make-microspace");
    assert_eq!(said["ok"], true, "{said}");
    assert_eq!(said["result"]["type"], "microspace-made", "{said}");
    assert_eq!(said["result"]["location"], "Code Base", "{said}");
}

#[test]
fn the_mover_lines_reach_the_mover_and_are_refused_without_one() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    boss.says(json!({"type":"mover-deliver","req":"d1"}));
    refused_with(&answered(&boss, "d1", "mover-deliver"), "no mail mover");

    let a = rig.client();
    let mover = rig.mover(&a);
    boss.says(json!({"type":"mover-deliver","req":"d2"}));
    assert_eq!(answered(&boss, "d2", "mover-deliver")["ok"], true);
    boss.says(json!({"type":"mover-restart","req":"d3"}));
    assert_eq!(answered(&boss, "d3", "mover-restart")["ok"], true);
    let deliver = json!({"type":"collect-deliver"}).to_string();
    let restart = json!({"type":"restart"}).to_string();
    wait_for("both lines", || {
        let got = mover.received_all();
        got.contains(&deliver) && got.contains(&restart)
    });
}

#[test]
fn any_other_request_from_an_agent_is_refused_and_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = rig_with(move |settings| settings.audit_dir = Some(audit));
    let (_, boss) = running(&rig, BOSS, "boss");
    let (tabs_session, tabs) = idle(&rig, TABS, "tabs");
    rig.client().settle();

    boss.says(json!({"type":"stop","req":"x1","session":tabs_session}));
    refused_with(&answered(&boss, "x1", "stop"), "no stop line");
    boss.says(json!({"type":"input","req":"x2","session":tabs_session,
                     "payload":{"type":"line","text":"hi"}}));
    refused_with(&answered(&boss, "x2", "input"), "no input line");
    boss.says(json!({"type":"share","req":"x3","token":"fake-token"}));
    refused_with(&answered(&boss, "x3", "share"), "no share line");
    rig.client().settle();
    assert!(!tabs.closed(), "never stopped");
    assert!(!tabs.received().iter().any(|line| line.contains("hi")), "never typed to");
    rig.shutdown();

    let all = entries(dir.path());
    let seen: Vec<(String, String, String)> = of_kind(&all, "harness")
        .iter()
        .filter(|entry| entry["event"] == "agent-line-refused")
        .map(|entry| {
            let field = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
            (field("line"), field("by"), field("via"))
        })
        .collect();
    let by = format!("ms/{BOSS}");
    let row = |line: &str| (line.to_owned(), by.clone(), "agent".to_owned());
    assert_eq!(seen, [row("stop"), row("input"), row("share")], "{all:?}");
    assert!(!format!("{all:?}").contains("fake-token"), "never a value");
}


#[test]
fn a_line_it_cannot_read_is_answered_with_why() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    boss.says(json!({"type":"pause","req":"b1","agent":5}));
    refused_with(&answered(&boss, "b1", "pause"), "can't read");
}

#[test]
fn a_session_with_no_agent_stamp_yet_is_refused_every_line() {
    let rig = rig();
    let (_, bare) = rig.start(&rig.client());
    for (n, line) in [
        "microspaces",
        "pause",
        "unpause",
        "nominate",
        "mover-deliver",
        "mover-restart",
        "resume-go",
        "restart-agent",
    ]
    .into_iter()
    .enumerate()
    {
        let req = format!("s{n}");
        bare.says(json!({"type":line,"req":req,"agent":"tabs"}));
        refused_with(&answered(&bare, &req, line), "no agent stamp yet");
    }
    bare.says(json!({"type":"make-microspace","req":"m","location":"x"}));
    refused_with(&answered(&bare, "m", "make-microspace"), "no agent stamp yet");
    bare.says(json!({"type":"relink","req":"r","agent":"tabs","path":"p"}));
    refused_with(&answered(&bare, "r", "relink"), "no agent stamp yet");
    bare.says(json!({"type":"repair","req":"e","agent":"tabs"}));
    refused_with(&answered(&bare, "e", "repair"), "no agent stamp yet");
}

#[test]
fn relink_and_repair_name_an_agent_and_refuse_one_that_is_not_there() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, _tabs) = idle(&rig, TABS, "tabs");
    rig.client().settle();

    boss.says(json!({"type":"relink","req":"l1","agent":"nobody","path":"p"}));
    assert_eq!(answered(&boss, "l1", "relink")["ok"], false);
    boss.says(json!({"type":"repair","req":"e1","agent":"nobody"}));
    assert_eq!(answered(&boss, "e1", "repair")["ok"], false);

    // a real agent: the request is made and answered, whatever it finds
    boss.says(json!({"type":"relink","req":"l2","agent":"tabs","path":"p","replace":true}));
    let said = answered(&boss, "l2", "relink");
    assert!(said["ok"].is_boolean(), "{said}");
    boss.says(json!({"type":"repair","req":"e2","agent":"tabs"}));
    let said = answered(&boss, "e2", "repair");
    assert!(said["ok"].is_boolean(), "{said}");
}

/// as `idle`, its conversation's `meta.json` naming `starter` (`CODE/STAMP`)
fn idle_started_by(rig: &Rig, stamp: &str, name: &str, starter: &str) -> (String, Fake) {
    conversation(rig.root.path(), &format!("{stamp}-{name}"), &About::Folder);
    let meta = rig
        .root
        .path()
        .join(format!("ms/.microspace/convos/{stamp}-{name}/meta.json"));
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(&meta).unwrap()).unwrap();
    value["starter"] = json!(starter);
    std::fs::write(&meta, value.to_string()).unwrap();
    let (session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":name,"stamp":stamp}));
    mica.says(json!({"type":"title","activity":"idle"}));
    mica.says(prompt());
    (session, mica)
}

#[test]
fn restart_agent_restarts_a_child_at_once_and_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = rig_with(move |settings| settings.audit_dir = Some(audit));
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = idle_started_by(&rig, TABS, "tabs", &format!("ms/{BOSS}"));
    rig.client().settle();

    boss.says(json!({"type":"restart-agent","req":"r1","agent":"tabs","reason":"stuck"}));
    let said = answered(&boss, "r1", "restart-agent");
    assert_eq!(said["ok"], true, "{said}");
    wait_for("the child's MICA to be taken down", || tabs.closed());
    rig.shutdown();

    let all = entries(dir.path());
    let restarts: Vec<Value> = of_kind(&all, "harness")
        .into_iter()
        .filter(|entry| entry["event"] == "agent-restart")
        .collect();
    assert_eq!(restarts.len(), 1, "{all:?}");
    let entry = &restarts[0];
    assert_eq!(entry["by"], format!("ms/{BOSS}"), "{entry}");
    assert_eq!(entry["target"], "ms/tabs", "{entry}");
    assert_eq!(entry["why"], "child", "{entry}");
    assert_eq!(entry["reason"], "stuck", "{entry}");
}

#[test]
fn restart_agent_on_a_non_child_needs_approval_and_does_nothing_until_approved() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    // human started it, so no agent's restart of it goes without his y/N
    let (_, tabs) = idle_started_by(&rig, TABS, "tabs", microprotocol::agents::STARTER_FELIX);
    rig.client().settle();

    boss.says(json!({"type":"restart-agent","req":"r1","agent":"tabs"}));
    let said = answered(&boss, "r1", "restart-agent");
    assert_eq!(said["ok"], false, "{said}");
    assert_eq!(said["result"]["needs"], "approval", "{said}");
    assert_eq!(said["result"]["running"], json!([]), "{said}");
    rig.client().settle();
    assert!(!tabs.closed(), "nothing was done");

    boss.says(json!({"type":"restart-agent","req":"r2","agent":"tabs","approved":true}));
    let said = answered(&boss, "r2", "restart-agent");
    assert_eq!(said["ok"], true, "{said}");
    wait_for("the agent's MICA to be taken down", || tabs.closed());
}

#[test]
fn restart_agent_refuses_the_caller_and_an_agent_that_is_not_running() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    rig.client().settle();

    boss.says(json!({"type":"restart-agent","req":"r1","agent":"boss"}));
    refused_with(&answered(&boss, "r1", "restart-agent"), "restart yourself");
    boss.says(json!({"type":"restart-agent","req":"r2","agent":"nobody"}));
    refused_with(&answered(&boss, "r2", "restart-agent"), "mail starts it");
    boss.says(json!({"type":"restart-agent","req":"r3"}));
    assert_eq!(answered(&boss, "r3", "restart-agent")["ok"], false);
}

/// the toolbox of `mica` opens shell 1 and reports it busy
pub(super) fn busy_shell(rig: &Rig, mica: &Fake) {
    use std::io::Write;
    let link = mica.link.clone().expect("spawned with a shell link");
    let cwd = rig.root.path().join("ms");
    for frame in [
        json!({"type":"shell-opened","shell":"1","cwd":cwd.to_str().unwrap(),"sandboxed":true}),
        json!({"type":"shell-info","shell":"1","info":{
            "name":"1","sandboxed":true,"busy":true,"worker":"w1","status":"running"}}),
    ] {
        (&*link).write_all(format!("{frame}\n").as_bytes()).unwrap();
    }
    rig.client().settle();
}

#[test]
fn restart_agent_of_a_child_with_a_running_command_needs_force() {
    let rig = rig_with(|settings| settings.shells = true);
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = idle_started_by(&rig, TABS, "tabs", &format!("ms/{BOSS}"));
    busy_shell(&rig, &tabs);

    boss.says(json!({"type":"restart-agent","req":"r1","agent":"tabs"}));
    let said = answered(&boss, "r1", "restart-agent");
    refused_with(&said, "running commands");
    refused_with(&said, "force: true");
    rig.client().settle();
    assert!(!tabs.closed(), "nothing was done");

    boss.says(json!({"type":"restart-agent","req":"r2","agent":"tabs","force":true}));
    let said = answered(&boss, "r2", "restart-agent");
    assert_eq!(said["ok"], true, "{said}");
    wait_for("the child's MICA to be taken down", || tabs.closed());
}

#[test]
fn the_restarted_by_note_goes_to_the_new_session_not_the_one_being_cut() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = idle_started_by(&rig, TABS, "tabs", &format!("ms/{BOSS}"));
    let hear = |mica: &Fake| {
        mica.says(json!({"type":"hello","protocol":2,"version":"t","features":["harness-event"]}));
    };
    let notes = |mica: &Fake| -> Vec<String> {
        super::viewer::sent_up(mica)
            .iter()
            .filter(|line| line["type"] == "harness-event")
            .map(|line| line["text"].as_str().unwrap().to_owned())
            .collect()
    };
    hear(&tabs);
    rig.client().settle();

    boss.says(json!({"type":"restart-agent","req":"r1","agent":"tabs","reason":"stuck"}));
    assert_eq!(answered(&boss, "r1", "restart-agent")["ok"], true);
    wait_for("the child's MICA to be taken down", || tabs.closed());
    assert!(notes(&tabs).is_empty(), "{:?}", notes(&tabs));

    // its exit brings the new session, which hears the note when it hellos
    tabs.events.exited(Some(0));
    wait_for("the new MICA", || rig.spawned() == 3);
    let new = rig.fake(2);
    new.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS}));
    hear(&new);
    wait_for("the note", || notes(&new).len() == 1);
    let text = &notes(&new)[0];
    assert!(text.starts_with("restarted by ms/"), "{text}");
    assert!(text.ends_with(": stuck"), "{text}");
}

/// `tabs` stopped by `boss`'s line, answered
fn stopped_by(boss: &Fake, req: &str) {
    boss.says(json!({"type":"stop-after-turn","req":req,"agent":"tabs"}));
    let said = answer(boss, req);
    assert_eq!(said["ok"], true, "{said}");
}

#[test]
fn archive_conversation_refuses_what_it_may_not_archive() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, _tabs) = idle(&rig, TABS, "tabs");
    rig.client().settle();

    let ask = |req: &str, agent: &str| {
        boss.says(json!({"type":"archive-conversation","req":req,"agent":agent}));
        answered(&boss, req, "archive-conversation")
    };
    refused_with(&ask("a1", "nobody"), "not found");
    refused_with(&ask("a2", "other/tabs"), "microspace");
    // running, and not stopped
    refused_with(&ask("a3", "tabs"), "stop it first");
    // the caller itself
    refused_with(&ask("a4", "boss"), "running");
    boss.says(json!({"type":"archive-conversation","req":"a5"}));
    assert_eq!(answered(&boss, "a5", "archive-conversation")["ok"], false);
    assert!(rig.archiver.calls().is_empty());
}

#[test]
fn archive_conversation_ends_a_stopped_agent_then_archives_it_by_the_caller() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = idle(&rig, TABS, "tabs");
    rig.client().settle();
    stopped_by(&boss, "t1");

    boss.says(json!({"type":"archive-conversation","req":"a1","agent":"tabs"}));
    let said = answered(&boss, "a1", "archive-conversation");
    assert_eq!(said["ok"], true, "{said}");
    assert!(tabs.closed(), "its MICA was taken down first");
    let calls = rig.archiver.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].1, format!("{TABS}-tabs"));
    assert_eq!(calls[0].2, format!("ms/{BOSS}"));
}

#[test]
fn archive_conversation_leaves_a_stopped_agent_stopped_when_the_archive_fails() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, _tabs) = idle(&rig, TABS, "tabs");
    rig.client().settle();
    stopped_by(&boss, "t1");
    *rig.archiver.outcome.lock().unwrap() = Some(Err(
        macroharness_spaces::convo_archive::Refused {
            kind: "io".into(),
            message: "disk full".into(),
        },
    ));

    boss.says(json!({"type":"archive-conversation","req":"a1","agent":"tabs"}));
    let said = answered(&boss, "a1", "archive-conversation");
    refused_with(&said, "left stopped");
    refused_with(&said, "disk full");
}

#[test]
fn archive_conversation_archives_an_inactive_agent_at_once() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    conversation(rig.root.path(), &format!("{TABS}-tabs"), &About::Folder);
    rig.client().settle();

    boss.says(json!({"type":"archive-conversation","req":"a1","agent":"tabs"}));
    let said = answered(&boss, "a1", "archive-conversation");
    assert_eq!(said["ok"], true, "{said}");
    assert_eq!(rig.archiver.calls().len(), 1);
}

/// `tabs` as an inactive agent of `ms`, its meta `extra`
fn kept_with(rig: &Rig, extra: Value) {
    let dir = rig
        .root
        .path()
        .join("ms/.microspace/convos")
        .join(format!("{TABS}-tabs"));
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = json!({"format":"mica-conversation-meta","version":2,"about":About::Folder});
    meta.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
}

#[test]
fn archive_conversation_refuses_a_starred_agent() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    kept_with(&rig, json!({"starred": true}));
    rig.client().settle();

    boss.says(json!({"type":"archive-conversation","req":"a1","agent":"tabs"}));
    let said = answered(&boss, "a1", "archive-conversation");
    refused_with(&said, "starred");
    refused_with(&said, "the human keeps it");
    assert!(rig.archiver.calls().is_empty());
}

#[test]
fn archive_conversation_refuses_the_mail_recipient() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    kept_with(&rig, json!({}));
    let watcher = rig.client();
    let mover = rig.mover(&watcher);
    rig.report(&mover, &[], Some(&format!("{TABS}-tabs")));
    rig.client().settle();

    boss.says(json!({"type":"archive-conversation","req":"a1","agent":"tabs"}));
    let said = answered(&boss, "a1", "archive-conversation");
    refused_with(&said, "mail recipient");
    refused_with(&said, "mail-recipient");
    assert!(rig.archiver.calls().is_empty());
}

#[test]
fn archive_conversation_names_an_agent_exactly_never_by_a_prefix() {
    let rig = rig();
    let (_, boss) = running(&rig, BOSS, "boss");
    kept_with(&rig, json!({}));
    rig.client().settle();

    for (req, asked) in [("a1", "tab"), ("a2", "tabss"), ("a3", "2026-11-13")] {
        boss.says(json!({"type":"archive-conversation","req":req,"agent":asked}));
        refused_with(&answered(&boss, req, "archive-conversation"), "not found");
    }
    assert!(rig.archiver.calls().is_empty());
    // the exact name still archives it
    boss.says(json!({"type":"archive-conversation","req":"a4","agent":"tabs"}));
    assert_eq!(answered(&boss, "a4", "archive-conversation")["ok"], true);
}
