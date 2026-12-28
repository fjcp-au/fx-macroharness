//! mitp 6.9.0's audit additions through the hub: the passes an approval
//! grants, the phones paired and forgotten, the listener's refusals
//! gathered, and the pushes for alerts and crashes (`hub::surfacing`), each
//! an `alerted`; and a client's banner of an alert (`audit-notified`
//! `alert`). The tokens are the tests' own fakes.

use super::audit::{announce, audit_session, entries, notified, of_kind, refusals};
use super::pushes::PHONE;
use super::*;
use macroharness_push::{Message, Push};
use macroharness_wire::wire::Decision;

/// the gathering minute, short
const GATHER: Duration = Duration::from_millis(800);

/// `asking_rig`'s, with a short gathering minute
fn surfacing_rig(dir: &Path) -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let dir = dir.to_owned();
    Rig::over(root, move |settings| {
        settings.audit_dir = Some(dir);
        settings.stop_timeout = Duration::from_millis(50);
        settings.summary_interval = Duration::ZERO;
        settings.gather = GATHER;
    })
}

fn of(all: &[Value], kind: &str, event: &str) -> Vec<Value> {
    of_kind(all, kind)
        .into_iter()
        .filter(|entry| entry["event"] == event)
        .collect()
}

/// the pushes about audit entries: waits up to five seconds for `count`
/// of them, then a little more for any beyond
fn audit_pushes(rig: &Rig, count: usize) -> Vec<Push> {
    let take = || -> Vec<Push> {
        rig.pusher
            .take()
            .into_iter()
            .filter(|push| push.custom.get("audit").is_some())
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = Vec::new();
    while got.len() < count && Instant::now() < deadline {
        got.extend(take());
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(100));
    got.extend(take());
    got
}

fn text_of(push: &Push) -> (&str, Option<&str>) {
    match &push.message {
        Message::Alert { text, category, .. } => (text, category.as_deref()),
        other => panic!("not an alert: {other:?}"),
    }
}

/// the whole log's text, for what must never be in it
fn log_text(dir: &Path) -> String {
    microprotocol_util::audit::segments(dir)
        .unwrap()
        .iter()
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect()
}

#[test]
fn an_approval_that_opens_a_pass_says_which() {
    let log = tempfile::tempdir().unwrap();
    let rig = surfacing_rig(log.path());
    let mac = rig.client();
    let (session, mica) = rig.start(&mac);
    announce(&mica, &mac);
    let answer = |text: &str| {
        mac.send(
            json!({"type":"input","session":session,"payload":{"type":"decision","answer":text}}),
        );
        mac.settle();
    };
    // the transcript's 5, at a gate that opens the five-minute pass
    mica.says(json!({"type":"approve","command":"unsandboxed run-shell: ls","detail":""}));
    mac.settle();
    answer("5");
    // the transcript's r, at a gate that offers the read pass
    mica.says(
        json!({"type":"approve","command":"chrome-read-unsandboxed: example.com",
        "detail":"","read_pass_host":"example.com"}),
    );
    mac.settle();
    answer("r");
    // the notification's five-minutes and read-pass
    mica.says(json!({"type":"approve","command":"unsandboxed run-shell: pwd","detail":""}));
    let ask = mac.event()["ask"].as_str().unwrap().to_owned();
    mac.send(json!({"type":"decide","session":session,"ask":ask,"decision":"five-minutes"}));
    mac.settle();
    mica.says(
        json!({"type":"approve","command":"chrome-read-unsandboxed: example.org",
        "detail":"","read_pass_host":"example.org"}),
    );
    let ask = mac.event()["ask"].as_str().unwrap().to_owned();
    mac.send(json!({"type":"decide","session":session,"ask":ask,"decision":"read-pass"}));
    mac.settle();
    // a plain yes opens nothing
    mica.says(json!({"type":"approve","command":"unsandboxed run-shell: id","detail":""}));
    mac.settle();
    answer("y");
    rig.shutdown();

    let approvals = of_kind(&entries(log.path()), "approval");
    let seen: Vec<(Value, Value)> = approvals
        .iter()
        .map(|entry| (entry["grants"].clone(), entry["pass_host"].clone()))
        .collect();
    assert_eq!(
        seen,
        [
            (json!("five-minutes"), Value::Null),
            (json!("read-pass"), json!("example.com")),
            (json!("five-minutes"), Value::Null),
            (json!("read-pass"), json!("example.org")),
            (Value::Null, Value::Null),
        ]
    );
    assert!(approvals.iter().all(|entry| entry["answer"] == "approved"));
}

/// 110913 (051041, the 13:07 click): a notification's `five-minutes` at a
/// gate that opens no pass (a tool's own y/N) approves that call alone: `y`
/// goes to MICA, the client is told `approve`, and the audit has a plain
/// approval, with no `grants`; 084763 (121341): the same at `agent-rename`'s
/// and `tier`'s own y/N
#[test]
fn five_minutes_at_a_gate_with_no_pass_approves_that_call_alone() {
    for command in [
        "remember --- /remember x",
        "agent-rename --- /rename-agent current coord-code",
        "tier --- /tier large",
    ] {
        five_minutes_approves_that_call_alone(command);
    }
}

fn five_minutes_approves_that_call_alone(command: &str) {
    let log = tempfile::tempdir().unwrap();
    let rig = surfacing_rig(log.path());
    let mac = rig.client();
    let (session, mica) = rig.start(&mac);
    announce(&mica, &mac);
    mica.says(json!({"type":"approve","command":command,"detail":""}));
    let ask = mac.event()["ask"].as_str().unwrap().to_owned();
    mac.send(json!({"type":"decide","req":"d","session":session,"ask":ask,"decision":"five-minutes"}));
    let decided = loop {
        if let line @ (Outbound::Decided { .. } | Outbound::Error { .. }) = mac.next() {
            break line;
        }
    };
    assert_eq!(
        decided,
        Outbound::Decided {
            req: Some("d".into()),
            session: session.clone(),
            ask,
            decision: Decision::Approve,
        },
        "{command}"
    );
    assert_eq!(
        mica.received().last().map(String::as_str),
        Some(r#"{"type":"decision","answer":"y"}"#),
        "{command}"
    );
    rig.shutdown();

    let approvals = of_kind(&entries(log.path()), "approval");
    assert_eq!(approvals.len(), 1, "{command}: {approvals:?}");
    assert_eq!(approvals[0]["answer"], "approved", "{command}");
    assert_eq!(approvals[0].get("grants"), None, "{command}: {approvals:?}");
}

#[test]
fn a_phone_paired_and_forgotten_is_written_by_its_short_form() {
    let log = tempfile::tempdir().unwrap();
    let rig = surfacing_rig(log.path());
    let phone = rig.remote();
    phone.register(PHONE, "sandbox");
    // registering again is no new pairing
    phone.register(PHONE, "sandbox");
    // unregistering a token kept forgets it; one not kept, nothing
    for _ in 0..2 {
        phone.send(json!({"type":"push-unregister","req":"u","token":PHONE}));
        phone.settle();
    }
    rig.shutdown();

    let all = entries(log.path());
    let paired = of(&all, "access", "paired");
    assert_eq!(paired.len(), 1, "{paired:?}");
    let forgotten = of(&all, "access", "forgotten");
    assert_eq!(forgotten.len(), 1, "{forgotten:?}");
    assert_eq!(forgotten[0]["why"], "removed");
    let short = json!(macroharness_push::short(PHONE));
    assert_eq!(paired[0]["device"], short);
    assert_eq!(forgotten[0]["device"], short);
    // mitp's `client_name`: no client names itself to maha, so null
    assert_eq!(paired[0].get("client_name"), Some(&Value::Null));
    assert_eq!(forgotten[0].get("client_name"), None);
    assert!(
        !log_text(log.path()).contains(PHONE),
        "a whole token in the log"
    );
}

#[test]
fn refusals_gather_with_no_query_and_push_an_alert_once_in_ten_minutes() {
    let log = tempfile::tempdir().unwrap();
    let rig = surfacing_rig(log.path());
    let phone = rig.remote();
    phone.register(PHONE, "sandbox");
    rig.handle
        .refused("192.0.2.7:50123", "/v1/stream?token=FAKE-TOKEN");
    rig.handle.refused("192.0.2.7:50124", "/v1/request");
    let pushes = audit_pushes(&rig, 1);
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(
        text_of(&pushes[0]),
        (
            "Refused remote access from 192.0.2.7 (2 times)",
            Some("question")
        )
    );
    assert_eq!(pushes[0].custom["audit"]["what"], "alert");
    let seq = pushes[0].custom["audit"]["seq"].as_u64().unwrap();
    // the next minute's refusal is written, and not pushed
    rig.handle.refused("192.0.2.7:50125", "/v1/stream");
    std::thread::sleep(GATHER * 2);
    assert!(audit_pushes(&rig, 0).is_empty());
    // the phone's banner of the alert is its `shown`; a seq that is no
    // alert's is refused
    let audit = audit_session(&phone);
    for about in [seq, 1] {
        notified(
            &phone,
            &audit,
            json!({"what":"alert","seq":about,"title":"Refused remote access"}),
        );
    }
    let refused = refusals(&phone);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].contains("no alert"), "{}", refused[0]);
    rig.shutdown();

    let all = entries(log.path());
    let gathered = of(&all, "access", "refused");
    assert_eq!(gathered.len(), 2, "{gathered:?}");
    assert_eq!(gathered[0]["seq"], seq);
    assert_eq!(gathered[0]["remote"], "192.0.2.7");
    assert_eq!(gathered[0]["path"], "/v1/stream");
    assert_eq!(gathered[0]["count"], 2);
    assert_eq!(gathered[1]["count"], 1);
    assert!(
        !log_text(log.path()).contains("FAKE-TOKEN"),
        "a query in the log"
    );
    let alerted = of(&all, "notification", "alerted");
    assert_eq!(alerted.len(), 1, "{alerted:?}");
    assert_eq!(alerted[0]["what"], "alert");
    assert_eq!(alerted[0]["about"], seq);
    assert_eq!(alerted[0]["pushed"], 1);
    let shown = of(&all, "notification", "shown");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0]["what"], "alert");
    assert_eq!(shown[0]["about"], seq);
    assert_eq!(shown[0]["client"], "phone");
}

/// a `sandbox` `denied` with `fence` by `agent`, written straight to the
/// log as miha would, from a microspace under the rig's root
fn fence_denial(rig: &Rig, dir: &Path, agent: &str) {
    fence_denial_in(&rig.root.path().join("ms"), dir, agent);
}

/// `fence_denial` from the microspace `microspace`
fn fence_denial_in(microspace: &Path, dir: &Path, agent: &str) {
    use microprotocol_util::audit::{append_to, Stamp, Who};
    let who = Who {
        agent: Some(agent.into()),
        conversation: None,
        microspace: microspace.display().to_string(),
        host: "mac".into(),
    };
    let fields = json!({"event":"denied","fence":true,"path":"/audit"});
    append_to(
        dir,
        &Stamp::now(),
        &who,
        "sandbox",
        fields.as_object().cloned().unwrap(),
        false,
    )
    .unwrap();
}

#[test]
fn fence_alerts_by_another_program_are_pushed_once_then_gathered_by_the_minute() {
    let log = tempfile::tempdir().unwrap();
    let rig = surfacing_rig(log.path());
    let phone = rig.remote();
    phone.register(PHONE, "sandbox");
    // the pairing is written once the keeper has read the log whole, so
    // what comes after it is new
    let deadline = Instant::now() + Duration::from_secs(5);
    while of(&entries(log.path()), "access", "paired").is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    fence_denial(&rig, log.path(), "arch/x");
    let first = audit_pushes(&rig, 1);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(
        text_of(&first[0]).0,
        "arch/x reached for the audit log: the sandbox refused it"
    );
    // a loop within its minute: one push for the lot when it ends; another
    // macrospace's denial is that harness's to push, not this one's
    let elsewhere = tempfile::tempdir().unwrap();
    fence_denial_in(elsewhere.path(), log.path(), "other/y");
    for _ in 0..5 {
        fence_denial(&rig, log.path(), "arch/x");
    }
    let gathered = audit_pushes(&rig, 1);
    assert_eq!(gathered.len(), 1, "{gathered:?}");
    assert_eq!(
        text_of(&gathered[0]).0,
        "arch/x reached for the audit log, 5 times"
    );
    assert_eq!(gathered[0].custom["audit"]["what"], "alert");
    rig.shutdown();

    let all = entries(log.path());
    let fences: Vec<Value> = of(&all, "sandbox", "denied")
        .into_iter()
        .filter(|entry| entry["agent"] == "arch/x")
        .collect();
    assert_eq!(fences.len(), 6, "{fences:?}");
    let alerted = of(&all, "notification", "alerted");
    let about: Vec<&Value> = alerted.iter().map(|entry| &entry["about"]).collect();
    let seqs: Vec<&Value> = fences.iter().map(|entry| &entry["seq"]).collect();
    assert_eq!(about, seqs, "an alerted for each");
    assert!(alerted
        .iter()
        .all(|entry| entry["what"] == "alert" && entry["pushed"] == 1));
}

#[test]
fn a_crash_is_pushed_at_once_and_those_in_its_minute_together() {
    let log = tempfile::tempdir().unwrap();
    let rig = surfacing_rig(log.path());
    let (mac, phone) = (rig.client(), rig.remote());
    phone.register(PHONE, "sandbox");
    let crash = || {
        let (_, mica) = rig.start(&mac);
        announce(&mica, &mac);
        mica.events.exited(Some(101));
        mac.settle();
    };
    crash();
    let first = audit_pushes(&rig, 1);
    assert_eq!(first.len(), 1, "{first:?}");
    let (text, _) = text_of(&first[0]);
    assert!(
        text.ends_with(" crashed") && !text.contains(" and "),
        "{text}"
    );
    assert_eq!(first[0].custom["audit"]["what"], "crash");
    // two more within its minute: one push for both when it ends
    crash();
    crash();
    let gathered = audit_pushes(&rig, 1);
    assert_eq!(gathered.len(), 1, "{gathered:?}");
    let (text, _) = text_of(&gathered[0]);
    assert!(
        text.contains(" and ") && text.ends_with(" crashed"),
        "{text}"
    );
    rig.shutdown();

    let all = entries(log.path());
    let crashed: Vec<Value> = of(&all, "agent", "ended")
        .into_iter()
        .filter(|entry| entry["reason"] == "crashed")
        .collect();
    assert_eq!(crashed.len(), 3, "{crashed:?}");
    let alerted = of(&all, "notification", "alerted");
    let about: Vec<&Value> = alerted.iter().map(|entry| &entry["about"]).collect();
    let seqs: Vec<&Value> = crashed.iter().map(|entry| &entry["seq"]).collect();
    assert_eq!(about, seqs);
    assert!(alerted
        .iter()
        .all(|entry| entry["what"] == "crash" && entry["pushed"] == 1));
}

/// a `script-run` of `script` with `sha` by `agent`, written straight to
/// the log as mito would, from a microspace under the rig's root
fn script_run(rig: &Rig, dir: &Path, agent: &str, script: &str, sha: &str) {
    use microprotocol_util::audit::{append_to, Stamp, Who};
    let who = Who {
        agent: Some(agent.into()),
        conversation: None,
        microspace: rig.root.path().join("ms").display().to_string(),
        host: "mac".into(),
    };
    let fields = json!({"script": script, "sha": sha, "tier": "reported", "exit_code": 0});
    append_to(
        dir,
        &Stamp::now(),
        &who,
        "script-run",
        fields.as_object().cloned().unwrap(),
        false,
    )
    .unwrap();
}

#[test]
fn a_changed_script_is_pushed_at_once_and_those_in_its_minute_together() {
    let log = tempfile::tempdir().unwrap();
    let rig = surfacing_rig(log.path());
    let phone = rig.remote();
    phone.register(PHONE, "sandbox");
    let deadline = Instant::now() + Duration::from_secs(5);
    while of(&entries(log.path()), "access", "paired").is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    script_run(&rig, log.path(), "macs/engineer", "git-push", "s1");
    let first = audit_pushes(&rig, 1);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(
        text_of(&first[0]),
        ("New script: git-push, run by macs/engineer", Some("question"))
    );
    assert_eq!(first[0].custom["audit"]["what"], "script");
    // a known version pushes nothing; two changes in the minute gather
    script_run(&rig, log.path(), "macs/engineer", "git-push", "s1");
    script_run(&rig, log.path(), "arch/comms", "git-push", "s2");
    script_run(&rig, log.path(), "arch/comms", "git-branch-delete", "b1");
    let gathered = audit_pushes(&rig, 1);
    assert_eq!(gathered.len(), 1, "{gathered:?}");
    assert_eq!(
        text_of(&gathered[0]).0,
        "Changed scripts: git-push, git-branch-delete"
    );
    rig.shutdown();

    let alerted = of(&entries(log.path()), "notification", "alerted");
    let said: Vec<(&Value, &Value, &Value)> = alerted
        .iter()
        .map(|entry| (&entry["what"], &entry["script"], &entry["why"]))
        .collect();
    assert_eq!(
        said,
        [
            (&json!("script"), &json!("git-push"), &json!("new")),
            (&json!("script"), &json!("git-push"), &json!("changed")),
            (&json!("script"), &json!("git-branch-delete"), &json!("new")),
        ]
    );
}

/// a `sandbox` entry by `agent` about `host`, with `fields` (a web read,
/// or the cap's denial)
fn web_entry(rig: &Rig, dir: &Path, agent: &str, host: &str, fields: Value) {
    use microprotocol_util::audit::{append_to, Stamp, Who};
    let who = Who {
        agent: Some(agent.into()),
        conversation: None,
        microspace: rig.root.path().join("ms").display().to_string(),
        host: "mac".into(),
    };
    let mut all = json!({"op":"network","target_host":host,"target_port":443,"count":1});
    for (key, value) in fields.as_object().unwrap() {
        all[key] = value.clone();
    }
    append_to(
        dir,
        &Stamp::now(),
        &who,
        "sandbox",
        all.as_object().cloned().unwrap(),
        false,
    )
    .unwrap();
}

#[test]
fn notify_reads_are_pushed_per_agent_and_gathered_by_the_minute() {
    let log = tempfile::tempdir().unwrap();
    let rig = surfacing_rig(log.path());
    let phone = rig.remote();
    phone.register(PHONE, "sandbox");
    let deadline = Instant::now() + Duration::from_secs(5);
    while of(&entries(log.path()), "access", "paired").is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let read = json!({"event":"reported","notify":true});
    // a read in `report` mode is not pushed
    web_entry(&rig, log.path(), "arch/x", "quiet.example", json!({"event":"reported"}));
    web_entry(&rig, log.path(), "arch/x", "news.example", read.clone());
    let first = audit_pushes(&rig, 1);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(
        text_of(&first[0]),
        ("Web read: news.example (arch/x)", Some("question"))
    );
    assert_eq!(first[0].custom["audit"]["what"], "web-read");
    // another agent's first goes at once; arch/x's in its minute gather
    web_entry(&rig, log.path(), "arch/x", "a.org", read.clone());
    web_entry(&rig, log.path(), "macs/y", "c.org", read.clone());
    web_entry(&rig, log.path(), "arch/x", "b.org", read.clone());
    web_entry(&rig, log.path(), "arch/x", "a.org", read.clone());
    let more = audit_pushes(&rig, 2);
    let texts: Vec<&str> = more.iter().map(|push| text_of(push).0).collect();
    assert_eq!(
        texts,
        ["Web read: c.org (macs/y)", "Web reads: a.org, b.org (arch/x)"]
    );
    // the cap's first denial alerts at once, not gathered
    web_entry(&rig, log.path(), "arch/x", "docs.rs", json!({"event":"denied","detail":"read-cap"}));
    let capped = audit_pushes(&rig, 1);
    assert_eq!(capped.len(), 1, "{capped:?}");
    assert_eq!(
        text_of(&capped[0]).0,
        "arch/x hit the hour's cap on web reads: docs.rs refused"
    );
    assert_eq!(capped[0].custom["audit"]["what"], "alert");
    rig.shutdown();

    let all = entries(log.path());
    let reads: Vec<Value> = of(&all, "sandbox", "reported")
        .into_iter()
        .filter(|entry| entry["notify"] == true)
        .collect();
    let alerted = of(&all, "notification", "alerted");
    let web: Vec<&Value> = alerted
        .iter()
        .filter(|entry| entry["what"] == "web-read")
        .map(|entry| &entry["about"])
        .collect();
    let mut seqs: Vec<&Value> = reads.iter().map(|entry| &entry["seq"]).collect();
    let mut web_sorted = web.clone();
    seqs.sort_by_key(|seq| seq.as_u64());
    web_sorted.sort_by_key(|seq| seq.as_u64());
    assert_eq!(web_sorted, seqs, "an alerted for each notify read");
    assert!(alerted.iter().all(|entry| entry["pushed"] == 1));
    assert_eq!(
        alerted.iter().filter(|entry| entry["what"] == "alert").count(),
        1
    );
}
