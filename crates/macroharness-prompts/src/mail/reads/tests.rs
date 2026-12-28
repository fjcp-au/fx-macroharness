use std::time::{Duration, Instant};

use serde_json::json;

use super::super::{Fate, Inbox, Key, Mail, Message, Stage, Target, Timing, Why};
use super::*;

const NAVI: &str = "20261116005438-navi-maha.md";
const MACS1: &str = "20261116005500-macs-maha.md";

/// mail posted to `s1`, each id seen a second ago (before any test's `t0`)
fn waiting(ids: &[&str]) -> Mail {
    let seen = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    let key = Key {
        microspace: "ms".into(),
        target: Target::New,
    };
    let mut mail = Mail::default();
    mail.stages.insert(key.clone(), Stage::Posted("s1".into()));
    mail.inboxes = vec![Inbox {
        path: "/m/maha".into(),
        address: Some("maha".into()),
        recipient: None,
        nominated: false,
        messages: ids
            .iter()
            .map(|id| Message {
                id: (*id).into(),
                ..Message::default()
            })
            .collect(),
    }];
    mail.messages
        .insert(key, ids.iter().map(|&id| id.to_owned()).collect());
    for id in ids {
        mail.first_seen.insert((*id).into(), seen);
    }
    mail
}

fn timing() -> Timing {
    Timing {
        settle: Duration::ZERO,
        backoff: vec![Duration::from_secs(60), Duration::from_secs(300)],
        repeat: Duration::ZERO,
        ..Timing::default()
    }
}

fn handled(mail: &Mail) -> Vec<&str> {
    mail.nudges
        .get("s1")
        .map(|nudge| nudge.handled.iter().map(String::as_str).collect())
        .unwrap_or_default()
}

#[test]
fn a_message_path_is_matched_by_its_tail() {
    let id = "20261116005438-navi-maha";
    for path in [
        "$/.microspace/mail/inbox/20261116005438-navi-maha.md",
        ".microspace/mail/inbox/20261116005438-navi-maha.md",
        "/home/user/x/.microspace/mail/inbox/20261116005438-navi-maha.md",
        "mail/archive/20261116005438-navi-maha.md",
    ] {
        assert_eq!(message_path(path), Some(id), "{path}");
    }
    for path in [
        ".microspace/mail/inbox/",
        ".microspace/mail/inbox",
        ".microspace/mail/inbox/.md",
        ".microspace/mail/outbox/20261116005438-navi-maha.md",
        "docs/inbox/20261116005438-navi-maha.md",
        "inbox/20261116005438-navi-maha.md",
        "20261116005438-navi-maha.md",
    ] {
        assert_eq!(message_path(path), None, "{path}");
    }
}

#[test]
fn a_read_counts_only_when_its_result_is_ok() {
    let mut mail = waiting(&[NAVI, MACS1]);
    let args = json!({"id": "20261116005438-navi-maha"});
    mail.call_began("s1", "c1", "mcp__mica__mail-read", &args);
    // nothing counts at the banner
    assert!(handled(&mail).is_empty());
    assert_eq!(mail.call_ended("s1", "c1", true).unwrap().route, Route::Tool);
    assert_eq!(handled(&mail), [NAVI]);
    assert!(mail.pending.is_empty());
    // a result for no pending read is nothing
    assert_eq!(mail.call_ended("s1", "c1", true), None);
}

#[test]
fn a_failed_read_counts_nothing() {
    let mut mail = waiting(&[NAVI]);
    mail.call_began("s1", "c1", "mail-reply", &json!({"message": NAVI}));
    assert!(mail.call_ended("s1", "c1", false).is_some());
    assert!(handled(&mail).is_empty());
}

#[test]
fn each_route_names_the_sessions_own_mail() {
    let mut mail = waiting(&[NAVI, MACS1]);
    let inbox_file = format!("$/.microspace/mail/inbox/{NAVI}");
    let read_cmd = format!("fx-macromail read -m {MACS1}");
    let calls = [
        ("mail-read", json!({"new": true}), 2, Route::Tool),
        ("read-file", json!({"path": inbox_file}), 1, Route::ReadFile),
        ("read-file", json!({"path": ".microspace/mail/inbox/"}), 0, Route::ReadFile),
        ("run-shell", json!({"command": read_cmd}), 1, Route::Command),
        ("run-shell", json!({"command": "ls .microspace/mail/inbox"}), 0, Route::Command),
        ("mail-archive", json!({"ids": [NAVI]}), 0, Route::Tool),
    ];
    for (n, (tool, args, count, route)) in calls.into_iter().enumerate() {
        let call = format!("c{n}");
        mail.call_began("s1", &call, tool, &args);
        let read = mail.pending.get("s1").and_then(|pending| pending.get(&call));
        assert_eq!(read.map_or(0, |read| read.ids.len()), count, "{tool} {args}");
        if let Some(read) = read {
            assert_eq!(read.route, route);
        }
        mail.call_ended("s1", &call, true);
    }
    // another session reads nothing of s1's
    mail.call_began("s2", "x", "mail-read", &json!({"new": true}));
    assert!(!mail.pending.contains_key("s2"));
}

#[test]
fn a_session_that_ends_drops_its_reads() {
    let mut mail = waiting(&[NAVI]);
    mail.call_began("s1", "c1", "mail-read", &json!({"id": NAVI}));
    mail.calls_dropped("s1");
    assert_eq!(mail.call_ended("s1", "c1", true), None);
    assert!(handled(&mail).is_empty());
}

#[test]
fn the_outcome_says_how_each_id_was_read() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI, MACS1]);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    let path = format!(".microspace/mail/inbox/{NAVI}");
    mail.call_began("s1", "c1", "read-file", &json!({"path": path}));
    mail.call_ended("s1", "c1", true);
    // MACS1 is archived unread
    mail.messages.values_mut().for_each(|ids| {
        ids.remove(MACS1);
    });
    mail.plan("s1", true, t0, &timing);
    let outcome = mail.take_outcome("s1").unwrap();
    assert_eq!(outcome.failed, None);
    let read = Fate::Read {
        route: Some(Route::ReadFile),
        kept: true,
    };
    assert_eq!(
        outcome.ids,
        [(NAVI.to_owned(), read), (MACS1.to_owned(), Fate::Gone)]
    );
    assert_eq!(
        outcome.line("maha"),
        "mail nudge to maha handled: 20261116005438-navi-maha read by read-file, kept; \
         20261116005500-macs-maha gone"
    );
    // taken once
    assert_eq!(mail.take_outcome("s1"), None);
}

#[test]
fn a_failed_read_fails_the_nudge_and_says_why() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    mail.call_began("s1", "c1", "mail-read", &json!({"new": true}));
    mail.call_ended("s1", "c1", false);
    // the turn ends: retried after the backoff, not at once
    assert_eq!(mail.plan("s1", true, t0, &timing), None);
    let outcome = mail.take_outcome("s1").unwrap();
    assert_eq!(outcome.failed, Some(Why::ReadFailed));
    assert_eq!(outcome.ids, [(NAVI.to_owned(), Fate::Unread)]);
    let later = t0 + Duration::from_secs(60);
    assert!(mail.plan("s1", true, later, &timing).is_some());
}

#[test]
fn a_turn_that_reads_nothing_fails_as_unread() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    mail.plan("s1", true, t0, &timing);
    let outcome = mail.take_outcome("s1").unwrap();
    assert_eq!(outcome.failed, Some(Why::Unread));
    let line = outcome.line("maha");
    assert!(
        line.starts_with("mail nudge to maha failed (the turn ended with mail unread): "),
        "{line}"
    );
}

#[test]
fn a_mail_deliver_nudges_backed_off_mail_at_once() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |secs: u64| t0 + Duration::from_secs(secs);
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    // the nudge failed: backed off a minute
    assert_eq!(mail.plan("s1", true, at(1), &timing), None);
    assert_eq!(mail.deliver_asked(), ["s1".to_owned()]);
    assert!(mail.plan("s1", true, at(2), &timing).is_some());
    mail.sent("s1", at(2), &timing);
    // asked once: the next waits its backoff
    assert_eq!(mail.plan("s1", true, at(3), &timing), None);
    // handled mail isn't asked about
    mail.command_run("s1", &format!("fx-macromail read -m {NAVI}"));
    assert!(mail.deliver_asked().is_empty());
}

#[test]
fn the_outcome_line_names_what_the_turn_cost() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    // two usage reports in the nudged turn; a field a provider omits counts nothing
    let nudge = mail.nudges.get_mut("s1").unwrap();
    nudge.spent(&json!({
        "type": "usage", "input": 40_000, "cache_read": 30_000,
        "cache_created": 9_000, "output": 300
    }));
    nudge.spent(&json!({"type": "usage", "input": 41_000, "cache_read": 40_000, "output": 200}));
    let path = format!(".microspace/mail/inbox/{NAVI}");
    mail.call_began("s1", "c1", "read-file", &json!({"path": path}));
    mail.call_ended("s1", "c1", true);
    mail.plan("s1", true, t0, &timing);
    let outcome = mail.take_outcome("s1").unwrap();
    assert_eq!(
        outcome.line("maha"),
        "mail nudge to maha handled: 20261116005438-navi-maha read by read-file, kept; \
         cost: 2 usage reports, 81000 input, 70000 cache read, 9000 cache written, 500 output"
    );
}

#[test]
fn a_turn_that_reported_no_usage_adds_no_cost() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    mail.plan("s1", true, t0, &timing);
    let line = mail.take_outcome("s1").unwrap().line("maha");
    assert!(!line.contains("cost:"), "{line}");
}

#[test]
fn usage_before_a_nudge_is_not_its_cost() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    // a turn of the agent's own, before any nudge
    mail.nudges
        .entry("s1".into())
        .or_default()
        .spent(&json!({"type": "usage", "input": 5}));
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    mail.plan("s1", true, t0, &timing);
    let line = mail.take_outcome("s1").unwrap().line("maha");
    assert!(!line.contains("cost:"), "{line}");
}

#[test]
fn a_keep_handles_the_mail_it_names() {
    let mut mail = waiting(&[NAVI, MACS1]);
    mail.call_began("s1", "c1", "mcp__mica__mail-keep", &json!({"ids": [NAVI]}));
    // nothing counts until the result
    assert!(handled(&mail).is_empty());
    assert!(mail.call_ended("s1", "c1", true).is_some());
    assert_eq!(handled(&mail), [NAVI]);
    assert!(mail
        .kept
        .values()
        .all(|ids| ids.contains(NAVI) && !ids.contains(MACS1)));
    assert_eq!(mail.nudges["s1"].routes[NAVI], Route::Tool);
}

#[test]
fn a_failed_keep_counts_nothing_and_fails_the_running_nudge() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    mail.call_began("s1", "c1", "mail-keep", &json!({"ids": [NAVI]}));
    assert!(mail.call_ended("s1", "c1", false).is_some());
    assert!(handled(&mail).is_empty());
    let flight = mail.nudges["s1"].flight.as_ref().unwrap();
    assert_eq!(flight.failed, Some(Why::ReadFailed));
}

#[test]
fn a_keep_command_counts_by_command() {
    for command in [
        format!("fx-macromail keep -m {NAVI}"),
        format!("fx-macromail keep --message {NAVI}"),
    ] {
        let mut mail = waiting(&[NAVI]);
        mail.call_began("s1", "c1", "run-shell", &json!({"command": command}));
        mail.call_ended("s1", "c1", true);
        assert_eq!(handled(&mail), [NAVI], "{command}");
        assert_eq!(mail.nudges["s1"].routes[NAVI], Route::Command);
    }
}

#[test]
fn a_keep_of_mail_posted_to_another_session_counts_nothing() {
    let mut mail = waiting(&[NAVI]);
    let taken = mail.call_began("s2", "c1", "mail-keep", &json!({"ids": [NAVI]}));
    assert!(taken.is_empty());
    assert_eq!(mail.call_ended("s2", "c1", true), None);
    assert!(handled(&mail).is_empty());
}
