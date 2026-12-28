//! The on-idle queue through the hub: watchers queueing lines for a busy
//! fake MICA, and taking them back.

use super::mail::listed;
use super::*;

/// a session `a` started, with `b` watching too, mid-turn
fn busy(rig: &Rig) -> (Watcher, Watcher, String, Fake) {
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    let b = rig.client();
    b.attach(&session);
    mica.says(json!({"type":"title","activity":"working"}));
    a.event();
    b.event();
    (a, b, session, mica)
}

fn queued(watcher: &Watcher, session: &str, text: &str) -> String {
    watcher.send(json!({"type":"queue","req":"q","session":session,"text":text}));
    match watcher.next() {
        Outbound::Queued { req, id, .. } => {
            assert_eq!(req.as_deref(), Some("q"));
            id
        }
        other => panic!("not queued: {other:?}"),
    }
}

fn line(text: &str) -> String {
    json!({"type":"line","text":text}).to_string()
}

#[test]
fn queued_lines_wait_for_the_prompt_and_go_together_oldest_first() {
    let rig = Rig::new();
    let (a, b, session, mica) = busy(&rig);
    assert_eq!(queued(&a, &session, "and tabs"), "q1");
    assert_eq!(queued(&b, &session, "and spaces"), "q2");
    assert_eq!(queued(&a, &session, "then stop"), "q3");
    let summary = listed(&a, &session);
    let entries = summary["queued"].as_array().unwrap();
    let texts: Vec<&str> = entries
        .iter()
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["and tabs", "and spaces", "then stop"]);
    assert!(entries.iter().all(|e| e["source"] == "watcher"));
    // each records who queued it, for display
    assert_eq!(entries[0]["client"], entries[2]["client"]);
    assert_ne!(entries[0]["client"], entries[1]["client"]);

    // any watcher may take one back
    b.send(json!({"type":"unqueue","req":"u","session":session,"id":"q3"}));
    assert_eq!(
        b.next(),
        Outbound::Unqueued {
            req: Some("u".into()),
            session: session.clone(),
            id: "q3".into()
        }
    );
    b.send(json!({"type":"unqueue","session":session,"id":"q3"}));
    assert!(b.error().contains("no queued entry q3"));
    a.quiet();
    assert!(mica.received().is_empty(), "nothing goes mid-turn");

    // together, as one line, every watcher seeing it answered
    mica.says(prompt());
    for watcher in [&a, &b] {
        assert_eq!(watcher.event()["type"], "prompt");
        assert!(matches!(watcher.next(), Outbound::GateResolved { .. }));
    }
    assert_eq!(mica.received(), [line("and tabs\n\nand spaces")]);
    mica.says(prompt());
    assert_eq!(a.event()["type"], "prompt");
    a.quiet();
    assert_eq!(mica.received().len(), 1, "the queue is empty");
    assert!(listed(&a, &session).get("queued").is_none());
}

#[test]
fn a_shell_line_goes_alone_and_append_adds_to_the_last_line() {
    let rig = Rig::new();
    let (a, b, session, mica) = busy(&rig);
    assert_eq!(queued(&a, &session, "one"), "q1");
    a.send(json!({"type":"queue","req":"q","session":session,"text":"two","append":true}));
    assert!(matches!(a.next(), Outbound::Queued { id, .. } if id == "q1"));
    a.send(json!({"type":"queue","session":session,"text":"ls","shell":"2","append":true}));
    assert!(matches!(a.next(), Outbound::Queued { id, .. } if id == "q2"));
    b.send(json!({"type":"queue","session":session,"text":"three","append":true}));
    assert!(matches!(b.next(), Outbound::Queued { id, .. } if id == "q3"));
    // the summary shows the appended text
    let summary = listed(&a, &session);
    assert_eq!(summary["queued"][0]["text"], "one\n\ntwo");

    for _ in 0..3 {
        mica.says(prompt());
        a.event();
        a.next();
    }
    let sent: Vec<Value> = mica
        .received()
        .iter()
        .map(|sent| serde_json::from_str(sent).unwrap())
        .collect();
    assert_eq!(
        sent,
        [
            json!({"type":"line","text":"one\n\ntwo"}),
            json!({"type":"line","text":"ls","shell":"2"}),
            json!({"type":"line","text":"three"}),
        ]
    );
}

#[test]
fn a_line_queued_at_an_open_prompt_goes_at_once() {
    let rig = Rig::new();
    let (a, _b, session, mica) = busy(&rig);
    mica.says(prompt());
    a.event();
    queued(&a, &session, "now");
    assert!(matches!(a.next(), Outbound::GateResolved { .. }));
    assert_eq!(mica.received(), [line("now")]);
}

#[test]
fn a_slash_command_is_queued_and_sent_like_any_line() {
    let rig = Rig::new();
    let (a, _b, session, mica) = busy(&rig);
    queued(&a, &session, "/switch-convo tabs");
    mica.says(prompt());
    a.event();
    a.next();
    assert_eq!(mica.received(), [line("/switch-convo tabs")]);
}

#[test]
fn the_queue_ends_with_its_session() {
    let rig = Rig::new();
    let (a, b, session, mica) = busy(&rig);
    queued(&a, &session, "never sent");
    a.send(json!({"type":"stop","session":session}));
    assert!(matches!(a.next(), Outbound::Stopped { .. }));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    b.send(json!({"type":"queue","session":session,"text":"late"}));
    while !matches!(b.next(), Outbound::Error { .. }) {}
    mica.says(prompt());
    a.quiet();
    assert!(mica
        .received()
        .iter()
        .all(|sent| !sent.contains("never sent")));
}

#[test]
fn queue_and_unqueue_are_for_watchers_of_agent_sessions() {
    let rig = Rig::new();
    let (a, _b, session, _mica) = busy(&rig);
    let c = rig.client();
    c.send(json!({"type":"queue","session":session,"text":"hi"}));
    assert!(c.error().contains("not attached"));
    c.send(json!({"type":"unqueue","session":session,"id":"q1"}));
    assert!(c.error().contains("not attached"));
    a.send(json!({"type":"queue","session":"s99","text":"hi"}));
    assert!(a.error().contains("no session s99"));
}

#[test]
fn a_queued_line_keeps_its_other_fields_and_sends_them_as_they_came() {
    let rig = Rig::new();
    let (a, b, session, mica) = busy(&rig);
    let context = json!({
        "path": "docs/a.md",
        "selection": {"from": {"line": 1, "column": 1}, "to": {"line": 2, "column": 4}},
        "text": "abc",
        "rev": null,
    });
    a.send(json!({
        "type":"queue","req":"q","session":session,"text":"fix this",
        "editor_context": context,
    }));
    assert!(matches!(a.next(), Outbound::Queued { .. }));
    a.send(json!({"type":"queue","session":session,"text":"$ ls","shell":"2"}));
    assert!(matches!(a.next(), Outbound::Queued { .. }));

    // clients are shown the text alone, as before
    let summary = listed(&b, &session);
    let entries = summary["queued"].as_array().unwrap();
    assert_eq!(entries[0]["text"], "fix this");
    assert!(entries[0].get("editor_context").is_none());
    assert!(entries[1].get("shell").is_none());

    mica.says(prompt());
    a.event();
    a.next();
    let sent: Value = serde_json::from_str(&mica.received()[0]).unwrap();
    assert_eq!(
        sent,
        json!({"type":"line","text":"fix this","editor_context":context})
    );
    mica.says(prompt());
    a.event();
    a.next();
    let sent: Value = serde_json::from_str(&mica.received()[1]).unwrap();
    assert_eq!(sent, json!({"type":"line","text":"$ ls","shell":"2"}));
}

#[test]
fn the_wake_cause_is_a_grant_only_after_a_pacer_hold_and_a_watchers_line_is_none() {
    use super::super::idle::wake_cause;
    use macroharness_prompts::idle::Source;
    assert_eq!(wake_cause(Source::Mail, false), Some("mail"));
    assert_eq!(wake_cause(Source::Schedule, false), Some("reminder"));
    // the pacer held it, and now lets it go: a grant, whatever woke it
    assert_eq!(wake_cause(Source::Mail, true), Some("grant"));
    assert_eq!(wake_cause(Source::Schedule, true), Some("grant"));
    // a watcher's line is no wake
    assert_eq!(wake_cause(Source::Watcher, false), None);
    assert_eq!(wake_cause(Source::Watcher, true), None);
}

#[test]
fn the_wake_cause_line_names_the_reminder_but_a_grant_keeps_its_own_text() {
    use super::super::idle::wake_cause_line;
    assert_eq!(wake_cause_line("a/b", "reminder", Some("rm-1")), "wake_cause a/b: reminder rm-1");
    assert_eq!(wake_cause_line("a/b", "reminder", None), "wake_cause a/b: reminder");
    assert_eq!(wake_cause_line("a/b", "grant", Some("rm-1")), "wake_cause a/b: grant");
    assert_eq!(wake_cause_line("a/b", "mail", None), "wake_cause a/b: mail");
}

/// 175626: the human's text queued while the agent is busy is answered at once,
/// though another client keeps the hub busy with requests; a hub that
/// stalls here is what made the composer lag (104258)
///
/// - the load is the design's: many fake sessions, and a client that repeats
///   a request (`rescan`, since maha has no nav-tree request)
/// - both times are printed (`--nocapture`), so the run before the fix gives
///   the numbers for moving the work off the hub thread
/// - the fix: a `queue` line goes ahead of other clients' waiting lines (`hub::priority`)
/// - the bound is 250 ms, not the design's 100, so a loaded laptop doesn't
///   flake it; the printed times say how far off a pass is
#[test]
fn a_queue_request_is_answered_promptly_while_another_client_repeats_a_request() {
    // no summary throttle: the hub holds a summary back up to `summary_interval`
    // (1 s) after the last one, by design, which is not the stall measured here
    let rig = Rig::with(|settings| settings.summary_interval = Duration::ZERO);
    let (a, _b, session, _mica) = busy(&rig);
    let others = rig.client();
    let _fakes: Vec<_> = (0..50).map(|_| rig.start(&others)).collect();
    let noisy = rig.client();
    for n in 0..40 {
        noisy.send(json!({"type":"rescan","req":format!("r{n}"),"location":"ms"}));
    }
    let sent = std::time::Instant::now();
    a.send(json!({"type":"queue","req":"q","session":session,"text":"now"}));
    loop {
        if let Outbound::Queued { req, .. } = a.next() {
            assert_eq!(req.as_deref(), Some("q"));
            break;
        }
    }
    let reply = sent.elapsed();
    // the summary the hub pushes after the reply, listing the entry
    let Outbound::SessionUpdated { summary, .. } = a.until(|line| {
        matches!(line, Outbound::SessionUpdated { summary, .. }
            if summary["queued"].as_array().is_some_and(|queued| queued.len() == 1))
    }) else {
        unreachable!()
    };
    let in_summary = sent.elapsed();
    assert_eq!(summary["queued"].as_array().map(Vec::len), Some(1));
    eprintln!(
        "175626: queued reply {} ms, summary listing the entry {} ms",
        reply.as_millis(),
        in_summary.as_millis()
    );
    let bound = std::time::Duration::from_millis(250);
    assert!(
        reply < bound && in_summary < bound,
        "behind a client's repeated requests: queued reply {} ms, summary {} ms",
        reply.as_millis(),
        in_summary.as_millis()
    );
}
