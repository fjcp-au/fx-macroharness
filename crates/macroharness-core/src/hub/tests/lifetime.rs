//! A hub's own end when it has nothing to serve (`Settings::idle_exit`).

use super::*;
use crate::hub::lifetime::serving;

const IDLE: Duration = Duration::from_millis(300);

impl Rig {
    fn finished(&self) -> bool {
        self.hub.as_ref().unwrap().is_finished()
    }

    fn exits(&self) {
        wait_for("the hub's exit", || self.finished());
    }
}

#[test]
fn a_hub_with_nothing_to_serve_exits_after_the_idle_time() {
    let started = Instant::now();
    let rig = Rig::with(|settings| settings.idle_exit = Some(IDLE));
    rig.exits();
    assert!(started.elapsed() >= IDLE);
}

#[test]
fn a_hub_with_no_idle_exit_never_ends_by_itself() {
    let rig = Rig::new();
    thread::sleep(IDLE * 2);
    assert!(!rig.finished());
}

#[test]
fn a_connected_client_holds_it_up_and_its_leaving_starts_the_time() {
    let rig = Rig::with(|settings| settings.idle_exit = Some(IDLE));
    let client = rig.client();
    thread::sleep(IDLE * 2);
    assert!(!rig.finished(), "a client is connected");
    let left = Instant::now();
    client.0.input.close();
    rig.exits();
    assert!(left.elapsed() >= IDLE);
}

#[test]
fn a_lost_client_holds_it_up_for_its_grace() {
    let grace = Duration::from_millis(600);
    let rig = Rig::with(|settings| {
        settings.idle_exit = Some(IDLE);
        settings.grace = grace;
    });
    let client = rig.client();
    let lost = Instant::now();
    client.0.input.lose();
    thread::sleep(IDLE + IDLE / 2);
    assert!(
        lost.elapsed() < grace,
        "the check ran too late to mean anything"
    );
    assert!(!rig.finished(), "the client is lost within its grace");
    rig.exits();
    assert!(lost.elapsed() >= grace + IDLE);
}

#[test]
fn an_agent_mid_turn_and_a_terminal_with_a_command_running_are_to_serve() {
    for (state, served) in [
        ("working", true),
        ("idle", false),
        ("waiting", false),
        ("approval", false),
        ("paused", false),
    ] {
        assert_eq!(
            serving("agent", Some(&json!({ "state": state }))),
            served,
            "{state}"
        );
    }
    assert!(!serving("agent", Some(&json!({}))), "no state yet");
    assert!(!serving("agent", None));

    assert!(serving("terminal", Some(&json!({"running": true}))));
    assert!(!serving("terminal", Some(&json!({"running": false}))));
    assert!(!serving("terminal", Some(&json!({}))));
    // a viewer, an editor, the mover and the audit trail are never to serve
    for kind in ["viewer", "editor", "mover", "audit"] {
        assert!(
            !serving(kind, Some(&json!({"state":"working","running":true}))),
            "{kind}"
        );
    }
}
