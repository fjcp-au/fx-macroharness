//! the harness's audit entries through the hub (`hub::auditing`), and the
//! `audit` session kind: each test keeps its log in a folder of its own,
//! read once the hub has shut down (which waits for the keeper's writes)

use super::pushes::{ask_of, PHONE};
use super::*;
use microprotocol_util::audit::{ask_key, TEXT_MAX};

const STAMP: &str = "2026-11-05-100000+1100";

/// a rig whose audit log is `dir`
fn audit_rig(dir: &Path) -> Rig {
    let dir = dir.to_owned();
    Rig::with(move |settings| {
        settings.audit_dir = Some(dir);
        settings.stop_timeout = Duration::from_millis(50);
    })
}

/// every entry of the log, oldest first
pub(super) fn entries(dir: &Path) -> Vec<Value> {
    microprotocol_util::audit::segments(dir)
        .unwrap()
        .iter()
        .flat_map(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// the entries of a kind, as `event`/`answer` and the fields a test names
pub(super) fn of_kind(all: &[Value], kind: &str) -> Vec<Value> {
    all.iter()
        .filter(|entry| entry["kind"] == kind)
        .cloned()
        .collect()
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

pub(super) fn announce(mica: &Fake, client: &Watcher) {
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    assert_eq!(client.event()["type"], "conversation-changed");
}

#[test]
fn approvals_are_written_with_their_answer_and_where_they_came_from() {
    let log = tempfile::tempdir().unwrap();
    let rig = audit_rig(log.path());
    // a named agent: its entries give it by the slug of its name
    let named = macroharness_spaces::conversations::directory(&rig.root.path().join("ms"))
        .join(format!("{STAMP}-old-slug"));
    std::fs::create_dir_all(&named).unwrap();
    std::fs::write(
        named.join("meta.json"),
        json!({"format":"mica-conversation-meta","version":2,"name":"Code Reviewer"}).to_string(),
    )
    .unwrap();
    let (mac, phone) = (rig.client(), rig.remote());
    let (session, mica) = rig.start(&mac);
    phone.next();
    phone.attach(&session);
    announce(&mica, &mac);
    phone.event();

    // the Mac's transcript approves
    mica.says(json!({"type":"approve","command":"unsandboxed run-shell: ls","detail":""}));
    mac.event();
    phone.event();
    mac.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    drain(&mac);
    drain(&phone);
    // the phone's transcript declines
    mica.says(json!({"type":"approve","command":"install-binaries","detail":""}));
    mac.event();
    phone.event();
    phone.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"n: not now"}}));
    drain(&phone);
    drain(&mac);
    // a notification approves, by the ask's id
    mica.says(json!({"type":"approve","command":"unsandboxed run-shell: pwd","detail":""}));
    let ask = mac.event()["ask"].as_str().unwrap().to_owned();
    phone.event();
    mac.send(json!({"type":"decide","session":session,"ask":ask,"decision":"approve"}));
    drain(&mac);
    // ⌃C at an approval declines it
    mica.says(json!({"type":"approve","command":"unsandboxed fetch-url: x","detail":""}));
    mac.event();
    mac.send(json!({"type":"input","session":session,"payload":"interrupt"}));
    drain(&mac);
    // a question's answer is no approval
    mica.says(json!({"type":"reply","request":"which?"}));
    mac.event();
    mac.send(json!({"type":"input","session":session,"payload":{"type":"answer","text":"main"}}));
    drain(&mac);
    rig.shutdown();

    let approvals = of_kind(&entries(log.path()), "approval");
    let seen: Vec<(String, String, String)> = approvals
        .iter()
        .map(|entry| {
            (
                entry["subject"].as_str().unwrap().to_owned(),
                entry["answer"].as_str().unwrap().to_owned(),
                entry["via"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let want = |subject: &str, answer: &str, via: &str| (subject.into(), answer.into(), via.into());
    assert_eq!(
        seen,
        [
            want("run-shell-unsandboxed", "approved", "mac-transcript"),
            want("install-binaries", "declined", "phone"),
            want("run-shell-unsandboxed", "approved", "decide"),
            want("fetch-url-unsandboxed", "declined", "mac-transcript"),
        ]
    );
    let first = &approvals[0];
    assert_eq!(first["agent"], json!("ms/code-reviewer"));
    assert_eq!(first["conversation"], json!(STAMP));
    assert_eq!(
        first["microspace"],
        json!(rig_dir(log.path(), &first["microspace"]))
    );
}

/// the microspace an entry names is the test's own `ms`, absolute
fn rig_dir(_log: &Path, named: &Value) -> String {
    let named = named.as_str().unwrap();
    assert!(named.ends_with("/ms"), "{named}");
    assert!(Path::new(named).is_absolute(), "{named}");
    named.to_owned()
}

#[test]
fn an_agents_start_stop_and_ends_are_written() {
    let log = tempfile::tempdir().unwrap();
    let rig = audit_rig(log.path());
    let a = rig.client();

    // started by the human, then stopped
    let (session, mica) = rig.start(&a);
    announce(&mica, &a);
    // a second announcement writes nothing more
    announce(&mica, &a);
    a.send(json!({"type":"stop","session":session}));
    a.next();
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    mica.events.exited(Some(0));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));

    // resumed, then exits by itself: closed
    a.send(json!({"type":"start","req":"r","kind":"agent","location":"ms","payload":{"conversation":STAMP}}));
    let Outbound::Started { session, .. } = a.next() else {
        panic!("not started")
    };
    a.next();
    let mica = rig.spawner.spawned.lock().unwrap().last().unwrap().clone();
    announce(&mica, &a);
    mica.events.exited(Some(0));
    assert_eq!(a.next(), ended(&session, EndReason::Exited, Some(0)));

    // a crash
    let (_, mica) = rig.start(&a);
    announce(&mica, &a);
    mica.events.exited(Some(101));
    a.next();
    // one never announced writes nothing
    let (_, mica) = rig.start(&a);
    mica.events.exited(Some(1));
    drain(&a);
    rig.shutdown();

    let agents = of_kind(&entries(log.path()), "agent");
    let events: Vec<(String, Value)> = agents
        .iter()
        .map(|entry| {
            (
                entry["event"].as_str().unwrap().to_owned(),
                entry["reason"].clone(),
            )
        })
        .collect();
    assert_eq!(
        events,
        [
            ("started".into(), Value::Null),
            ("stopped".into(), Value::Null),
            ("resumed".into(), Value::Null),
            ("ended".into(), json!("closed")),
            ("started".into(), Value::Null),
            ("ended".into(), json!("crashed")),
        ]
    );
    assert_eq!(agents[0]["by"], json!(microprotocol::agents::STARTER_FELIX));
    // an agent with no name at all: the code alone
    assert_eq!(agents[0]["agent"], json!("ms"));
}

#[test]
fn a_resume_whose_first_line_is_meta_changed_is_written_once_and_starred() {
    let log = tempfile::tempdir().unwrap();
    let rig = audit_rig(log.path());
    let a = rig.client();
    a.send(json!({"type":"start","req":"r","kind":"agent","location":"ms","payload":{"conversation":STAMP}}));
    let Outbound::Started { session, .. } = a.next() else {
        panic!("not started")
    };
    a.next();
    let mica = rig.spawner.spawned.lock().unwrap().last().unwrap().clone();
    // its stamp is known from the start; the event comes before any other line
    mica.says(json!({"type":"meta-changed","starred":true}));
    announce(&mica, &a);
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = a.next() else {
        panic!("not sessions")
    };
    let summary = sessions[0].summary.clone().unwrap();
    assert_eq!(sessions[0].session, session);
    assert_eq!(summary["starred"], json!(true), "{summary}");
    drain(&a);
    rig.shutdown();

    let agents = of_kind(&entries(log.path()), "agent");
    let events: Vec<&str> = agents
        .iter()
        .map(|entry| entry["event"].as_str().unwrap())
        .collect();
    assert_eq!(events, ["resumed"]);
}

#[test]
fn a_resumed_agents_row_has_its_package_before_any_output_and_its_first_output_is_written() {
    // resumed by its stamp, and by its package's id, which holds none: that
    // one is resolved through the files
    for conversation in [STAMP, "team/tabs.agent-test"] {
        let log = tempfile::tempdir().unwrap();
        let rig = audit_rig(log.path());
        super::delete::package_dir(&rig, "team/tabs.agent-test", STAMP);
        let a = rig.client();
        let payload = json!({ "conversation": conversation });
        a.send(json!({"type":"start","req":"r","kind":"agent","location":"ms","payload":payload}));
        let Outbound::Started { .. } = a.next() else {
            panic!("{conversation}: not started")
        };
        // its package read at the start, before MICA says a word (113131)
        let Outbound::SessionStarted { summary, .. } = a.next() else {
            panic!("{conversation}: not session-started")
        };
        let summary = summary.unwrap();
        assert_eq!(
            summary["package"], "team/tabs.agent-test",
            "{conversation}: {summary}"
        );
        assert_eq!(summary["home"], "team", "{conversation}: {summary}");
        // its first output still runs the first-output steps: the resume is
        // written
        let mica = rig.spawner.spawned.lock().unwrap().last().unwrap().clone();
        announce(&mica, &a);
        drain(&a);
        rig.shutdown();
        let agents = of_kind(&entries(log.path()), "agent");
        let events: Vec<&str> = agents
            .iter()
            .map(|entry| entry["event"].as_str().unwrap())
            .collect();
        assert_eq!(events, ["resumed"], "{conversation}");
    }
}

#[test]
fn a_restart_is_written_once_and_its_new_session_is_no_start() {
    let log = tempfile::tempdir().unwrap();
    let rig = audit_rig(log.path());
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    announce(&mica, &a);
    mica.says(json!({"type":"restart-requested"}));
    mica.events.exited(Some(0));
    let mica = loop {
        if let Outbound::SessionStarted { .. } = a.next() {
            break rig.spawner.spawned.lock().unwrap().last().unwrap().clone();
        }
    };
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    drain(&a);
    rig.shutdown();

    let events: Vec<Value> = of_kind(&entries(log.path()), "agent")
        .iter()
        .map(|entry| entry["event"].clone())
        .collect();
    assert_eq!(events, [json!("started"), json!("restarted")]);
}

#[test]
fn a_delivered_message_is_a_mail_entry_by_the_harness() {
    let log = tempfile::tempdir().unwrap();
    let rig = audit_rig(log.path());
    let a = rig.client();
    a.send(json!({"type":"start","kind":"mover","location":"."}));
    assert!(matches!(a.next(), Outbound::Started { .. }));
    let mover = rig.fake(0);
    mover.says(
        json!({"type":"delivered","id":"20261122200440-arch-maha.md","from":"arch/comms",
        "to":"maha","subject":"audit log step D","urgent":true,"from_conversation":"x"}),
    );
    mover.says(json!({"type":"delivered","id":"m2.md","from":"arch","to":"maha","subject":"s"}));
    mover.says(json!({"type":"held","id":"m3.md"}));
    drain(&a);
    rig.shutdown();

    let all = entries(log.path());
    let mail = of_kind(&all, "mail");
    assert_eq!(mail.len(), 2, "{all:?}");
    assert_eq!(mail[0]["from"], json!("arch/comms"));
    assert_eq!(mail[0]["to"], json!("maha"));
    assert_eq!(mail[0]["id"], json!("20261122200440-arch-maha.md"));
    assert_eq!(mail[0]["subject"], json!("audit log step D"));
    assert_eq!(mail[0]["urgent"], json!(true));
    assert_eq!(mail[0].get("from_conversation"), None);
    assert_eq!(mail[0].get("agent"), None);
    assert_eq!(mail[0].get("conversation"), None);
    assert_eq!(mail[1]["urgent"], json!(false));
    // no recipient conversation: no first mail to mark
    assert_eq!(mail[0].get("first_from_other"), None);
    // the chain holds across the hub's writes
    let chain = microprotocol_util::audit::verify_dir(log.path()).unwrap();
    assert!(chain.ok, "{chain:?}");
}

#[test]
fn the_audit_kind_is_offered_only_with_a_log_and_served_at_the_root() {
    // none by default (in unit tests): not offered, and refused
    let rig = Rig::new();
    let a = rig.client();
    a.send(json!({"type":"start","req":"r","kind":"audit","location":"."}));
    assert!(a.error().contains("no audit log"));
    drop(a);
    rig.shutdown();

    let log = tempfile::tempdir().unwrap();
    let rig = audit_rig(log.path());
    let watcher = Watcher(rig.handle.connect());
    let Outbound::Hello { kinds, .. } = watcher.next() else {
        panic!("no hello")
    };
    assert!(kinds.contains(&"audit".to_owned()), "{kinds:?}");
    let other = rig.client();
    // refused until the keeper has read and verified the log once
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let (session, location, pid) = loop {
        watcher.send(json!({"type":"start","req":"r","kind":"audit","location":"."}));
        match watcher.next() {
            Outbound::Started {
                session,
                location,
                pid,
                ..
            } => break (session, location, pid),
            Outbound::Error { message, .. } if std::time::Instant::now() < deadline => {
                assert!(message.contains("still being read"), "{message}");
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("not started: {other:?}"),
        }
    };
    assert_eq!((location.as_str(), pid), (".", None));
    assert!(matches!(watcher.next(), Outbound::SessionStarted { .. }));
    // the snapshot first
    assert_eq!(watcher.event()["type"], "audit");
    assert!(rig.spawner.spawned.lock().unwrap().is_empty(), "no process");
    // a second start joins it
    drain(&other);
    other.send(json!({"type":"start","req":"r2","kind":"audit","location":"."}));
    let Outbound::Attached {
        session: joined, ..
    } = other.next()
    else {
        panic!("not joined")
    };
    assert_eq!(joined, session);
    assert_eq!(other.event()["type"], "audit");
    // a query is answered to its asker alone
    other.send(json!({"type":"input","session":session,"payload":{"type":"audit-query"}}));
    let page = other.event();
    assert_eq!(page["type"], "audit-page");
    drain(&watcher);
    rig.shutdown();
}

/// a rig with its audit log at `dir`, a macrospace that keeps phones, and
/// summaries never held back
pub(super) fn asking_rig(dir: &Path) -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let dir = dir.to_owned();
    Rig::over(root, move |settings| {
        settings.audit_dir = Some(dir);
        settings.stop_timeout = Duration::from_millis(50);
        settings.summary_interval = Duration::ZERO;
    })
}

/// the `notification` entries, as their event and the ask's key
fn notifications(all: &[Value]) -> Vec<(String, Option<(String, String)>)> {
    of_kind(all, "notification")
        .iter()
        .map(|entry| (entry["event"].as_str().unwrap().to_owned(), ask_key(entry)))
        .collect()
}

/// `client` starts (or joins) the audit session, once the keeper has read
/// the log; its id
pub(super) fn audit_session(client: &Watcher) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        client.send(json!({"type":"start","req":"a","kind":"audit","location":"."}));
        // (other sessions' broadcasts may come first: they are passed over)
        let error = loop {
            match client.line() {
                Outbound::Started { session, .. } | Outbound::Attached { session, .. } => {
                    client.settle();
                    return session;
                }
                Outbound::Error { message, .. } => break message,
                _ => {}
            }
        };
        assert!(Instant::now() < deadline, "not started: {error}");
        assert!(error.contains("still being read"), "{error}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `client` reports a notification it showed to the audit session `audit`
pub(super) fn notified(client: &Watcher, audit: &str, report: Value) {
    let mut payload = report;
    payload["type"] = json!("audit-notified");
    client.send(json!({"type":"input","session":audit,"payload":payload}));
}

/// the details of the `audit-error`s `client` has had so far, each of kind
/// `notified`
pub(super) fn refusals(client: &Watcher) -> Vec<String> {
    client.send(json!({"type":"ping","req":"refusals"}));
    let mut refused = Vec::new();
    loop {
        match client.line() {
            Outbound::Pong { req } if req.as_deref() == Some("refusals") => return refused,
            Outbound::Event { payload, .. } if payload["type"] == "audit-error" => {
                assert_eq!(payload["kind"], "notified", "{payload}");
                refused.push(payload["detail"].as_str().unwrap().to_owned());
            }
            _ => {}
        }
    }
}

#[test]
fn a_phones_approval_is_asked_answered_and_ended_under_one_key() {
    let log = tempfile::tempdir().unwrap();
    let rig = asking_rig(log.path());
    let (mac, phone) = (rig.client(), rig.remote());
    phone.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&mac);
    announce(&mica, &mac);
    mica.says(
        json!({"type":"approve","command":"unsandboxed run-shell: pwd","detail":"",
        "call_id":"toolu_01e"}),
    );
    mac.settle();
    let ask = ask_of(&rig.pusher.take()[0]);
    phone.send(json!({"type":"decide","session":session,"ask":ask,"decision":"approve"}));
    phone.settle();
    mac.settle();
    rig.shutdown();

    // a chore (the log's own trim at start) is no part of this
    let all: Vec<Value> = entries(log.path())
        .into_iter()
        .filter(|entry| entry["event"] != "chore")
        .collect();
    assert_eq!(
        (&all[0]["kind"], &all[0]["event"]),
        (&json!("harness"), &json!("started"))
    );
    let key = Some((STAMP.to_owned(), ask.clone()));
    assert_eq!(
        notifications(&all),
        [("asked".into(), key.clone()), ("ended".into(), key.clone())]
    );
    let notes = of_kind(&all, "notification");
    let asked = &notes[0];
    assert_eq!(asked["ask_kind"], "approval");
    assert_eq!(asked["session_kind"], "agent");
    assert_eq!(asked["subject"], "run-shell-unsandboxed");
    assert_eq!(asked["category"], "approval");
    assert_eq!(asked["pushed"], 1);
    assert_eq!(asked["on_screen"], false);
    let ended = &notes[1];
    assert_eq!(ended["outcome"], "answered");
    assert_eq!(ended["where"], "phone");
    assert!(ended["waited_ms"].is_u64());
    assert_eq!(ended["clock"], "wall");
    let approvals = of_kind(&all, "approval");
    assert_eq!(approvals.len(), 1);
    assert_eq!(ask_key(&approvals[0]), key);
    assert_eq!(approvals[0]["call_id"], "toolu_01e");
    assert_eq!(approvals[0]["via"], "decide");
    // the client that decided: the phone, by its push token
    assert_eq!(approvals[0]["client"], "phone");
    assert!(approvals[0]["client_id"].is_u64());
    assert!(approvals[0]["remote"].is_boolean());
}

#[test]
fn an_ask_whose_agent_ends_is_withdrawn_with_no_answer() {
    let log = tempfile::tempdir().unwrap();
    let rig = asking_rig(log.path());
    let mac = rig.client();
    // a session closed while it waits for an approval: no one declined it
    let (session, mica) = rig.start(&mac);
    announce(&mica, &mac);
    mica.says(json!({"type":"approve","command":"install-binaries","detail":""}));
    mac.settle();
    mac.send(json!({"type":"stop","session":session}));
    mac.settle();
    mica.events.exited(Some(0));
    mac.settle();
    // an agent that crashes while it asks
    let (_, mica) = rig.start(&mac);
    announce(&mica, &mac);
    mica.says(json!({"type":"reply","request":"which?"}));
    mac.settle();
    mica.events.exited(Some(101));
    mac.settle();
    // an ask still open as the harness shuts down
    let (_, mica) = rig.start(&mac);
    announce(&mica, &mac);
    mica.says(json!({"type":"approve","command":"publish-release","detail":""}));
    mac.settle();
    rig.shutdown();

    let all = entries(log.path());
    let approvals = of_kind(&all, "approval");
    assert!(approvals.is_empty(), "{approvals:?}");
    let ended: Vec<Value> = of_kind(&all, "notification")
        .into_iter()
        .filter(|entry| entry["event"] == "ended")
        .collect();
    assert_eq!(ended.len(), 3, "{ended:?}");
    let kinds: Vec<&Value> = ended.iter().map(|entry| &entry["ask_kind"]).collect();
    assert_eq!(kinds, ["approval", "question", "approval"]);
    for entry in &ended {
        assert_eq!(entry["outcome"], "withdrawn", "{entry:?}");
        assert_eq!(entry.get("where"), None);
    }
}

#[test]
fn an_ask_on_a_phones_screen_is_asked_with_nothing_pushed() {
    let log = tempfile::tempdir().unwrap();
    let rig = asking_rig(log.path());
    let (mac, phone) = (rig.client(), rig.remote());
    phone.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&mac);
    announce(&mica, &mac);
    phone.focus_settled(Some(&session));
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    mac.settle();
    assert!(rig.pusher.take().is_empty());
    rig.shutdown();

    let notes = of_kind(&entries(log.path()), "notification");
    assert_eq!(notes[0]["event"], "asked");
    assert_eq!(notes[0]["pushed"], 0);
    assert_eq!(notes[0]["on_screen"], true);
}

#[test]
fn a_notification_shown_is_written_where_the_hub_can_place_it_and_capped() {
    let log = tempfile::tempdir().unwrap();
    let rig = asking_rig(log.path());
    let (mac, phone) = (rig.client(), rig.remote());
    phone.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&mac);
    announce(&mica, &mac);
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    mac.settle();
    let ask = ask_of(&rig.pusher.take()[0]);
    let audit = audit_session(&phone);

    // the open ask
    notified(
        &phone,
        &audit,
        json!({"session":session,"what":"ask","ask":ask,"title":"x".repeat(200),
            "body":"tabs needs your approval","shown_at":"2026-11-23 21:00:00+11:00"}),
    );
    // answered on the Mac: its last ask still places a note
    mac.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    mac.settle();
    notified(
        &phone,
        &audit,
        json!({"session":session,"what":"not-answered","ask":ask,"title":"Couldn't answer","body":"b"}),
    );
    assert!(refusals(&phone).is_empty());
    // what the hub can't place is refused
    notified(
        &phone,
        &audit,
        json!({"session":session,"what":"ask","ask":"999","title":"t"}),
    );
    notified(
        &phone,
        &audit,
        json!({"session":"s99","what":"ask","ask":"1","title":"t"}),
    );
    notified(
        &phone,
        &audit,
        json!({"location":"ms","what":"mail","title":"t"}),
    );
    notified(
        &phone,
        &audit,
        json!({"session":session,"what":"held","title":"t"}),
    );
    let refused = refusals(&phone);
    assert_eq!(refused.len(), 4, "{refused:?}");
    assert!(refused[0].contains("neither"), "{}", refused[0]);
    assert!(refused[1].contains("is no live session"), "{}", refused[1]);
    assert!(refused[2].contains("has no mail waiting"), "{}", refused[2]);
    assert!(refused[3].contains("holds no mail"), "{}", refused[3]);
    // the cap: refused or not, each counts; past it, counted at the end
    for _ in 0..27 {
        notified(
            &phone,
            &audit,
            json!({"session":"s99","what":"ask","ask":"1","title":"t"}),
        );
    }
    let refused = refusals(&phone);
    assert_eq!(refused.len(), 27);
    let capped = refused
        .iter()
        .filter(|detail| detail.contains("over the cap"))
        .count();
    assert_eq!(capped, 3);
    rig.shutdown();

    let all = entries(log.path());
    let shown: Vec<Value> = of_kind(&all, "notification")
        .into_iter()
        .filter(|entry| entry["event"] == "shown")
        .collect();
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert_eq!(shown[0]["what"], "ask");
    assert_eq!(ask_key(&shown[0]), Some((STAMP.to_owned(), ask.clone())));
    assert_eq!(shown[0]["session_kind"], "agent");
    assert_eq!(shown[0]["client"], "phone");
    assert_eq!(shown[0]["remote"], true);
    assert_eq!(shown[0]["shown_at"], "2026-11-23 21:00:00+11:00");
    let title = shown[0]["title"].as_str().unwrap();
    assert_eq!(title.chars().count(), TEXT_MAX);
    assert!(title.ends_with('…'));
    assert_eq!(shown[1]["what"], "not-answered");
    assert_eq!(shown[1].get("shown_at"), None);
    let dropped: Vec<Value> = of_kind(&all, "audit")
        .into_iter()
        .filter(|entry| entry["event"] == "dropped")
        .collect();
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0]["count"], 3);
    assert_eq!(dropped[0]["client"], "phone");
    assert_eq!(dropped[0]["remote"], true);
}

#[test]
fn held_mail_is_one_episode_under_the_movers_key() {
    let log = tempfile::tempdir().unwrap();
    let rig = asking_rig(log.path());
    let (mac, phone) = (rig.client(), rig.remote());
    phone.register(PHONE, "sandbox");
    mac.send(json!({"type":"start","kind":"mover","location":"."}));
    let Outbound::Started { session: mover, .. } = mac.next() else {
        panic!("not started")
    };
    mac.settle();
    // the phone is gone by the time its alert goes, and only then
    rig.pusher.gone.store(true, Ordering::SeqCst);
    rig.fake(0).says(json!({"type":"held","id":"m1.md"}));
    mac.settle();
    rig.pusher.gone.store(false, Ordering::SeqCst);
    phone.send(json!({"type":"dismiss","session":mover,"ask":"held"}));
    phone.settle();
    let audit = audit_session(&phone);
    notified(
        &phone,
        &audit,
        json!({"session":mover,"what":"held","title":"Macromail is holding a message"}),
    );
    assert!(refusals(&phone).is_empty());
    // the mover's one ask is its held mail: an invented key is refused
    notified(
        &phone,
        &audit,
        json!({"session":mover,"what":"ask","ask":"invented","title":"t"}),
    );
    assert_eq!(refusals(&phone).len(), 1);
    rig.fake(0)
        .says(json!({"type":"delivered","id":"m1.md","from":"arch","to":"ms","subject":"s"}));
    mac.settle();
    rig.shutdown();

    let all = entries(log.path());
    let key = Some(("mover".to_owned(), "held".to_owned()));
    assert_eq!(
        notifications(&all),
        [
            ("asked".into(), key.clone()),
            ("dismissed".into(), key.clone()),
            ("shown".into(), key.clone()),
            ("ended".into(), key.clone()),
        ]
    );
    let notes = of_kind(&all, "notification");
    assert_eq!(notes[0]["session_kind"], "mover");
    assert_eq!(notes[0]["pushed"], 1);
    assert_eq!(notes[0].get("agent"), None);
    assert_eq!(notes[1]["client"], "phone");
    assert_eq!(notes[2]["what"], "held");
    assert_eq!(notes[3]["outcome"], "withdrawn");
    // the phone APNs called gone is forgotten, as it was paired
    let phones: Vec<(Value, Value)> = of_kind(&all, "access")
        .iter()
        .map(|entry| (entry["event"].clone(), entry["why"].clone()))
        .collect();
    assert_eq!(
        phones,
        [
            (json!("paired"), Value::Null),
            (json!("forgotten"), json!("gone"))
        ]
    );
}

#[test]
fn the_first_mail_from_anyone_but_the_starter_is_marked_once() {
    let log = tempfile::tempdir().unwrap();
    let rig = audit_rig(log.path());
    let ms = rig.root.path().join("ms");
    let convo =
        macroharness_spaces::conversations::directory(&ms).join(format!("{STAMP}-engineer"));
    std::fs::create_dir_all(&convo).unwrap();
    std::fs::write(
        convo.join("meta.json"),
        json!({"format":"mica-conversation-meta","version":2,"name":"Engineer",
            "starter":"arch/2026-11-02-000000+1100"})
        .to_string(),
    )
    .unwrap();
    let a = rig.client();
    a.send(json!({"type":"start","kind":"mover","location":"."}));
    assert!(matches!(a.next(), Outbound::Started { .. }));
    let mover = rig.fake(0);
    mover.says(
        json!({"type":"microboxes","microboxes":[{"path":ms.display().to_string(),
        "address":"ms","state":"ok","waiting":0,"held":0,"inbox":1,
        "inbox_messages":[{"id":"m0.md"}]}]}),
    );
    let delivered = |id: &str, from_conversation: &str| {
        json!({"type":"delivered","id":id,"from":"arch","to":"ms","subject":"s",
            "from_conversation":from_conversation,"to_conversation":STAMP})
    };
    // the first from someone else; the same pair again; its starter's
    mover.says(delivered("m1.md", "2026-11-01-000000+1100"));
    mover.says(delivered("m2.md", "2026-11-01-000000+1100"));
    mover.says(delivered("m3.md", "2026-11-02-000000+1100"));
    // mail waiting places the microspace
    let audit = audit_session(&a);
    notified(
        &a,
        &audit,
        json!({"location":"ms","what":"mail","title":"Mail","body":"1"}),
    );
    assert!(refusals(&a).is_empty());
    let root = rig.shutdown_keeping_root();

    let all = entries(log.path());
    let firsts: Vec<Value> = of_kind(&all, "mail")
        .iter()
        .map(|entry| entry["first_from_other"].clone())
        .collect();
    assert_eq!(firsts, [json!(true), Value::Null, Value::Null]);
    let kept = std::fs::read_to_string(
        root.path()
            .join("ms/.microspace/test-state/macroharness/first-mail.json"),
    )
    .unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(
        kept["pairs"],
        json!([["arch/2026-11-01-000000+1100", "ms/engineer"]])
    );
    let shown: Vec<Value> = of_kind(&all, "notification");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0]["what"], "mail");
    assert_eq!(shown[0].get("ask"), None);
    assert!(shown[0]["microspace"].as_str().unwrap().ends_with("/ms"));
}

const NANO_ID: &str = "9f1c2a3b-4d5e-4f60-8a7b-0c1d2e3f4a5b";

/// `client` starts (or joins) the audit session with `payload`: its id and
/// the snapshot it is greeted with
fn audit_with(client: &Watcher, payload: Value) -> (String, Value) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        client.send(
            json!({"type":"start","req":"n","kind":"audit","location":".","payload":payload}),
        );
        let mut session = None;
        let error = loop {
            match client.line() {
                Outbound::Started { session: s, .. } | Outbound::Attached { session: s, .. } => {
                    session = Some(s);
                }
                Outbound::Event { payload, .. } if payload["type"] == "audit" => {
                    return (session.expect("started first"), payload);
                }
                Outbound::Error { message, .. } => break message,
                _ => {}
            }
        };
        assert!(Instant::now() < deadline, "not started: {error}");
        assert!(error.contains("still being read"), "{error}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// the next `audit-nano` or `audit-error` frame `client` gets
fn nano_answer(client: &Watcher) -> Value {
    loop {
        if let Outbound::Event { payload, .. } = client.line() {
            if payload["type"] == "audit-nano" || payload["type"] == "audit-error" {
                return payload;
            }
        }
    }
}

#[test]
fn a_phones_nanoagent_entries_are_written_once_and_answered_with_its_cursor() {
    let log = tempfile::tempdir().unwrap();
    let rig = asking_rig(log.path());
    let (mac, phone) = (rig.client(), rig.remote());
    let (audit, snapshot) = audit_with(&phone, json!({"client_id": NANO_ID}));
    assert_eq!(snapshot["chain"]["nano_seq"], 0);
    // an attach without a client_id: no nano_seq
    let (joined, plain) = audit_with(&mac, Value::Null);
    assert_eq!(joined, audit);
    assert!(plain["chain"].get("nano_seq").is_none(), "{plain}");
    // a client_id that is no UUID is refused at the start
    mac.send(
        json!({"type":"start","req":"x","kind":"audit","location":".",
        "payload":{"client_id":"phone"}}),
    );
    loop {
        if let Outbound::Error { message, .. } = mac.line() {
            assert!(message.contains("not a UUID"), "{message}");
            break;
        }
    }
    let entry = |seq: u64| {
        json!({"event":"prompt","client_seq":seq,"client_at":"2026-11-24 10:00:00+11:00",
            "nano":"c1","answer":1,"bytes":3})
    };
    let send = |entries: Value| {
        phone.send(json!({"type":"input","session":audit,"payload":
            {"type":"audit-nano","client_id":NANO_ID,"entries":entries}}));
        nano_answer(&phone)
    };
    // refused whole: one bad entry, a seq that does not rise
    let bad = send(json!([entry(1), {"event":"prompt","client_seq":2}]));
    assert_eq!(
        (bad["type"].as_str(), bad["kind"].as_str()),
        (Some("audit-error"), Some("nano"))
    );
    let falling = send(json!([entry(2), entry(1)]));
    assert_eq!(
        falling["detail"],
        "client_seq does not rise along the frame"
    );
    // written, then the same frame again: one write, one cursor
    for _ in 0..2 {
        let answer = send(json!([entry(1), entry(2)]));
        assert_eq!(answer["type"], "audit-nano", "{answer}");
        assert_eq!(answer["chain"]["nano_seq"], 2);
    }
    rig.shutdown();

    let written = of_kind(&entries(log.path()), "nano");
    assert_eq!(written.len(), 2, "{written:?}");
    assert_eq!(written[0]["client"], "phone");
    assert_eq!(written[0]["remote"], true);
    assert_eq!(written[0]["client_id"], NANO_ID);
    assert_eq!(written[1]["client_seq"], 2);
}

#[test]
fn a_gate_with_choices_audits_the_choice_and_only_cancel_declines() {
    let log = tempfile::tempdir().unwrap();
    let rig = asking_rig(log.path());
    let mac = rig.client();
    let (session, mica) = rig.start(&mac);
    announce(&mica, &mac);
    let gate = || super::pushes::yes_no_gate("merge it?");
    // an input answer with text: the choice's id, never the text
    mica.says(gate());
    mac.event();
    mac.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"no: not yet"}}));
    drain(&mac);
    // a decide with a choice
    mica.says(gate());
    let ask = mac.event()["ask"].as_str().unwrap().to_owned();
    mac.send(json!({"type":"decide","session":session,"ask":ask,"decision":"approve","choice":"cancel"}));
    drain(&mac);
    // an older app's Approve: the gate's default
    mica.says(gate());
    let ask = mac.event()["ask"].as_str().unwrap().to_owned();
    mac.send(json!({"type":"decide","session":session,"ask":ask,"decision":"approve"}));
    drain(&mac);
    // miha lowercases the head word, so the audit does too
    mica.says(gate());
    mac.event();
    mac.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"No: later"}}));
    drain(&mac);
    // a plain `y`: the default too; ⌃C: declined, no choice
    mica.says(gate());
    mac.event();
    mac.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    drain(&mac);
    mica.says(gate());
    mac.event();
    mac.send(json!({"type":"input","session":session,"payload":"interrupt"}));
    drain(&mac);
    rig.shutdown();

    let approvals = of_kind(&entries(log.path()), "approval");
    let seen: Vec<(&str, Option<&str>)> = approvals
        .iter()
        .map(|entry| (entry["answer"].as_str().unwrap(), entry["choice"].as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            ("approved", Some("no")),
            ("declined", Some("cancel")),
            ("approved", Some("yes")),
            ("approved", Some("no")),
            ("approved", Some("yes")),
            ("declined", None),
        ]
    );
    assert!(approvals.iter().all(|entry| entry["subject"] == "ask-yes-no"));
}
