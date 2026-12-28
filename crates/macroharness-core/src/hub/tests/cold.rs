//! `prepare-cold` through the hub (133819): a client asks, the agents whose MICA
//! offers it are asked to compact, a few at a time, with the installed build's
//! prefix hashes; the clients are told how far it is and the asker is answered
//! with the counts, at the end or when the wait is over. An agent's own
//! `prepare-cold` is not acted on.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// `--prompt-hashes` as the tests see it: fixed hashes, each call counted, or
/// a failure when MICA's program is named for one
#[derive(Clone, Default)]
pub(super) struct FakeHashes(pub Arc<AtomicUsize>);

impl crate::hub::schedules::ToolboxRun for FakeHashes {
    fn run(&mut self, toolbox: &str, _args: &[String]) -> Result<String, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        if toolbox.ends_with("-broken") {
            return Err("no such program".into());
        }
        Ok("system: s-new\ntools: t-new\n".into())
    }
}

/// agents started, each saying `hello` with `prepare-cold` or without
fn agents(rig: &Rig, client: &Watcher, offers: &[bool]) -> Vec<Fake> {
    let micas = offers
        .iter()
        .map(|&offers| {
            let (_session, mica) = rig.start(client);
            let features: Vec<&str> = if offers { vec!["prepare-cold"] } else { vec![] };
            mica.says(json!({"type":"hello","protocol":2,"version":"t","features":features}));
            // the lines it caused are read before the next agent starts
            settle(client);
            mica
        })
        .collect();
    settle(client);
    micas
}

/// everything the hub has for `client` so far, read and dropped
fn settle(client: &Watcher) {
    client.send(json!({"type":"ping","req":"settle"}));
    while client.line()
        != (Outbound::Pong {
            req: Some("settle".into()),
        })
    {}
}

/// the `prepare-cold` lines MICA was sent
fn asked(mica: &Fake) -> Vec<Value> {
    mica.received()
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["type"] == "prepare-cold")
        .collect()
}

fn result(mica: &Fake, state: &str, reason: &str) {
    let mut line = json!({"type":"prepare-cold-result","state":state});
    if !reason.is_empty() {
        line["reason"] = json!(reason);
    }
    mica.says(line);
}

fn progress(done: u32, total: u32) -> Outbound {
    Outbound::PrepareColdProgress { done, total }
}

#[test]
fn the_agents_are_asked_two_at_a_time_and_the_next_as_one_answers() {
    let rig = Rig::with(|settings| settings.cold_at_once = 2);
    let a = rig.client();
    let micas = agents(&rig, &a, &[true, true, true]);

    a.send(json!({"type":"prepare-cold"}));
    assert_eq!(a.next(), progress(0, 3));
    let now: Vec<usize> = (0..3).filter(|&at| !asked(&micas[at]).is_empty()).collect();
    assert_eq!(now.len(), 2, "two at once, not three");
    let hashes = json!({"type":"prepare-cold","hashes":{"system":"s-new","tools":"t-new"}});
    assert_eq!(asked(&micas[now[0]]), [hashes.clone()]);
    let last = (0..3).find(|at| !now.contains(at)).unwrap();

    // compacting keeps its slot: the third waits
    result(&micas[now[0]], "compacting", "");
    a.quiet();
    assert!(asked(&micas[last]).is_empty());
    // a skip frees one: the third is asked, and the clients are told
    result(&micas[now[1]], "skipped", "same-prefix");
    assert_eq!(a.next(), progress(1, 3));
    assert_eq!(asked(&micas[last]), [hashes]);
    // the answers, in the agents' lines' place: no client sees one
    result(&micas[now[0]], "compacted", "");
    assert_eq!(a.next(), progress(2, 3));
    result(&micas[last], "compacted", "");
    assert_eq!(
        a.next(),
        Outbound::PrepareColdAnswer {
            compacted: 2,
            skipped: [("same-prefix".to_owned(), 1)].into(),
            failed: 0,
            going: 0,
            not_asked: 0,
        }
    );
    a.quiet();
}

#[test]
fn eight_agents_compact_at_once_unless_the_settings_say_otherwise() {
    assert_eq!(Settings::new("/").cold_at_once, 8);
    assert_eq!(Settings::new("/").cold_wait, Duration::from_secs(300));
}

#[test]
fn the_wait_ends_with_an_answer_that_counts_the_agents_still_going() {
    let rig = Rig::with(|settings| settings.cold_wait = Duration::from_millis(300));
    let (a, b) = (rig.client(), rig.client());
    let micas = agents(&rig, &a, &[true, false, true, true]);
    settle(&b);

    a.send(json!({"type":"prepare-cold"}));
    assert_eq!(a.next(), progress(0, 3));
    let asked_now: Vec<&Fake> = micas
        .iter()
        .filter(|mica| !asked(mica).is_empty())
        .collect();
    assert_eq!(asked_now.len(), 3);
    result(asked_now[0], "compacting", "");
    result(asked_now[1], "failed", "");
    assert_eq!(a.next(), progress(1, 3));
    result(asked_now[2], "compacting", "");
    assert_eq!(
        a.next(),
        Outbound::PrepareColdAnswer {
            compacted: 0,
            skipped: BTreeMap::new(),
            failed: 1,
            going: 2,
            not_asked: 1,
        }
    );
    // only the asker is answered
    b.send(json!({"type":"ping","req":"end"}));
    loop {
        match b.line() {
            Outbound::Pong { .. } => break,
            Outbound::PrepareColdAnswer { .. } => panic!("an answer for another client"),
            _ => {}
        }
    }
}

#[test]
fn a_request_while_one_goes_joins_it_and_both_clients_are_answered() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let micas = agents(&rig, &a, &[true]);
    settle(&b);

    a.send(json!({"type":"prepare-cold"}));
    assert_eq!(a.next(), progress(0, 1));
    assert_eq!(b.next(), progress(0, 1));
    b.send(json!({"type":"prepare-cold"}));
    assert_eq!(b.next(), progress(0, 1));
    // one run: MICA was asked once
    assert_eq!(asked(&micas[0]).len(), 1);
    result(&micas[0], "compacted", "");
    let answer = Outbound::PrepareColdAnswer {
        compacted: 1,
        skipped: BTreeMap::new(),
        failed: 0,
        going: 0,
        not_asked: 0,
    };
    assert_eq!(a.next(), answer);
    assert_eq!(b.next(), answer);
}

#[test]
fn a_prepare_cold_carrying_a_req_is_accepted_and_answered() {
    // scki sends `{"type":"prepare-cold","req":"r1"}`
    let rig = Rig::new();
    let a = rig.client();
    let micas = agents(&rig, &a, &[true]);

    a.send(json!({"type":"prepare-cold","req":"r1"}));
    assert_eq!(a.next(), progress(0, 1));
    assert_eq!(asked(&micas[0]).len(), 1);
    result(&micas[0], "compacted", "");
    assert_eq!(
        a.next(),
        Outbound::PrepareColdAnswer {
            compacted: 1,
            skipped: BTreeMap::new(),
            failed: 0,
            going: 0,
            not_asked: 0,
        }
    );
}

#[test]
fn a_prepare_cold_on_an_agents_line_is_not_acted_on() {
    let rig = Rig::new();
    let a = rig.client();
    let micas = agents(&rig, &a, &[true, true]);

    micas[0].says(json!({"type":"prepare-cold"}));
    settle(&a);
    assert!(asked(&micas[0]).is_empty());
    assert!(asked(&micas[1]).is_empty());
}

#[test]
fn an_agent_that_ends_while_compacting_has_failed() {
    let rig = Rig::with(|settings| settings.stop_timeout = Duration::from_millis(50));
    let a = rig.client();
    let micas = agents(&rig, &a, &[true]);
    a.send(json!({"type":"prepare-cold"}));
    assert_eq!(a.next(), progress(0, 1));
    result(&micas[0], "compacting", "");
    micas[0].events.exited(Some(1));
    loop {
        match a.next() {
            Outbound::PrepareColdAnswer { failed, going, .. } => {
                assert_eq!((failed, going), (1, 0));
                break;
            }
            _ => {}
        }
    }
}

#[test]
fn hashes_the_harness_cannot_read_are_a_failed_answer_and_no_agent_is_asked() {
    // 092008: a bare error left the asking client waiting for an answer that never came
    let rig = Rig::with(|settings| settings.mica = "fake-mica-broken".into());
    let a = rig.client();
    let micas = agents(&rig, &a, &[true, false]);

    a.send(json!({"type":"prepare-cold","req":"r1"}));
    assert_eq!(
        a.next(),
        Outbound::PrepareColdAnswer {
            compacted: 0,
            skipped: BTreeMap::new(),
            failed: 1,
            going: 0,
            not_asked: 2,
        }
    );
    assert!(asked(&micas[0]).is_empty());
}
