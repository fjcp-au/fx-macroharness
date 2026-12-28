//! `restart-requested`: MICA's `/restart` under a harness that offers it. The
//! harness starts a new agent session on the same conversation, with the same
//! watchers, and ends the old one as `restarting`, naming its successor.
//! A front end's `restart-agent` and `stop-agent` for an agent session.

use super::*;
use macroharness_wire::wire::AgentWas;

const STAMP: &str = "2026-11-05-100000+1100";

#[test]
fn a_restart_request_relaunches_the_session_for_its_watchers() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, old) = rig.start(&a);
    assert!(matches!(b.next(), Outbound::SessionStarted { .. }));
    b.send(json!({"type":"attach","session":session}));
    assert!(matches!(b.next(), Outbound::Attached { .. }));
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    a.event();
    b.event();
    // MICA offered the feature, and its relaunch will be told the same
    assert!(old.received_all()[0].contains("restart-requested"));
    let request = json!({"type":"restart-requested","reason":"config changed"});
    old.says(request.clone());
    assert_eq!(a.event(), request);
    assert_eq!(b.event(), request);
    // the new MICA waits for the old one's exit, so its toolbox has stopped
    // its shells before the new one starts them (122005)
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(rig.spawned(), 1, "the new MICA waits for the old one's exit");
    old.events.exited(Some(0));
    // the new session is announced, naming its conversation before its MICA
    // has (a client finds the agent's row by it, rather than making a
    // nameless one), then the old one ends naming it
    let mut replaced = String::new();
    for client in [&a, &b] {
        let Outbound::SessionStarted {
            session: new,
            summary,
            ..
        } = client.until(|line| matches!(line, Outbound::SessionStarted { .. }))
        else {
            panic!("not session-started")
        };
        assert_ne!(new, session);
        let summary = summary.unwrap();
        assert_eq!(summary["conversation"], STAMP);
        // Restarting till its MICA's first state
        assert_eq!(summary["status"], "restarting", "{summary}");
        replaced = new.clone();
        let going = Outbound::SessionEnding {
            session: session.clone(),
            reason: EndReason::Restarting,
            replaced_by: Some(new.clone()),
        };
        assert_eq!(client.next(), going);
        let gone = Outbound::SessionEnded {
            session: session.clone(),
            reason: EndReason::Restarting,
            code: Some(0),
            replaced_by: Some(new.clone()),
        };
        assert_eq!(client.next(), gone);
        // both watchers are on the new session
        assert!(matches!(
            client.next(),
            Outbound::Attached { session: ref on, .. } if *on == new
        ));
    }
    let replacement = rig.fake(1);
    assert_eq!(replacement.launch.args.last().unwrap(), STAMP);
    // the new session answers its watchers
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = a.next() else {
        panic!("not sessions")
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].watchers, 2);
    let summary = super::mail::listed(&a, &replaced);
    assert_eq!(summary["status"], "restarting", "{summary}");
    replacement.says(json!({"type":"title","activity":"working"}));
    a.event();
    let summary = super::mail::listed(&a, &replaced);
    assert_eq!(summary["status"], "waiting-on-ai", "{summary}");
}

/// the lines a fake MICA was sent, past the harness's first one
fn lines_of(fake: &Fake) -> Vec<Value> {
    fake.received()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_restart_mid_turn_carries_humans_queued_lines_then_carries_on() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    old.says(json!({"type":"title","activity":"working"}));
    a.send(json!({"type":"queue","session":session,"text":"later"}));
    wait_for("the line queued", || {
        super::mail::listed(&a, &session)["queued"]
            .as_array()
            .is_some_and(|queued| queued.len() == 1)
    });
    old.says(json!({"type":"restart-requested","mid_turn":true}));
    old.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    let new = rig.fake(1);
    new.says(prompt());
    wait_for("the queued line", || !new.received().is_empty());
    let lines = lines_of(&new);
    assert_eq!(lines[0]["text"], "later");
    assert!(lines[0].get("origin").is_none(), "The human's words: {lines:?}");
    new.says(json!({"type":"title","activity":"working"}));
    new.says(json!({"type":"title","activity":"idle"}));
    new.says(prompt());
    wait_for("the carry-on", || lines_of(&new).len() == 2);
    let lines = lines_of(&new);
    assert_eq!(lines[1]["text"], "Carry on with what you were doing.");
    assert_eq!(lines[1]["origin"], "harness");
}

#[test]
fn a_restart_at_the_prompt_gets_no_carry_on() {
    let rig = Rig::new();
    let a = rig.client();
    let (_, old) = rig.start(&a);
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    old.says(prompt());
    old.says(json!({"type":"restart-requested","mid_turn":false}));
    old.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    let new = rig.fake(1);
    new.says(prompt());
    std::thread::sleep(Duration::from_millis(300));
    assert!(new.received().is_empty(), "{:?}", new.received());
}

#[test]
fn a_restart_that_cannot_start_ends_the_session_with_no_successor() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    // the folder goes, so the new MICA has nowhere to start
    std::fs::remove_dir_all(rig.root.path().join("ms")).unwrap();
    old.says(json!({"type":"restart-requested"}));
    a.event();
    old.events.exited(Some(0));
    assert_eq!(
        a.until(|line| matches!(line, Outbound::SessionEnding { .. })),
        Outbound::SessionEnding {
            session,
            reason: EndReason::Restarting,
            replaced_by: None,
        }
    );
}

/// 122005: the new MICA starts only once the old one has gone, so the old
/// toolbox has stopped the agent's shells before the new one starts them
#[test]
fn a_restart_request_waits_for_the_old_micas_exit_and_carries_mid_turn() {
    let rig = Rig::new();
    let a = rig.client();
    let (_, old) = rig.start(&a);
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    old.says(prompt());
    old.says(json!({"type":"restart-requested","mid_turn":true}));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.spawned(), 1, "no new MICA before the old one exits");
    assert!(!old.killed());
    old.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    // mid-turn, as the request said, though its last state was the prompt
    let new = rig.fake(1);
    new.says(prompt());
    wait_for("the carry-on", || !new.received().is_empty());
    let lines = lines_of(&new);
    assert_eq!(lines[0]["text"], "Carry on with what you were doing.");
}

#[test]
fn a_restart_request_kills_a_mica_that_outlasts_the_stop_timeout() {
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(100));
    let a = rig.client();
    let (_, old) = rig.start(&a);
    old.says(json!({"type":"restart-requested"}));
    // the fake's kill exits it, by a signal: the restart goes on
    assert!(matches!(
        a.until(|line| matches!(line, Outbound::SessionStarted { .. })),
        Outbound::SessionStarted { .. }
    ));
    assert!(old.killed());
    assert_eq!(rig.spawned(), 2);
}

// `restart-agent` and `stop-agent`: a front end's, for a folder agent session

fn restarting(session: &str) -> Outbound {
    Outbound::AgentRestarting {
        req: Some("r".into()),
        session: session.into(),
        was: AgentWas::Awake,
    }
}

/// `restart-agent` for `session`, as `a`'s request `r`
fn restart_agent(a: &Watcher, session: &str) {
    a.send(json!({"type":"restart-agent","req":"r","session":session}));
}

#[test]
fn restart_agent_starts_the_new_mica_only_once_the_old_one_has_exited() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (session, old) = rig.start(&a);
    assert!(matches!(b.next(), Outbound::SessionStarted { .. }));
    b.attach(&session);
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    a.event();
    b.event();
    // a first start, before MICA's first state, is Starting
    let summary = super::mail::listed(&a, &session);
    assert_eq!(summary["status"], "starting", "{summary}");
    old.says(json!({"type":"title","activity":"working"}));
    a.event();
    b.event();

    restart_agent(&a, &session);
    assert_eq!(a.next(), restarting(&session));
    assert!(old.closed(), "its input closes at once");
    assert_eq!(
        rig.spawned(),
        1,
        "the new MICA waits for the old one's exit"
    );

    // its summary says so, and it takes no line meanwhile
    let summary = super::mail::listed(&a, &session);
    assert_eq!(summary["agent_ending"], "restarting", "{summary}");
    assert_eq!(summary["status"], "restarting", "{summary}");
    a.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"hi"}}));
    assert!(a.error().contains("restarting"));
    a.send(json!({"type":"queue","session":session,"text":"later"}));
    assert!(a.error().contains("restarting"));
    a.send(json!({"type":"pause","session":session}));
    assert!(a.error().contains("restarting"));
    assert_eq!(rig.spawned(), 1);

    // its exit starts the new session, then the old one ends naming it
    old.events.exited(Some(0));
    for client in [&a, &b] {
        let Outbound::SessionStarted {
            session: new,
            summary,
            ..
        } = client.next()
        else {
            panic!("not session-started")
        };
        assert_ne!(new, session);
        // the new session is Restarting till its MICA's first state
        let summary = summary.unwrap();
        assert_eq!(summary["status"], "restarting", "{summary}");
        let going = Outbound::SessionEnding {
            session: session.clone(),
            reason: EndReason::Restarting,
            replaced_by: Some(new.clone()),
        };
        assert_eq!(client.next(), going);
        let gone = Outbound::SessionEnded {
            session: session.clone(),
            reason: EndReason::Restarting,
            code: Some(0),
            replaced_by: Some(new.clone()),
        };
        assert_eq!(client.next(), gone);
        assert!(matches!(
            client.next(),
            Outbound::Attached { session: ref on, .. } if *on == new
        ));
    }
    assert_eq!(rig.fake(1).launch.args.last().unwrap(), STAMP);
}

#[test]
fn restart_agent_at_a_gate_answers_it_for_the_watchers() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    old.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.event();
    restart_agent(&a, &session);
    assert_eq!(a.next(), restarting(&session));
    assert_eq!(
        a.next(),
        Outbound::GateResolved {
            session: session.clone(),
            gate: "approve".into(),
        }
    );
    // the same request again changes nothing
    restart_agent(&a, &session);
    assert_eq!(a.next(), restarting(&session));
    a.quiet();
    assert_eq!(rig.spawned(), 1);
}

#[test]
fn restart_agent_at_the_prompt_goes_the_same_way() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    old.says(prompt());
    a.event();
    restart_agent(&a, &session);
    assert_eq!(a.next(), restarting(&session));
    // the prompt is a gate too: MICA reads the closed input as its answer
    assert_eq!(
        a.next(),
        Outbound::GateResolved {
            session: session.clone(),
            gate: "prompt".into(),
        }
    );
    old.events.exited(Some(0));
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    assert_eq!(rig.spawned(), 2);
}

/// 122248: what the human queued for a busy agent survives his Restart, and goes
/// at the new session's first prompt; his Restart is no cut, so no carry-on
#[test]
fn restart_agent_mid_turn_carries_humans_queued_lines_with_no_carry_on() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    old.says(json!({"type":"conversation-changed","id":"tabs","stamp":STAMP}));
    old.says(json!({"type":"title","activity":"working"}));
    // queued before the restart: once it is coming down, `queue` is refused
    a.send(json!({"type":"queue","session":session,"text":"later"}));
    a.send(json!({"type":"queue","session":session,"text":"and this","append":true}));
    wait_for("the line queued", || {
        super::mail::listed(&a, &session)["queued"]
            .as_array()
            .is_some_and(|queued| queued.len() == 1)
    });
    restart_agent(&a, &session);
    a.until(|line| *line == restarting(&session));
    old.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    let Outbound::SessionStarted { session: new, .. } =
        a.until(|line| matches!(line, Outbound::SessionStarted { .. }))
    else {
        panic!("not session-started")
    };
    // the new session lists it queued before its MICA's first prompt
    let queued = super::mail::listed(&a, &new)["queued"].clone();
    assert_eq!(queued[0]["text"], "later\n\nand this", "{queued}");
    let fresh = rig.fake(1);
    fresh.says(prompt());
    wait_for("the queued line", || !fresh.received().is_empty());
    let lines = lines_of(&fresh);
    assert_eq!(lines[0]["text"], "later\n\nand this");
    assert!(lines[0].get("origin").is_none(), "The human's words: {lines:?}");
    // sent once, and no carry-on after it
    fresh.says(json!({"type":"title","activity":"working"}));
    fresh.says(json!({"type":"title","activity":"idle"}));
    fresh.says(prompt());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(lines_of(&fresh).len(), 1, "{:?}", fresh.received());
}

#[test]
fn restart_agent_kills_a_mica_that_outlasts_the_stop_timeout() {
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(100));
    let a = rig.client();
    let (session, old) = rig.start(&a);
    restart_agent(&a, &session);
    assert_eq!(a.next(), restarting(&session));
    // the fake's kill exits it, by a signal: the restart goes on
    assert!(matches!(a.next(), Outbound::SessionStarted { .. }));
    assert!(old.killed());
    assert_eq!(rig.spawned(), 2);
}

fn stopping(session: &str) -> Outbound {
    Outbound::AgentStopping {
        req: Some("r".into()),
        session: session.into(),
        was: AgentWas::Awake,
    }
}

#[test]
fn stop_agent_on_a_folder_session_is_exiting_till_its_mica_exits() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    old.says(json!({"type":"title","activity":"working"}));
    a.event();
    a.send(json!({"type":"stop-agent","req":"r","session":session}));
    assert_eq!(a.next(), stopping(&session));
    assert!(old.closed(), "its input closes at once");

    // the session stays, Exiting, and takes no line meanwhile
    let summary = super::mail::listed(&a, &session);
    assert_eq!(summary["agent_ending"], "stopped", "{summary}");
    assert_eq!(summary["status"], "exiting", "{summary}");
    a.send(json!({"type":"input","session":session,"payload":{"type":"line","text":"hi"}}));
    assert!(a.error().contains("stopping"));
    a.send(json!({"type":"queue","session":session,"text":"later"}));
    assert!(a.error().contains("stopping"));
    a.send(json!({"type":"pause","session":session}));
    assert!(a.error().contains("stopping"));

    // its exit ends the session: the two events together, no new MICA
    old.events.exited(Some(0));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    assert_eq!(rig.spawned(), 1);
}

#[test]
fn stop_agent_kills_a_mica_that_outlasts_the_stop_timeout() {
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(100));
    let a = rig.client();
    let (session, old) = rig.start(&a);
    a.send(json!({"type":"stop-agent","req":"r","session":session}));
    assert_eq!(a.next(), stopping(&session));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    assert!(matches!(
        a.next(),
        Outbound::SessionEnded { reason: EndReason::Stopped, .. }
    ));
    assert!(old.killed());
    assert_eq!(rig.spawned(), 1);
}

#[test]
fn the_latest_of_stop_agent_and_restart_agent_wins() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    restart_agent(&a, &session);
    assert_eq!(a.next(), restarting(&session));
    a.send(json!({"type":"stop-agent","req":"r","session":session}));
    assert_eq!(a.next(), stopping(&session));
    let summary = super::mail::listed(&a, &session);
    assert_eq!(summary["status"], "exiting", "{summary}");
    old.events.exited(Some(0));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    assert_eq!(rig.spawned(), 1, "no new MICA");
}

#[test]
fn a_stop_while_a_restart_is_coming_down_wins() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    restart_agent(&a, &session);
    assert_eq!(a.next(), restarting(&session));
    a.send(json!({"type":"stop","session":session}));
    assert!(matches!(a.next(), Outbound::Stopped { .. }));
    assert_eq!(a.next(), ending(&session, EndReason::Stopped));
    old.events.exited(Some(0));
    assert_eq!(a.next(), ended(&session, EndReason::Stopped, Some(0)));
    assert_eq!(rig.spawned(), 1, "no new MICA");
}

#[test]
fn a_stop_beats_the_agents_own_restart_request() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, old) = rig.start(&a);
    a.send(json!({"type":"stop-agent","req":"r","session":session}));
    assert_eq!(a.next(), stopping(&session));
    // the old MICA's /restart crossed the stop: its exit still ends it Stopped
    old.says(json!({"type":"restart-requested","mid_turn":false}));
    old.events.exited(Some(0));
    let end = a.until(|line| matches!(line, Outbound::SessionEnded { .. }));
    assert!(
        matches!(end, Outbound::SessionEnded { reason: EndReason::Stopped, .. }),
        "{end:?}"
    );
    assert_eq!(rig.spawned(), 1, "no new MICA");
}

#[test]
fn restart_and_stop_agent_refuse_an_unknown_session() {
    let rig = Rig::new();
    let a = rig.client();
    for request in ["restart-agent", "stop-agent"] {
        a.send(json!({"type":request,"session":"s9"}));
        assert_eq!(a.error(), "no session s9");
    }
}
