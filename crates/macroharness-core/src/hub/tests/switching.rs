//! `switch-requested`: MICA's `/agent X` or `/agent-new` under a harness that
//! offers it (`hub::switching`). The harness starts the agent it names in a
//! new agent session, with the same watchers, and ends the old one as
//! `switching`, naming its successor; all else stays with the old agent and
//! ends with it.

use super::*;

const STAMP: &str = "2026-11-05-100000+1100";
const OTHER: &str = "2026-12-03-200000+1100";

#[test]
fn a_switch_request_starts_the_named_agent_for_the_watchers() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, old) = rig.start(&a);
    assert!(matches!(b.next(), Outbound::SessionStarted { .. }));
    b.attach(&session);
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    a.event();
    b.event();
    // MICA was offered the feature
    assert!(old.received_all()[0].contains("switch-requested"));
    let request = json!({"type":"switch-requested","agent":OTHER});
    old.says(request.clone());
    let mut replaced = String::new();
    for client in [&a, &b] {
        assert_eq!(client.event(), request);
        // the old agent shows as exiting, not restarting: the harness sets
        // `agent_ending` itself, whether or not MICA sends one
        let mut exiting = false;
        let (new, summary) = loop {
            match client.line() {
                Outbound::SessionUpdated {
                    session: ref on,
                    ref summary,
                } if *on == session => {
                    exiting |=
                        summary["agent_ending"] == "stopped" && summary["status"] == "exiting";
                }
                Outbound::SessionUpdated { .. } => {}
                Outbound::SessionStarted {
                    session: new,
                    summary,
                    ..
                } => break (new, summary.unwrap()),
                other => panic!("not session-started: {other:?}"),
            }
        };
        assert!(exiting, "the old session shown exiting");
        assert_ne!(new, session);
        assert_eq!(summary["conversation"], OTHER, "{summary}");
        // another agent starts: Starting, not Restarting
        assert_eq!(summary["status"], "starting", "{summary}");
        let going = Outbound::SessionEnding {
            session: session.clone(),
            reason: EndReason::Switching,
            replaced_by: Some(new.clone()),
        };
        assert_eq!(client.next(), going);
        assert!(matches!(
            client.next(),
            Outbound::Attached { session: ref on, req: None, .. } if *on == new
        ));
        replaced = new;
    }
    // the target's stamp, and no `--cwd`: it starts in its own home
    let replacement = rig.fake(1);
    assert_eq!(replacement.launch.args.last().unwrap(), OTHER);
    assert!(
        !replacement.launch.args.iter().any(|arg| arg == "--cwd"),
        "{:?}",
        replacement.launch.args
    );
    assert!(old.closed());
    old.events.exited(Some(0));
    assert_eq!(
        a.next(),
        Outbound::SessionEnded {
            session: session.clone(),
            reason: EndReason::Switching,
            code: Some(0),
            replaced_by: Some(replaced.clone()),
        }
    );
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = a.next() else {
        panic!("not sessions")
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].watchers, 2);
    let summary = super::mail::listed(&a, &replaced);
    assert_eq!(summary["conversation"], OTHER, "{summary}");
}

/// the lines a fake MICA was sent, past the harness's first one
fn lines_of(fake: &Fake) -> Vec<Value> {
    fake.received()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_switch_carries_humans_queued_lines_to_the_new_agent() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    old.says(json!({"type":"title","activity":"working"}));
    a.send(json!({"type":"queue","session":session,"text":"later"}));
    wait_for("the line queued", || {
        super::mail::listed(&a, &session)["queued"]
            .as_array()
            .is_some_and(|queued| queued.len() == 1)
    });
    old.says(json!({"type":"switch-requested","agent":OTHER}));
    wait_for("the switch", || rig.spawned() == 2);
    let new = rig.fake(1);
    new.says(prompt());
    wait_for("the queued line", || !new.received().is_empty());
    let lines = lines_of(&new);
    assert_eq!(lines[0]["text"], "later");
    assert!(lines[0].get("origin").is_none(), "The human's words: {lines:?}");
}

#[test]
fn a_stop_beats_the_agents_own_switch_request() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    a.send(json!({"type":"stop-agent","req":"r","session":session}));
    // the old MICA's /agent crossed the stop: its exit still ends it Stopped
    old.says(json!({"type":"switch-requested","agent":OTHER}));
    old.events.exited(Some(0));
    let end = a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
    assert!(
        matches!(
            end,
            Outbound::SessionEnded {
                reason: EndReason::Stopped,
                ..
            }
        ),
        "{end:?}"
    );
    assert_eq!(rig.spawned(), 1, "no new MICA");
}

/// a request naming no agent, or an empty one, starts nothing: the exit
/// ends the session as any exit does
#[test]
fn a_switch_request_naming_no_agent_starts_nothing() {
    let requests = [
        json!({"type":"switch-requested"}),
        json!({"type":"switch-requested","agent":""}),
    ];
    for request in requests {
        let rig = Rig::new();
        let a = rig.client();
        let (session, old) = rig.start(&a);
        old.says(request.clone());
        assert_eq!(a.event(), request);
        old.events.exited(Some(0));
        let end = a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
        assert_eq!(
            end,
            Outbound::SessionEnded {
                session,
                reason: EndReason::Exited,
                code: Some(0),
                replaced_by: None,
            },
            "{request}"
        );
        assert_eq!(rig.spawned(), 1, "no new MICA for {request}");
    }
}

#[test]
fn a_switch_that_cannot_start_ends_the_session_with_no_successor() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    // the folder goes, so the new MICA has nowhere to start
    std::fs::remove_dir_all(rig.root.path().join("ms")).unwrap();
    old.says(json!({"type":"switch-requested","agent":OTHER}));
    a.event();
    assert_eq!(
        a.next(),
        Outbound::SessionEnding {
            session,
            reason: EndReason::Switching,
            replaced_by: None,
        }
    );
}

#[test]
fn a_switch_mid_turn_gives_the_new_agent_no_carry_on() {
    let rig = Rig::new();
    let a = rig.client();
    let (_, old) = rig.start(&a);
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    old.says(json!({"type":"title","activity":"working"}));
    old.says(json!({"type":"switch-requested","agent":OTHER}));
    wait_for("the switch", || rig.spawned() == 2);
    let new = rig.fake(1);
    new.says(prompt());
    std::thread::sleep(Duration::from_millis(300));
    assert!(new.received().is_empty(), "{:?}", new.received());
}

#[test]
fn a_switch_is_audited_as_the_old_agents_end_and_the_new_ones_start() {
    let log = tempfile::tempdir().unwrap();
    let dir = log.path().to_owned();
    let rig = Rig::with(move |settings| settings.audit_dir = Some(dir));
    let a = rig.client();
    let (_, old) = rig.start(&a);
    super::audit::announce(&old, &a);
    old.says(json!({"type":"switch-requested","agent":OTHER}));
    wait_for("the switch", || rig.spawned() == 2);
    let new = rig.fake(1);
    new.says(json!({"type":"conversation-changed","id":"notes","stamp":OTHER}));
    a.until(|line| {
        matches!(line, Outbound::Event { payload, .. } if payload["type"] == "conversation-changed")
    });
    rig.shutdown();

    let all = super::audit::entries(log.path());
    let events: Vec<(String, Value)> = super::audit::of_kind(&all, "agent")
        .iter()
        .map(|entry| {
            (
                entry["event"].as_str().unwrap().to_owned(),
                entry["reason"].clone(),
            )
        })
        .collect();
    // no `restarted`: another agent, started as any resume is
    assert_eq!(
        events,
        [
            ("started".into(), Value::Null),
            ("ended".into(), json!("switching")),
            ("resumed".into(), Value::Null),
        ],
        "{all:?}"
    );
}

/// the target was taken in between: the new MICA exits before its hello,
/// and its session ends as any failed start
#[test]
fn a_new_agent_that_exits_before_it_is_up_ends_as_any_failed_start() {
    let rig = Rig::new();
    let a = rig.client();
    let (_, old) = rig.start(&a);
    old.says(json!({"type":"switch-requested","agent":OTHER}));
    let new = loop {
        if let Outbound::SessionStarted { session, .. } = a.next() {
            break session;
        }
    };
    rig.fake(1).events.exited(Some(1));
    old.events.exited(Some(0));
    let end =
        a.until(|line| matches!(line, Outbound::SessionEnded { session: on, .. } if *on == new));
    assert!(
        matches!(
            end,
            Outbound::SessionEnded {
                reason: EndReason::Exited,
                code: Some(1),
                ..
            }
        ),
        "{end:?}"
    );
}
