use super::*;

const MINUTE: Duration = Duration::from_secs(60);

#[test]
fn a_refused_path_loses_its_query_and_fragment() {
    assert_eq!(
        bare_path("/v1/stream?client=3&token=FAKE-TOKEN"),
        "/v1/stream"
    );
    assert_eq!(bare_path("/v1/request#FAKE-TOKEN"), "/v1/request");
    assert_eq!(bare_path("/v1/x\u{7}y"), "/v1/xy");
    assert_eq!(bare_path("?token=FAKE-TOKEN"), "");
}

#[test]
fn a_remote_is_its_ip_without_the_port() {
    assert_eq!(remote_ip("192.0.2.7:50123"), "192.0.2.7");
    assert_eq!(remote_ip("[fe80::1]:50123"), "fe80::1");
    assert_eq!(remote_ip("unknown"), "unknown");
}

#[test]
fn refusals_from_one_remote_gather_over_a_minute() {
    let mut surfacing = Surfacing::gathering(MINUTE);
    let start = Instant::now();
    surfacing.refused("192.0.2.7:1", "/v1/stream?token=FAKE-TOKEN", start);
    surfacing.refused("192.0.2.7:2", "/other", start + Duration::from_secs(30));
    surfacing.refused(
        "198.51.100.1:3",
        "/v1/request",
        start + Duration::from_secs(40),
    );
    assert_eq!(surfacing.deadline(), Some(start + MINUTE));
    assert!(surfacing
        .refusals_due(start + Duration::from_secs(59))
        .is_empty());
    let due = surfacing.refusals_due(start + MINUTE);
    assert_eq!(
        due,
        vec![("192.0.2.7".to_owned(), "/v1/stream".to_owned(), 2)]
    );
    assert_eq!(
        surfacing.deadline(),
        Some(start + Duration::from_secs(40) + MINUTE)
    );
}

#[test]
fn a_flood_of_remotes_is_capped_and_the_rest_gather_as_other() {
    let mut surfacing = Surfacing::gathering(MINUTE);
    let now = Instant::now();
    for n in 0..(REMOTES + 10) {
        surfacing.refused(&format!("10.0.{}.{}:1", n / 256, n % 256), "/", now);
    }
    assert_eq!(surfacing.refusals.len(), REMOTES + 1);
    assert_eq!(surfacing.refusals[OTHER].count, 10);
    // a remote already gathering keeps its own count
    surfacing.refused("10.0.0.0:2", "/", now);
    assert_eq!(surfacing.refusals["10.0.0.0"].count, 2);
}

#[test]
fn a_refused_access_is_pushed_again_once_ten_minutes_are_over() {
    let mut surfacing = Surfacing::gathering(MINUTE);
    let start = Instant::now();
    assert!(surfacing.refused_may_push(start));
    assert!(!surfacing.refused_may_push(start + MINUTE));
    assert!(!surfacing.refused_may_push(start + REFUSED_EVERY - Duration::from_secs(1)));
    assert!(surfacing.refused_may_push(start + REFUSED_EVERY));
    // held back from the second push, not the first
    assert!(!surfacing.refused_may_push(start + REFUSED_EVERY + MINUTE));
    assert_eq!(REFUSED_EVERY, Duration::from_secs(600));
}

#[test]
fn a_gate_holds_its_minute_then_holds_the_next_in_turn() {
    let mut gate = None;
    let start = Instant::now();
    assert!(
        !hold(&mut gate, (1, "a/x".into(), None), start + MINUTE),
        "the first goes"
    );
    assert!(hold(&mut gate, (2, "a/x".into(), None), start + MINUTE));
    assert!(hold(&mut gate, (3, "b/y".into(), None), start + MINUTE));
    assert_eq!(due(&mut gate, start, MINUTE), None);
    let held = due(&mut gate, start + MINUTE, MINUTE).unwrap();
    assert_eq!(
        held,
        [(2, "a/x".to_owned(), None), (3, "b/y".to_owned(), None)]
    );
    // the gathered push opened the next minute
    assert!(hold(&mut gate, (4, "a/x".into(), None), start + MINUTE));
    assert_eq!(due(&mut gate, start + MINUTE * 2, MINUTE).unwrap().len(), 1);
    // a minute with nothing held closes the gate
    assert_eq!(due(&mut gate, start + MINUTE * 3, MINUTE), None);
    assert!(gate.is_none());
}

#[test]
fn an_alert_says_what_it_is() {
    let refused = json!({"kind":"access","event":"refused","remote":"192.0.2.7","count":3});
    assert_eq!(
        alert_text(&refused),
        "Refused remote access from 192.0.2.7 (3 times)"
    );
    let once = json!({"kind":"access","event":"refused","remote":"192.0.2.7","count":1});
    assert_eq!(alert_text(&once), "Refused remote access from 192.0.2.7");
    let fence = json!({"kind":"sandbox","event":"denied","fence":true,"agent":"arch/comms"});
    assert_eq!(
        alert_text(&fence),
        "arch/comms reached for the audit log: the sandbox refused it"
    );
    let broken = json!({"kind":"audit","event":"break"});
    assert!(alert_text(&broken).contains("doesn't verify"));
}

/// mitp 7.6.0's fixture `web-reads.jsonl`, the parts the hub reads: the
/// reads in `report` and `notify` mode, and the cap's denials
fn web_reads_fixture() -> Vec<Value> {
    let sandbox = |event: &str, host: &str, more: Value| {
        let mut entry = json!({"kind":"sandbox","agent":"arch/designer-7","event":event,
            "op":"network","target_host":host,"target_port":443,"count":1});
        for (key, value) in more.as_object().unwrap() {
            entry[key] = value.clone();
        }
        entry
    };
    vec![
        sandbox("reported", "docs.rs", json!({"count":3})),
        sandbox("reported", "news.example", json!({"notify":true})),
        sandbox("denied", "docs.rs", json!({"detail":"read-cap"})),
        sandbox("denied", "docs.rs", json!({"detail":"read-cap-again","count":4})),
        sandbox("denied", "upload.example", json!({"detail":"send-cap"})),
        sandbox("denied", "example.com", json!({"count":2})),
    ]
}

#[test]
fn only_a_notify_read_is_pushed_and_only_the_read_cap_alerts() {
    let fixture = web_reads_fixture();
    let pushed: Vec<bool> = fixture.iter().map(is_notify_read).collect();
    assert_eq!(pushed, [false, true, false, false, false, false]);
    let alerts: Vec<bool> = fixture.iter().map(log::is_alert).collect();
    assert_eq!(alerts, [false, false, true, false, false, false]);
    let notable: Vec<bool> = fixture.iter().map(log::is_notable).collect();
    assert_eq!(notable, [true, true, true, true, true, false]);
    assert_eq!(
        alert_text(&fixture[2]),
        "arch/designer-7 hit the hour's cap on web reads: docs.rs refused"
    );
}

#[test]
fn an_agents_web_reads_are_named_with_each_host_once() {
    let hosts = |names: &[&str]| -> Vec<String> { names.iter().map(|&n| n.to_owned()).collect() };
    assert_eq!(
        reads_text(&hosts(&["news.example"]), "arch/x"),
        "Web read: news.example (arch/x)"
    );
    assert_eq!(
        reads_text(&hosts(&["a.org", "b.org", "a.org"]), "macs/researcher"),
        "Web reads: a.org, b.org (macs/researcher)"
    );
}

#[test]
fn crashes_are_named_together() {
    assert_eq!(
        crash_text(&["maha/engineer".into()]),
        "maha/engineer crashed"
    );
    assert_eq!(
        crash_text(&["a/x".into(), "b/y".into(), "c/z".into()]),
        "a/x, b/y and c/z crashed"
    );
    assert_eq!(crash_text(&[]), "An agent crashed");
}

#[test]
fn fence_alerts_gathered_say_who_and_how_often() {
    let names = |list: &[&str]| -> Vec<String> { list.iter().map(|s| (*s).to_owned()).collect() };
    assert_eq!(
        fence_text(&names(&["arch/x"; 12])),
        "arch/x reached for the audit log, 12 times"
    );
    assert_eq!(
        fence_text(&names(&["arch/x", "b/y", "arch/x"])),
        "arch/x and b/y reached for the audit log, 3 times"
    );
    assert_eq!(
        fence_text(&names(&["arch/x"])),
        "arch/x reached for the audit log: the sandbox refused it"
    );
}

#[test]
fn an_entry_is_named_by_its_agent_else_its_conversation() {
    assert_eq!(
        agent_name(&json!({"agent":"maha/engineer"})),
        "maha/engineer"
    );
    assert_eq!(
        agent_name(&json!({"agent":"","conversation":"2026-11-27-120000+1100"})),
        "2026-11-27-120000+1100"
    );
    assert_eq!(agent_name(&json!({})), "An agent");
}

#[test]
fn a_script_push_leads_with_the_script_and_says_why() {
    let a = "macs/engineer";
    assert_eq!(
        script_text("git-update-branch", WHY_CHANGED, a),
        "git-update-branch changed: first run by macs/engineer"
    );
    assert_eq!(
        script_text("git-push", WHY_HELPERS_CHANGED, a),
        "git-push's helpers changed: first run by macs/engineer"
    );
    assert_eq!(
        script_text("notarise-app", WHY_NEW, a),
        "New script: notarise-app, run by macs/engineer"
    );
    assert_eq!(
        script_text("publish-iphone", WHY_NOTIFY, a),
        "publish-iphone run by macs/engineer"
    );
    let run = |s: &str, why: &str| (s.to_owned(), why.to_owned());
    assert_eq!(
        scripts_text(&[
            run("git-push", WHY_CHANGED),
            run("git-branch-delete", WHY_NEW),
            run("git-push", WHY_NOTIFY)
        ]),
        "Changed scripts: git-push, git-branch-delete"
    );
    assert_eq!(
        scripts_text(&[run("publish-iphone", WHY_NOTIFY)]),
        "Scripts run: publish-iphone"
    );
    // only a keeper-surfaced run (with its `why`) is a script push
    let entry = json!({"kind":"script-run","script":"x","why":"new"});
    assert_eq!(
        script_run(&entry),
        Some(ScriptRun {
            script: "x".into(),
            why: "new".into()
        })
    );
    assert_eq!(script_run(&json!({"kind":"script-run","script":"x"})), None);
}
