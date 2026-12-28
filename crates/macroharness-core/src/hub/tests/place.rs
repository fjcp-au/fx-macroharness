//! Where the human is: a place goes only to a MICA whose `hello` names `place`,
//! from that `hello` on; a report already over an hour old is refused; a
//! device is offered to the local client once per source setting.

use super::viewer::sent_up;
use super::*;
use std::time::{Duration, SystemTime};

use macroharness_wire::workers::stamp;

/// a report from the device `d1`, its fix taken `ago`
fn report(ago: Duration) -> Value {
    json!({"type":"place","req":"p","device":"d1","device_name":"iPhone","place":{
        "lat":10.5,"lon":20.5,"accuracy_m":20,"locality":"Springfield",
        "time_zone":"Europe/London","at":stamp(SystemTime::now() - ago),"source":"iphone"
    }})
}

/// the place lines `mica` was sent
fn places(mica: &Fake) -> usize {
    sent_up(mica)
        .iter()
        .filter(|line| line["type"] == "place")
        .count()
}

/// everything `client` has been sent so far, up to a ping's pong
fn drain(client: &Watcher) -> Vec<Outbound> {
    client.send(json!({"type":"ping","req":"drain"}));
    std::iter::from_fn(|| match client.next() {
        Outbound::Pong { .. } => None,
        line => Some(line),
    })
    .collect()
}

/// the local client makes `d1` the source
fn set_source(local: &Watcher) {
    local.send(json!({"type":"place-source","req":"s","device":"d1"}));
    assert!(matches!(local.next(), Outbound::PlaceSource { .. }));
}

/// `phone` reports a fresh place, and it is taken
fn share(phone: &Watcher) {
    phone.send(report(Duration::ZERO));
    let set = drain(phone)
        .into_iter()
        .any(|line| matches!(line, Outbound::PlaceSet { .. }));
    assert!(set, "the place wasn't set");
}

#[test]
fn a_mica_whose_hello_does_not_name_place_is_never_sent_one() {
    let rig = Rig::new();
    let local = rig.client();
    let phone = rig.remote();
    set_source(&local);
    share(&phone);
    drain(&local);
    let (_old, older) = rig.start(&local);
    let (_new, newer) = rig.start(&local);
    // nothing before the hello, held or not
    drain(&local);
    assert_eq!((places(&older), places(&newer)), (0, 0));

    older.says(json!({"type":"hello","protocol":2,"version":"3.30.0","features":["unpause"]}));
    newer.says(json!({"type":"hello","protocol":2,"version":"3.31.0","features":["place"]}));
    drain(&local);
    assert_eq!((places(&older), places(&newer)), (0, 1));

    // a change goes to the one that offered only
    share(&phone);
    drain(&local);
    assert_eq!((places(&older), places(&newer)), (0, 2));
}

#[test]
fn an_agent_attached_to_a_file_is_given_the_place_as_any_agent() {
    let rig = super::files::files_rig(Duration::ZERO, Duration::ZERO);
    let local = rig.client();
    let phone = rig.remote();
    set_source(&local);
    share(&phone);
    drain(&local);
    let (_session, mica) = super::files::attached_agent(&rig, &local);
    mica.says(json!({"type":"hello","protocol":2,"version":"3.31.0","features":["place"]}));
    drain(&local);
    assert_eq!(places(&mica), 1);
    share(&phone);
    drain(&local);
    assert_eq!(places(&mica), 2);
}

/// how many `place-offered` lines `client` has been sent since the last drain
fn offers(client: &Watcher) -> usize {
    drain(client)
        .into_iter()
        .filter(|line| matches!(line, Outbound::PlaceOffered { .. }))
        .count()
}

#[test]
fn a_device_is_offered_once_until_the_source_is_next_set() {
    let rig = Rig::new();
    let local = rig.client();
    let phone = rig.remote();
    let refused = |phone: &Watcher| {
        phone.send(report(Duration::ZERO));
        drain(phone).into_iter().any(|line| {
            matches!(line, Outbound::Error { message, .. } if message.contains("no place source"))
        })
    };
    assert!(refused(&phone));
    assert!(refused(&phone));
    assert_eq!(offers(&local), 1, "offered once, not per report");
    // the source set and cleared: offered again
    for device in [json!("d2"), Value::Null] {
        local.send(json!({"type":"place-source","req":"s","device":device}));
    }
    drain(&local);
    assert!(refused(&phone));
    assert_eq!(offers(&local), 1, "offered again after the source changed");
}

#[test]
fn a_report_already_over_an_hour_old_is_refused_and_not_passed_on() {
    let rig = Rig::new();
    let local = rig.client();
    let phone = rig.remote();
    set_source(&local);
    let (_session, mica) = rig.start(&local);
    mica.says(json!({"type":"hello","protocol":2,"version":"3.31.0","features":["place"]}));
    phone.send(report(Duration::from_secs(2 * 60 * 60)));
    let refused = drain(&phone).into_iter().any(|line| {
        matches!(line, Outbound::Error { message, .. } if message.contains("over an hour old"))
    });
    assert!(refused, "the stale report wasn't refused");
    drain(&local);
    assert_eq!(places(&mica), 0);
}

/// whether `client` was sent an error that says `words`
fn errored(client: &Watcher, words: &str) -> bool {
    drain(client).into_iter().any(|line| match line {
        Outbound::Error { message, .. } => message.contains(words),
        _ => false,
    })
}

#[test]
fn a_place_from_the_local_client_or_a_device_that_is_not_the_source_is_refused() {
    let rig = Rig::new();
    let local = rig.client();
    let phone = rig.remote();
    local.send(report(Duration::ZERO));
    assert!(errored(&local, "remote device"));

    local.send(json!({"type":"place-source","req":"s","device":"d9"}));
    drain(&local);
    // refused again and again, recorded once
    phone.send(report(Duration::ZERO));
    assert!(errored(&phone, "isn't the place source"));
    phone.send(report(Duration::ZERO));
    assert!(errored(&phone, "isn't the place source"));
}

#[test]
fn a_report_that_is_no_place_is_refused() {
    let rig = Rig::new();
    let local = rig.client();
    let phone = rig.remote();
    set_source(&local);
    let mut bad = report(Duration::ZERO);
    bad["place"]["lat"] = json!(999.0);
    phone.send(bad);
    assert!(errored(&phone, "not a place"));
}

#[test]
fn a_report_with_no_place_withdraws_it_and_so_does_a_new_source() {
    let rig = Rig::new();
    let local = rig.client();
    let phone = rig.remote();
    set_source(&local);
    let (_session, mica) = rig.start(&local);
    mica.says(json!({"type":"hello","protocol":2,"version":"3.31.0","features":["place"]}));
    share(&phone);
    drain(&local);
    assert_eq!(places(&mica), 1);

    // the device reports none: withdrawn, and the answer is `place-set`
    phone.send(json!({"type":"place","req":"p","device":"d1"}));
    let set = drain(&phone)
        .into_iter()
        .any(|line| matches!(line, Outbound::PlaceSet { .. }));
    assert!(set);
    // withdrawing with none held is nothing
    phone.send(json!({"type":"place","req":"p","device":"d1"}));
    drain(&phone);

    // a held place goes when the source changes
    share(&phone);
    local.send(json!({"type":"place-source","req":"s","device":"d2"}));
    drain(&local);
    phone.send(report(Duration::ZERO));
    assert!(errored(&phone, "isn't the place source"));
}

#[test]
fn the_audit_log_records_a_place_shared_changed_and_withdrawn_never_the_place() {
    let dir = tempfile::tempdir().unwrap();
    let audit = dir.path().to_owned();
    let rig = Rig::with(move |settings| settings.audit_dir = Some(audit));
    let local = rig.client();
    let phone = rig.remote();
    set_source(&local);
    share(&phone);
    let mut moved = report(Duration::ZERO);
    moved["place"]["lat"] = json!(-33.87);
    moved["place"]["lon"] = json!(151.21);
    moved["place"]["locality"] = json!("Sydney");
    phone.send(moved);
    drain(&phone);
    phone.send(json!({"type":"place","req":"p","device":"d1"}));
    drain(&phone);
    rig.shutdown();

    let all = super::audit::entries(dir.path());
    let events: Vec<String> = super::audit::of_kind(&all, "place")
        .iter()
        .map(|entry| entry["event"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(events, ["shared", "changed", "withdrawn"], "{all:?}");
    assert!(!format!("{all:?}").contains("Sydney"), "never the place");
}
