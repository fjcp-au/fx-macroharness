//! Pausing through the hub: a terminal's paused label, and an agent session
//! paused by the harness's own blank Enters, from clients attached or not.

use super::mail::listed;
use super::*;

fn blank() -> String {
    json!({"type":"line","text":""}).to_string()
}

fn idle() -> Value {
    json!({"type":"title","activity":"idle"})
}

/// an agent session `a` started, idle at its prompt, and a client `c`
/// watching nothing
fn at_prompt(rig: &Rig) -> (Watcher, Watcher, String, Fake) {
    let (a, c) = (rig.client(), rig.client());
    let (session, mica) = rig.start(&a);
    mica.says(idle());
    mica.says(prompt());
    a.event();
    a.event();
    c.next(); // session-started
    (a, c, session, mica)
}

/// `client` asks for the pause and is told it has begun
fn pause(client: &Watcher, session: &str) {
    client.send(json!({"type":"pause","req":"p","session":session}));
    assert_eq!(
        client.next(),
        Outbound::Pausing {
            req: Some("p".into()),
            session: session.into()
        }
    );
}

/// MICA answers a blank Enter: a title, and its prompt again
fn answers(mica: &Fake, a: &Watcher, activity: &str) {
    mica.says(json!({"type":"title","activity":activity}));
    mica.says(prompt());
    assert_eq!(a.event()["type"], "title");
    assert_eq!(a.event()["type"], "prompt");
}

fn refused(client: &Watcher, session: &str) -> String {
    client.send(json!({"type":"pause","session":session}));
    client.error()
}

#[test]
fn any_client_labels_a_terminal_paused_and_every_client_is_told() {
    let rig = Rig::new();
    let (a, c) = (rig.client(), rig.client());
    let (session, _fake) = start_terminal(&rig, &a, Value::Null);
    a.event(); // size
    c.next(); // session-started

    // c watches nothing, and labels it all the same
    c.send(json!({"type":"label","req":"l","session":session,"paused":true}));
    assert_eq!(
        c.next(),
        Outbound::Labelled {
            req: Some("l".into()),
            session: session.clone(),
            paused: true
        }
    );
    for client in [&a, &c] {
        let Outbound::SessionUpdated { summary, .. } = client.next_updated() else {
            unreachable!()
        };
        assert_eq!(summary["paused"], true);
    }

    // typing ends it
    let keys = json!({"type":"input","data":b64(b"l")});
    a.send(json!({"type":"input","session":session,"payload":keys}));
    let Outbound::SessionUpdated { summary, .. } = c.next_updated() else {
        unreachable!()
    };
    assert_eq!(summary["paused"], false);
}

#[test]
fn a_label_is_refused_for_an_agent_or_no_session() {
    let rig = Rig::new();
    let (a, c, session, _mica) = at_prompt(&rig);
    c.send(json!({"type":"label","session":session,"paused":true}));
    assert_eq!(
        c.error(),
        "only a terminal session has a paused label (this one is agent)"
    );
    a.send(json!({"type":"label","session":"s99","paused":false}));
    assert!(a.error().contains("no session s99"));
}

#[test]
fn a_pause_sends_blank_enters_until_mica_is_away() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    pause(&c, &session);
    assert!(matches!(a.next(), Outbound::GateResolved { .. }));
    assert_eq!(mica.received(), [blank()]);
    assert_eq!(listed(&c, &session)["pausing"], true);

    // one per returned prompt
    answers(&mica, &a, "idle");
    assert!(matches!(a.next(), Outbound::GateResolved { .. }));
    assert_eq!(mica.received(), [blank(), blank()]);
    answers(&mica, &a, "idle");
    a.next();
    assert_eq!(mica.received(), [blank(), blank(), blank()]);

    // MICA is away: no more
    answers(&mica, &a, "away");
    a.quiet();
    assert_eq!(mica.received().len(), 3);
    let summary = listed(&c, &session);
    assert_eq!(summary["state"], "paused");
    assert_eq!(summary["status"], "asleep");
    assert!(summary.get("pausing").is_none());
}

#[test]
fn a_pause_stops_at_away_and_at_most_three_blanks() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    pause(&c, &session);
    a.next();
    // away early (MICA counted Enters of the human's own before it)
    answers(&mica, &a, "away");
    a.quiet();
    assert_eq!(mica.received(), [blank()]);

    // a MICA that never says away still gets three at most
    let (a, c, session, mica) = at_prompt(&rig);
    pause(&c, &session);
    a.next();
    for _ in 0..2 {
        answers(&mica, &a, "idle");
        a.next();
    }
    answers(&mica, &a, "idle");
    a.quiet();
    assert_eq!(mica.received(), [blank(), blank(), blank()]);
}

#[test]
fn a_resent_turn_stops_the_pause_at_once() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    pause(&c, &session);
    a.next();
    // the last turn had failed: the blank Enter resends it
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(json!({"type":"dots"}));
    a.event();
    a.event();
    answers(&mica, &a, "idle");
    a.quiet();
    assert_eq!(
        mica.received(),
        [blank()],
        "no blank after the retried turn"
    );
    assert!(listed(&c, &session).get("pausing").is_none());
}

#[test]
fn a_replay_mid_pause_leaves_it_going() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    pause(&c, &session);
    a.next();
    for line in [
        json!({"type":"history-begin","reason":"start"}),
        json!({"type":"history-done","omitted":0}),
    ] {
        mica.says(line);
        a.event();
    }
    answers(&mica, &a, "idle");
    a.next();
    assert_eq!(mica.received(), [blank(), blank()]);
}

#[test]
fn a_watchers_own_input_or_queued_line_stops_the_pause() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    pause(&c, &session);
    a.next();
    // a watcher's ⌃C
    a.send(json!({"type":"input","session":session,"payload":"interrupt"}));
    a.quiet();
    answers(&mica, &a, "idle");
    a.quiet();
    assert_eq!(mica.received(), [blank(), "interrupt".to_owned()]);

    // a line queued mid-pause goes at the next prompt instead of a blank
    pause(&c, &session);
    a.next();
    a.send(json!({"type":"queue","session":session,"text":"hi"}));
    assert!(matches!(a.next(), Outbound::Queued { .. }));
    answers(&mica, &a, "idle");
    a.next();
    let sent = mica.received();
    assert_eq!(
        sent[sent.len() - 2..],
        [blank(), json!({"type":"line","text":"hi"}).to_string()]
    );
    a.quiet();
    assert!(listed(&c, &session).get("pausing").is_none());
}

#[test]
fn a_pause_is_refused_unless_the_agent_is_idle_at_its_prompt() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    // starting up: nothing known yet
    assert_eq!(
        refused(&a, &session),
        "it isn't idle at its prompt (it is starting)"
    );
    mica.says(json!({"type":"title","activity":"working"}));
    a.event();
    assert_eq!(
        refused(&a, &session),
        "it isn't idle at its prompt (it is working)"
    );
    a.send(json!({"type":"queue","session":session,"text":"later"}));
    a.next();
    assert_eq!(refused(&a, &session), "it has lines queued");

    let (a, c, session, mica) = at_prompt(&rig);
    pause(&c, &session);
    a.next();
    assert_eq!(refused(&c, &session), "it is going to sleep already");
    answers(&mica, &a, "away");
    a.quiet();
    assert_eq!(refused(&c, &session), "it is asleep already");

    let (session, _fake) = start_terminal(&rig, &a, Value::Null);
    a.event(); // size
    assert!(refused(&a, &session).starts_with("only an agent session pauses"));
    assert!(refused(&a, "s99").contains("no session s99"));
}

#[test]
fn a_pause_is_refused_for_an_agent_that_stays_awake() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    mica.says(json!({"type":"meta-changed","stay_awake":true}));
    a.settle();
    let before = mica.received().len();
    assert_eq!(refused(&c, &session), "it stays awake");
    // no blank Enter goes
    assert_eq!(mica.received().len(), before);
    // allowed to sleep again: the pause is taken
    mica.says(json!({"type":"meta-changed","stay_awake":false}));
    a.settle();
    pause(&c, &session);
}

#[test]
fn can_stay_awake_is_set_for_a_mica_whose_hello_names_it() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    assert_eq!(listed(&c, &session).get("can_stay_awake"), None);
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":["unpause"]}));
    a.settle();
    assert_eq!(listed(&c, &session).get("can_stay_awake"), None);
    mica.says(
        json!({"type":"hello","protocol":2,"version":"t","features":["unpause","stay-awake"]}),
    );
    a.settle();
    assert_eq!(listed(&c, &session)["can_stay_awake"], true);
}

#[test]
fn an_agent_attached_to_a_file_stays_awake_as_any_agent() {
    let rig = super::files::files_rig(Duration::ZERO, Duration::ZERO);
    let a = rig.client();
    let (session, mica) = super::files::attached_agent(&rig, &a);
    let c = rig.client();
    mica.says(
        json!({"type":"hello","protocol":2,"version":"t","features":["unpause","stay-awake"]}),
    );
    mica.says(json!({"type":"meta-changed","stay_awake":true}));
    a.settle();
    // on the agent's own row, never nested under a view
    assert_eq!(listed(&c, &session)["can_stay_awake"], true);
    c.settle();
    assert_eq!(refused(&c, &session), "it stays awake");
}

fn unpause(client: &Watcher, session: &str) -> Outbound {
    client.send(json!({"type":"unpause","req":"u","session":session}));
    client.next()
}

fn unpaused(session: &str) -> Outbound {
    Outbound::Unpaused {
        req: Some("u".into()),
        session: session.into(),
    }
}

#[test]
fn unpause_wakes_an_agent_paused_at_its_prompt_whose_mica_offers_it() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    let Outbound::Error { message, .. } = unpause(&c, &session) else {
        panic!("refused")
    };
    assert!(message.starts_with("it isn't asleep"), "{message}");

    // paused, by a MICA too old to take it
    answers(&mica, &a, "away");
    assert_eq!(listed(&c, &session)["state"], "paused");
    assert_eq!(listed(&c, &session).get("can_unpause"), None);
    assert_eq!(
        unpause(&c, &session),
        Outbound::Error {
            req: Some("u".into()),
            session: Some(session.clone()),
            message: "this agent's MICA is too old to wake; send it a message or restart it"
                .into(),
            reason: None,
            file_agent: None,
        }
    );
    // nor does an attached client's `input` get one through to it
    a.settle();
    let before = mica.received().len();
    a.send(json!({"type":"input","req":"i","session":session,"payload":{"type":"unpause"}}));
    let Outbound::Error { message, .. } = a.next() else {
        panic!("refused")
    };
    assert!(message.contains("too old to wake"), "{message}");
    assert_eq!(mica.received().len(), before);

    // one that offers it: the unpause goes to MICA at its prompt
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":["unpause"]}));
    a.settle();
    assert_eq!(listed(&c, &session)["can_unpause"], true);
    let before = mica.received().len();
    assert_eq!(unpause(&c, &session), unpaused(&session));
    let sent = mica.received();
    assert_eq!(sent.len(), before + 1);
    assert!(sent[before].contains("unpause"), "{}", sent[before]);

    // a terminal has no unpause, and a gone session none either
    a.settle();
    let (terminal, _fake) = start_terminal(&rig, &a, Value::Null);
    a.event(); // size
    let Outbound::Error { message, .. } = unpause(&a, &terminal) else {
        panic!("refused")
    };
    assert!(message.starts_with("only an agent session unpauses"));
    let Outbound::Error { message, .. } = unpause(&a, "s99") else {
        panic!("refused")
    };
    assert!(message.contains("no session s99"));
}

#[test]
fn unpause_stops_a_pause_still_going() {
    let rig = Rig::new();
    let (a, c, session, mica) = at_prompt(&rig);
    pause(&c, &session);
    a.next();
    assert_eq!(mica.received(), [blank()]);
    assert_eq!(unpause(&c, &session), unpaused(&session));
    assert!(listed(&c, &session).get("pausing").is_none());
    // MICA's next prompt gets no more blank Enters
    answers(&mica, &a, "idle");
    a.quiet();
    assert_eq!(mica.received(), [blank()]);
}
