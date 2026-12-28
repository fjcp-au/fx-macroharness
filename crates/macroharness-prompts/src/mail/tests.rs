use serde_json::json;

use super::*;

const OLD: &str = "2026-11-01-100000+1100";
const NEW: &str = "2026-11-05-100000+1100-tabs";

fn existing() -> Vec<Known> {
    vec![Known::named(NEW), Known::named(OLD)]
}

/// a package's listing: its id is its path, with no stamp in it
fn package(id: &str, stamp: &str) -> Known {
    Known {
        id: id.into(),
        stamp: stamp.into(),
    }
}

#[test]
fn mail_to_a_package_routes_by_its_stamp_not_to_the_newest() {
    let conversation = |id: &str| Target::Conversation(id.into());
    const COMMS: &str = "2026-11-20-072555+1100";
    const REVIEWER: &str = "2026-11-28-090000+1100";
    // newest first: the reviewer, then comms
    let packages = vec![
        package("reviewer.agent", REVIEWER),
        package("comms.agent", COMMS),
    ];
    // a reply's to-conversation is a stamp: comms', not the newest's
    assert_eq!(
        route(Some(COMMS), None, None, &packages),
        conversation("comms.agent")
    );
    // the live session's announced `<stamp>-<slug>`
    assert_eq!(
        route(None, None, Some(&format!("{COMMS}-comms")), &packages),
        conversation("comms.agent")
    );
    // a recipient nominated by the package's id, or named by its stamp
    assert_eq!(
        route(None, Some("comms.agent"), None, &packages),
        conversation("comms.agent")
    );
    assert_eq!(
        route(None, Some(&format!("{COMMS}-comms")), Some(REVIEWER), &packages),
        conversation("comms.agent")
    );
    // only a name that matches nothing falls to the newest
    assert_eq!(
        route(Some("2020-01-01-000000+0000"), None, None, &packages),
        conversation("reviewer.agent")
    );
}

#[test]
fn the_waiting_count_finds_a_package_key_by_its_routed_stamp() {
    const COMMS: &str = "2026-11-20-072555+1100";
    let key = Key {
        microspace: "ms".into(),
        target: Target::Conversation("comms.agent".into()),
    };
    let mut mail = Mail::default();
    mail.messages
        .insert(key.clone(), BTreeSet::from(["m1".to_owned()]));
    // unrouted, the id gives no stamp
    assert_eq!(mail.waiting_for("s1", "ms", Some(&format!("{COMMS}-comms"))), 0);
    mail.stamps.insert(key.clone(), COMMS.into());
    assert_eq!(mail.stamp_of(&key).as_deref(), Some(COMMS));
    assert_eq!(mail.waiting_for("s1", "ms", Some(&format!("{COMMS}-comms"))), 1);
    assert_eq!(mail.waiting_for("s1", "ms", Some("2026-11-28-090000+1100")), 0);
}

#[test]
fn a_report_gives_each_inbox_and_its_messages() {
    let line = json!({"type":"microboxes","microboxes":[
        {"path":"/m/a","address":"a","state":"ok","waiting":0,"held":0,"inbox":2,"recipient":OLD,"nominated":true,
         "inbox_messages":[{"id":"m1.md","to_conversation":NEW},{"id":"m2.md"},
            {"id":"m3.md","urgent":true,"subject":"Stop"},{"id":"m4.md","urgent":false,"subject":""}]},
        {"path":"/m/c","state":"ok","inbox":0,"inbox_messages":[]},
        {"state":"ok"}
    ]});
    assert_eq!(
        report(&line),
        Some(vec![
            Inbox {
                path: "/m/a".into(),
                address: Some("a".into()),
                recipient: Some(OLD.into()),
                nominated: true,
                messages: vec![
                    Message {
                        id: "m1.md".into(),
                        to: Some(NEW.into()),
                        ..Message::default()
                    },
                    Message {
                        id: "m2.md".into(),
                        ..Message::default()
                    },
                    Message {
                        id: "m3.md".into(),
                        urgent: true,
                        subject: Some("Stop".into()),
                        ..Message::default()
                    },
                    Message {
                        id: "m4.md".into(),
                        ..Message::default()
                    },
                ],
            },
            Inbox {
                path: "/m/c".into(),
                address: None,
                recipient: None,
                nominated: false,
                messages: vec![],
            },
        ])
    );
    assert_eq!(report(&json!({"type":"held","id":"x"})), None);
}

#[test]
fn a_message_routes_to_its_reply_then_the_recipient_then_the_live_then_the_newest() {
    let conversation = |id: &str| Target::Conversation(id.into());
    // by stamp, so a renamed conversation keeps its mail
    assert_eq!(
        route(
            Some("2026-11-01-100000+1100-renamed"),
            Some(NEW),
            None,
            &existing()
        ),
        conversation(OLD)
    );
    // a reply to a conversation that has gone: the recipient
    assert_eq!(
        route(Some("2020-01-01-000000+0000"), Some(OLD), None, &existing()),
        conversation(OLD)
    );
    // no recipient that exists: the live session's conversation
    assert_eq!(
        route(None, Some("2020-01-01-000000+0000"), Some(OLD), &existing()),
        conversation(OLD)
    );
    // none of those: the newest
    assert_eq!(route(None, None, None, &existing()), conversation(NEW));
    // no conversations at all: a new one
    assert_eq!(route(Some(OLD), Some(OLD), None, &[]), Target::New);
}

#[test]
fn a_sessions_waiting_mail_is_what_was_posted_to_it_and_what_is_routed_to_it() {
    let mut mail = Mail::default();
    let key = |target: Target| Key {
        microspace: "ms".into(),
        target,
    };
    let ids = |ids: &[&str]| ids.iter().map(|&id| id.to_owned()).collect();
    mail.messages
        .insert(key(Target::Conversation(OLD.into())), ids(&["m1", "m2"]));
    mail.messages.insert(key(Target::New), ids(&["m2", "m3"]));
    mail.stages
        .insert(key(Target::New), Stage::Posted("s1".into()));
    assert_eq!(mail.waiting_for("s1", "ms", Some(OLD)), 3);
    assert_eq!(mail.waiting_for("s1", "ms", None), 2);
    assert_eq!(mail.waiting_for("s2", "ms", Some(OLD)), 2);
    assert_eq!(mail.waiting_for("s2", "other", Some(OLD)), 0);
    assert_eq!(mail.posted_to("s1"), ids(&["m2", "m3"]));
    assert!(mail.posted_to("s2").is_empty());

    mail.stages.insert(
        key(Target::Conversation(OLD.into())),
        Stage::Marked(Reason::Stopped),
    );
    assert_eq!(
        mail.marks(),
        BTreeMap::from([(key(Target::Conversation(OLD.into())), (Reason::Stopped, 2))])
    );
}

/// a stand-in for fx-macromail 0.6's `recipient`, keeping its state in the
/// microbox: `--set` nominates; `--follow` changes nothing while a
/// nomination stands (exit 0, a note on stderr); `refuse` makes it fail
const FAKE_MACROMAIL: &str = r#"#!/bin/sh
box="$3"
case "$4" in
--set) echo "$5" > "$box/recipient"; touch "$box/nominated" ;;
--follow)
    if [ -e "$box/nominated" ]; then echo "nominated: unchanged" >&2
    else echo "$5" > "$box/recipient"; fi ;;
--force)
    if [ "$6" = refuse ]; then echo "no such message" >&2; exit 2; fi
    mkdir -p "$box/archive"; touch "$box/archive/$6" ;;
esac
if [ "$5" = refuse ]; then echo "no such conversation" >&2; exit 2; fi
"#;

fn fake_macromail() -> (tempfile::TempDir, String, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("fx-macromail");
    std::fs::write(&program, FAKE_MACROMAIL).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let microbox = dir.path().join("microbox");
    std::fs::create_dir(&microbox).unwrap();
    let program = program.display().to_string();
    (dir, program, microbox)
}

/// the microbox's recipient, and whether it is nominated
fn recipient(microbox: &Path) -> (String, bool) {
    let id = std::fs::read_to_string(microbox.join("recipient")).unwrap_or_default();
    (id.trim().to_owned(), microbox.join("nominated").exists())
}

#[test]
fn a_follow_moves_only_a_recipient_not_nominated() {
    let (_dir, program, microbox) = fake_macromail();
    let run = |change, id| run_recipient(&program, &microbox, change, id);

    // none nominated: a follow moves it
    run(Change::Follow, OLD).unwrap();
    assert_eq!(recipient(&microbox), (OLD.into(), false));
    // a nomination sticks: a follow changes nothing, and that is no failure
    run(Change::Nominate, NEW).unwrap();
    run(Change::Follow, OLD).unwrap();
    assert_eq!(recipient(&microbox), (NEW.into(), true));
}

#[test]
fn a_refused_change_says_which_and_why() {
    let (_dir, program, microbox) = fake_macromail();
    let err = run_recipient(&program, &microbox, Change::Nominate, "refuse").unwrap_err();
    assert!(err.contains("recipient --set refuse failed"), "{err}");
    assert!(err.contains("no such conversation"), "{err}");
    let err =
        run_recipient("/nonexistent/fx-macromail", &microbox, Change::Follow, OLD).unwrap_err();
    assert!(err.starts_with("can't run"), "{err}");
}

#[test]
fn an_archive_that_hangs_is_killed_at_the_timeout() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("fx-macromail");
    std::fs::write(&program, "#!/bin/sh\nexec sleep 30\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let program = program.display().to_string();

    let began = Instant::now();
    let err = run_archive(&program, dir.path(), "m1", Duration::from_millis(200)).unwrap_err();
    assert!(err.contains("archive m1 took over"), "{err}");
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn command_recipients_run_each_change_in_turn_off_the_caller() {
    let (_dir, program, microbox) = fake_macromail();
    let mut recipients = CommandRecipients::new(program);
    let (tx, rx) = mpsc::channel();
    for (change, id) in [(Change::Nominate, NEW), (Change::Follow, OLD)] {
        let tx = tx.clone();
        recipients.change(
            &microbox,
            change,
            id,
            Box::new(move |result| tx.send(result).unwrap()),
        );
    }
    for _ in 0..2 {
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
            .unwrap();
    }
    assert_eq!(recipient(&microbox), (NEW.into(), true));
}

/// kept mail is archived a message at a time, `--force`d, in turn with the
/// changes; a refusal says which and why, and the rest still go
#[test]
fn command_recipients_archive_each_message_and_say_how_each_went() {
    let (_dir, program, microbox) = fake_macromail();
    let mut recipients = CommandRecipients::new(program);
    let (tx, rx) = mpsc::channel();
    recipients.archive_mail(
        &microbox,
        vec!["m1".into(), "refuse".into(), "m2".into()],
        Box::new(move |moved| tx.send(moved).unwrap()),
    );
    let moved = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    let ids: Vec<&str> = moved.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["m1", "refuse", "m2"]);
    assert!(moved[0].1.is_ok() && moved[2].1.is_ok(), "{moved:?}");
    let err = moved[1].1.as_ref().unwrap_err();
    assert!(err.contains("archive refuse failed"), "{err}");
    assert!(err.contains("no such message"), "{err}");
    for id in ["m1", "m2"] {
        assert!(microbox.join("archive").join(id).exists(), "{id}");
    }
}

// --- nudges ---

const NAVI: &str = "20261116005438-navi-maha.md";
const MACS1: &str = "20261116005500-macs-maha.md";
const MACS2: &str = "20261116005600-macs-maha.md";
const ARCH: &str = "20261116005700-arch-maha.md";

fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// a mail state whose session `s1` has these messages waiting, from the
/// inbox of address `maha`
fn waiting(ids: &[&str]) -> Mail {
    let mut mail = Mail::default();
    mail.stages.insert(
        Key {
            microspace: "ms".into(),
            target: Target::New,
        },
        Stage::Posted("s1".into()),
    );
    arrive(&mut mail, ids);
    mail
}

/// the messages waiting are now these
fn arrive(mail: &mut Mail, ids: &[&str]) {
    arrive_urgent(mail, ids, &[]);
}

/// the messages waiting are now these, `urgent` among them sent urgent
/// (subject: `Stop: <id>`)
fn arrive_urgent(mail: &mut Mail, ids: &[&str], urgent: &[&str]) {
    arrive_as(mail, ids, urgent, &[]);
}

/// the messages waiting are now these, `low` among them sent low
fn arrive_low(mail: &mut Mail, ids: &[&str], low: &[&str]) {
    arrive_as(mail, ids, &[], low);
}

/// the messages waiting are now `ids` (normal), `urgent` and `low`
fn arrive_as(mail: &mut Mail, ids: &[&str], urgent: &[&str], low: &[&str]) {
    mail.inboxes = vec![Inbox {
        path: "/m/maha".into(),
        address: Some("maha".into()),
        recipient: None,
        nominated: false,
        messages: ids
            .iter()
            .chain(urgent)
            .chain(low)
            .map(|id| Message {
                id: (*id).into(),
                urgent: urgent.contains(id),
                low: low.contains(id),
                subject: urgent.contains(id).then(|| format!("Stop: {id}")),
                ..Message::default()
            })
            .collect(),
    }];
    let ids: Vec<&str> = ids.iter().chain(urgent).chain(low).copied().collect();
    let ids = &ids[..];
    let key = Key {
        microspace: "ms".into(),
        target: Target::New,
    };
    mail.messages
        .insert(key, ids.iter().map(|&id| id.to_owned()).collect());
}

fn timing() -> Timing {
    Timing {
        settle: secs(3),
        low_max: secs(180),
        settle_by: BTreeMap::new(),
        backoff: vec![secs(60), secs(300), secs(900)],
        repeat: Duration::ZERO,
        stale: vec![secs(180), secs(600), secs(1800)],
        stale_every: secs(1800),
        urgent_gap: secs(120),
    }
}

/// `timing()` with no wait: a nudge is due as its mail comes
fn at_once() -> Timing {
    Timing {
        settle: Duration::ZERO,
        ..timing()
    }
}

fn read(mail: &mut Mail, id: &str) {
    mail.command_run("s1", &format!("fx-macromail read -m {id}"));
}

fn wake(mail: &Mail) -> Option<Instant> {
    mail.nudges["s1"].wake
}

#[test]
fn a_sender_is_what_the_id_says() {
    assert_eq!(sender(NAVI, Some("maha")).as_deref(), Some("navi"));
    assert_eq!(
        sender("20261116005438-the suite's design repo-maha.md", Some("maha")).as_deref(),
        Some("the suite's design repo")
    );
    // an address that doesn't end the id: the last hyphen splits it
    assert_eq!(sender(NAVI, Some("other")).as_deref(), Some("navi"));
    assert_eq!(sender(NAVI, None).as_deref(), Some("navi"));
    // another shape of id names no one
    assert_eq!(sender("m1.md", Some("maha")), None);
    assert_eq!(sender("abc-def-ghi.md", None), None);
    assert_eq!(sender("20261116005438-maha.md", Some("maha")), None);
}

#[test]
fn the_nudge_names_what_waits() {
    let (t0, timing) = (Instant::now(), at_once());
    let mut mail = waiting(&[NAVI, MACS1, MACS2]);
    // busy: it goes at the turn's end
    let text = mail.plan("s1", false, t0, &timing).unwrap();
    assert_eq!(
        text,
        "check your macromail: 3 new (navi, macs \u{d7}2): read them all \
         (fx-macromail read --new), then decide what to act on"
    );
    assert_eq!(wake(&mail), None);

    // one message, a short line: its id comes too
    let mut mail = waiting(&[ARCH]);
    assert_eq!(
        mail.plan("s1", false, t0, &timing).unwrap(),
        format!("check your macromail: 1 new (arch) [20261116005700-arch-maha]{INSTRUCTION}")
    );
    // a sender it can't name
    let mut mail = waiting(&["m1.md"]);
    assert_eq!(
        mail.plan("s1", false, t0, &timing).unwrap(),
        format!("check your macromail: 1 new [m1]{INSTRUCTION}")
    );
    let mut mail = waiting(&["m1.md", ARCH]);
    assert_eq!(
        mail.plan("s1", false, t0, &timing).unwrap(),
        format!(
            "check your macromail: 2 new (arch, other) [20261116005700-arch-maha, m1]{INSTRUCTION}"
        )
    );
}

#[test]
fn the_ids_leave_a_long_line_alone() {
    let t0 = Instant::now();
    let ids: Vec<String> = (0..9)
        .map(|n| format!("2026111600543{n}-navi-maha.md"))
        .collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut mail = waiting(&ids);
    let text = mail.plan("s1", false, t0, &at_once()).unwrap();
    // the ids go, the instruction stays
    assert_eq!(
        text,
        format!("check your macromail: 9 new (navi \u{d7}9){INSTRUCTION}")
    );
    let ids = format!(
        "check your macromail: 9 new (navi \u{d7}9) [{}]",
        ids.join(", ")
    );
    assert!(ids.chars().count() > LINE_LIMIT);
}

#[test]
fn an_idle_agents_first_mail_waits_to_gather_a_burst() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    assert_eq!(mail.plan("s1", true, t0, &timing), None);
    assert_eq!(wake(&mail), Some(t0 + secs(3)));
    // more lands inside the window: the window isn't pushed back
    arrive(&mut mail, &[NAVI, MACS1]);
    assert_eq!(mail.plan("s1", true, t0 + secs(2), &timing), None);
    assert_eq!(wake(&mail), Some(t0 + secs(3)));
    // it ends: one nudge for all of it
    let text = mail.plan("s1", true, t0 + secs(3), &timing).unwrap();
    assert!(
        text.starts_with("check your macromail: 2 new (navi, macs)"),
        "{text}"
    );
    assert_eq!(wake(&mail), None);
    // no settle at all: at once
    let mut mail = waiting(&[NAVI]);
    let none = Timing {
        settle: Duration::ZERO,
        ..timing
    };
    assert!(mail.plan("s1", true, t0, &none).is_some());
}

#[test]
fn a_turn_that_ends_handles_what_it_was_nudged_for() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, t0 + secs(3), &timing).is_none());
    assert!(mail.plan("s1", true, t0 + secs(6), &timing).is_some());
    mail.sent("s1", t0 + secs(6), &timing);
    // the turn runs and reads the first; mail landing in it waits its
    // settle too, busy or not
    read(&mut mail, NAVI);
    arrive(&mut mail, &[NAVI, MACS1]);
    assert_eq!(mail.plan("s1", false, t0 + secs(7), &timing), None);
    assert_eq!(wake(&mail), Some(t0 + secs(10)));
    // the turn ends normally: the first is handled, the second is new
    let text = mail.plan("s1", true, t0 + secs(9), &timing);
    assert_eq!(text, None, "settles first");
    let text = mail.plan("s1", true, t0 + secs(12), &timing).unwrap();
    assert!(
        text.starts_with("check your macromail: 1 new (macs)"),
        "{text}"
    );
    assert!(mail.nudges["s1"].handled.contains(NAVI));
    mail.sent("s1", t0 + secs(12), &timing);
    read(&mut mail, MACS1);
    // that turn ends too: nothing waits that isn't handled, ever again
    for later in [13, 100, 5000] {
        assert_eq!(mail.plan("s1", true, t0 + secs(later), &timing), None);
        assert_eq!(wake(&mail), None);
    }
}

#[test]
fn mail_left_unhandled_nudges_again_with_backoff_and_then_stops() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[NAVI]);
    let at = |seconds| t0 + secs(seconds);
    assert!(mail.plan("s1", true, at(3), &timing).is_none());
    assert!(mail.plan("s1", true, at(6), &timing).is_some());
    mail.sent("s1", at(10), &timing);
    // the turn dies: the mail isn't handled; its wait starts from now
    mail.nudges.get_mut("s1").unwrap().failed();
    assert_eq!(mail.plan("s1", true, at(20), &timing), None);
    assert_eq!(wake(&mail), Some(at(80)));
    let text = mail.plan("s1", true, at(80), &timing).unwrap();
    assert_eq!(
        text,
        format!("check your macromail: 1 waiting (navi) [20261116005438-navi-maha]{INSTRUCTION}")
    );
    mail.sent("s1", at(80), &timing);
    // this turn ends normally, the mail untouched: a failed nudge too, with
    // the next wait
    assert_eq!(mail.plan("s1", true, at(90), &timing), None);
    assert_eq!(wake(&mail), Some(at(390)));
    assert!(!mail.nudges["s1"].handled.contains(NAVI));
    // the next nudge's turn reads it: handled, and nothing more
    assert!(mail.plan("s1", true, at(390), &timing).is_some());
    mail.sent("s1", at(390), &timing);
    read(&mut mail, NAVI);
    assert_eq!(mail.plan("s1", true, at(400), &timing), None);
    assert_eq!(wake(&mail), None);
    assert!(mail.nudges["s1"].handled.contains(NAVI));

    // each failed turn waits the next step, and the last has no next
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, at(3), &timing).is_none());
    assert!(mail.plan("s1", true, at(6), &timing).is_some());
    let mut now = 6;
    for wait in [60, 300, 900] {
        mail.sent("s1", at(now), &timing);
        mail.nudges.get_mut("s1").unwrap().failed();
        now += 1;
        assert_eq!(mail.plan("s1", true, at(now), &timing), None);
        assert_eq!(wake(&mail), Some(at(now + wait)), "after {wait}");
        now += wait;
        assert!(mail.plan("s1", true, at(now), &timing).is_some());
    }
    mail.sent("s1", at(now), &timing);
    mail.nudges.get_mut("s1").unwrap().failed();
    assert_eq!(mail.plan("s1", true, at(now + 1), &timing), None);
    assert_eq!(wake(&mail), None);
    assert_eq!(mail.plan("s1", true, at(now + 100_000), &timing), None);
    // new mail starts it over
    arrive(&mut mail, &[NAVI, MACS1]);
    assert_eq!(mail.plan("s1", true, at(now + 200_000), &timing), None);
    assert!(mail
        .plan("s1", true, at(now + 200_003), &timing)
        .unwrap()
        .contains("2 waiting, 1 new"));
}

#[test]
fn a_busy_agent_isnt_nudged_again_for_mail_it_has_been_nudged_about() {
    let (t0, timing) = (Instant::now(), at_once());
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", false, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    mail.nudges.get_mut("s1").unwrap().failed();
    // not idle: it isn't re-nudged, whatever the wait
    assert_eq!(mail.plan("s1", false, t0 + secs(5000), &timing), None);
}

#[test]
fn reading_or_archiving_handles_a_message() {
    let (t0, timing) = (Instant::now(), at_once());
    let mut mail = waiting(&[NAVI, MACS1]);
    mail.command_run("s1", "ls docs");
    mail.command_run("s1", "fx-macromail check");
    mail.command_run("s1", &format!("fx-macromail read -m {NAVI}"));
    assert!(mail.nudges["s1"].handled.contains(NAVI));
    assert!(!mail.nudges["s1"].handled.contains(MACS1));
    let text = mail.plan("s1", false, t0, &timing).unwrap();
    assert!(
        text.starts_with("check your macromail: 1 new (macs)"),
        "{text}"
    );
    // by its id without `.md` too; an archive counts
    mail.command_run("s1", "fx-macromail archive -m 20261116005500-macs-maha");
    assert_eq!(mail.plan("s1", false, t0, &timing), None);
    // another session's mail isn't touched
    mail.command_run("s2", &format!("fx-macromail read -m {NAVI}"));
    assert!(mail.nudges["s2"].handled.is_empty());
}

#[test]
fn read_new_handles_all_the_mail_seen_before_it_ran() {
    let (t0, timing) = (Instant::now(), timing());
    for flag in ["--new", "-n"] {
        let mut mail = waiting(&[NAVI, MACS1]);
        mail.note_seen(t0);
        // not a read of everything: a flag of another command of the line
        mail.command_run("s1", "fx-macromail check -n");
        mail.command_run("s1", "fx-macromail archive --new");
        mail.command_run("s1", "fx-macromail read --message m9 | head -n 5");
        mail.command_run("s1", "fx-macromail read -m m9; sed -n 1,20p f");
        mail.command_run("s1", "fx-macromail read -m m9 && fx-macromail check -n");
        // nor does it count another session's mail as an archive took it
        assert!(mail
            .command_run(
                "s2",
                "fx-macromail read --new && fx-macromail archive -m m9"
            )
            .is_empty());
        assert!(mail.nudges["s1"].handled.is_empty(), "{flag}");
        // mail that lands mid-read wasn't seen by it
        arrive(&mut mail, &[NAVI, MACS1, MACS2]);
        mail.command_run("s1", &format!("fx-macromail read {flag}"));
        let handled = &mail.nudges["s1"].handled;
        assert!(handled.contains(NAVI) && handled.contains(MACS1), "{flag}");
        assert!(!handled.contains(MACS2), "{flag}");
        mail.note_seen(t0 + secs(1));
        let text = mail.plan("s1", false, t0 + secs(4), &timing).unwrap();
        assert!(
            text.starts_with("check your macromail: 1 new (macs)"),
            "{text}"
        );
        // another session's mail isn't touched
        mail.command_run("s2", &format!("fx-macromail read {flag}"));
        assert!(mail.nudges["s2"].handled.is_empty(), "{flag}");
    }
}

#[test]
fn mail_that_goes_is_forgotten() {
    let (t0, timing) = (Instant::now(), at_once());
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", false, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    arrive(&mut mail, &[]);
    assert_eq!(mail.plan("s1", true, t0 + secs(1), &timing), None);
    assert!(mail.nudges["s1"].nudged.is_empty());
    // the same id again is new mail
    arrive(&mut mail, &[NAVI]);
    assert!(mail.plan("s1", false, t0 + secs(2), &timing).is_some());
}

#[test]
fn a_file_agents_conversation_is_mailed_by_its_address_alone() {
    let conversation = |id: &str| Target::Conversation(id.into());
    const FILE: &str = "2026-11-13-100000+1100-notes";
    let files = vec![Known::named(FILE)];
    // a message addressed to it, or a recipient that is it
    assert_eq!(
        route_files(Some(FILE), None, None, &existing(), &files),
        conversation(FILE)
    );
    assert_eq!(
        route_files(None, Some(FILE), Some(OLD), &existing(), &files),
        conversation(FILE)
    );
    // by stamp, so a renamed one keeps its mail
    assert_eq!(
        route_files(
            Some("2026-11-13-100000+1100-renamed"),
            None,
            None,
            &existing(),
            &files
        ),
        conversation(FILE)
    );
    // never the newest fallback: that is a folder's
    assert_eq!(
        route_files(None, None, None, &existing(), &files),
        conversation(NEW)
    );
    assert_eq!(route_files(None, None, None, &[], &files), Target::New);
    // one that is no longer a file's (an orphan) is as gone: the recipient
    assert_eq!(
        route_files(Some(FILE), Some(OLD), None, &existing(), &[]),
        conversation(OLD)
    );
}

#[test]
fn a_normal_end_with_the_mail_untouched_fails_the_nudge_and_the_repeat_goes_on() {
    let t0 = Instant::now();
    let at = |seconds| t0 + secs(seconds);
    let timing = Timing {
        repeat: secs(1800),
        ..at_once()
    };
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", false, at(0), &timing).is_some());
    let mut now = 0;
    // no failure flag anywhere: each turn ends normally, reading nothing
    for wait in [60, 300, 900, 1800, 1800, 1800] {
        mail.sent("s1", at(now), &timing);
        now += 1;
        assert_eq!(mail.plan("s1", true, at(now), &timing), None);
        assert_eq!(wake(&mail), Some(at(now + wait)), "after {wait}");
        now += wait;
        assert!(mail.plan("s1", true, at(now), &timing).is_some());
    }
    // a read ends the failed nudges: kept, it comes back a `repeat` after
    // that turn's end (153228); archived, never
    mail.sent("s1", at(now), &timing);
    read(&mut mail, NAVI);
    assert_eq!(mail.plan("s1", true, at(now + 1), &timing), None);
    assert_eq!(mail.nudges["s1"].retries, 0);
    assert_eq!(mail.nudges["s1"].retry_at, None);
    assert_eq!(wake(&mail), Some(at(now + 1 + 1800)));
    arrive(&mut mail, &[]);
    assert_eq!(mail.plan("s1", true, at(now + 2), &timing), None);
    assert_eq!(wake(&mail), None);
}

/// 153228: mail the agent read but kept in its inbox comes back every
/// `repeat`, in a live session, until it is archived; once per `repeat`
#[test]
fn mail_read_and_kept_is_nudged_again_every_repeat_until_it_goes() {
    let t0 = Instant::now();
    let at = |seconds| t0 + secs(seconds);
    let timing = Timing {
        repeat: secs(1800),
        ..at_once()
    };
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, at(0), &timing).is_some());
    mail.sent("s1", at(0), &timing);
    // the turn reads it and keeps it: handled, so quiet for a `repeat`
    read(&mut mail, NAVI);
    assert_eq!(mail.plan("s1", true, at(10), &timing), None);
    assert_eq!(wake(&mail), Some(at(1810)));
    assert_eq!(mail.plan("s1", true, at(1809), &timing), None);
    // then nudged again, as waiting (not new), and carried as new mail is
    let text = mail.plan("s1", true, at(1810), &timing).unwrap();
    assert!(
        text.starts_with("check your macromail: 1 waiting (navi)"),
        "{text}"
    );
    assert!(!mail.nudges["s1"].handled.contains(NAVI));
    mail.sent("s1", at(1810), &timing);
    // once: not again while that nudge's turn runs
    assert_eq!(mail.plan("s1", false, at(1811), &timing), None);
    // read and kept again: its `repeat` starts again from that turn's end
    read(&mut mail, NAVI);
    assert_eq!(mail.plan("s1", true, at(1900), &timing), None);
    assert_eq!(wake(&mail), Some(at(3700)));
    // a busy agent gets it too, at its turn's end
    assert!(mail.plan("s1", false, at(3700), &timing).is_some());
    mail.sent("s1", at(3700), &timing);
    read(&mut mail, NAVI);
    assert_eq!(mail.plan("s1", true, at(3710), &timing), None);
    // archived: forgotten, and nothing comes back
    arrive(&mut mail, &[]);
    assert_eq!(mail.plan("s1", true, at(3720), &timing), None);
    assert_eq!(wake(&mail), None);
    assert!(mail.nudges["s1"].handled.is_empty());

    // with no `repeat`, kept mail stays quiet for good
    let timing = Timing {
        repeat: Duration::ZERO,
        ..timing
    };
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, at(0), &timing).is_some());
    mail.sent("s1", at(0), &timing);
    read(&mut mail, NAVI);
    for later in [10, 1810, 100_000] {
        assert_eq!(mail.plan("s1", true, at(later), &timing), None);
        assert_eq!(wake(&mail), None);
    }
}

/// 094849: a busy agent reads posted mail with no tool (as miha's follow-up
/// does) and keeps it: no nudge at once; it comes back after each `repeat`
#[test]
fn mail_kept_in_a_turn_the_hub_did_not_nudge_waits_a_repeat() {
    let t0 = Instant::now();
    let at = |seconds| t0 + secs(seconds);
    let timing = Timing {
        repeat: secs(1800),
        ..at_once()
    };
    let mut mail = waiting(&[NAVI]);
    // the agent is busy, then keeps the mail with the tool
    mail.call_began("s1", "c1", "mcp__mica__mail-keep", &json!({"ids": [NAVI]}));
    mail.call_ended("s1", "c1", true);
    // idle now: no nudge at once
    assert_eq!(mail.plan("s1", true, at(10), &timing), None);
    assert_eq!(mail.plan("s1", true, at(1799), &timing), None);
    // after `repeat`, nudged as waiting
    let text = mail.plan("s1", true, at(3700), &timing).unwrap();
    assert!(text.starts_with("check your macromail: 1 new"), "{text}");
    mail.sent("s1", at(3700), &timing);
    // kept again: quiet for another `repeat`
    mail.call_began("s1", "c2", "mail-keep", &json!({"ids": [NAVI]}));
    mail.call_ended("s1", "c2", true);
    assert_eq!(mail.plan("s1", true, at(3710), &timing), None);
    assert!(mail.plan("s1", true, at(3700 + 1800 + 60), &timing).is_some());
}

#[test]
fn mail_read_in_a_nudged_turn_that_runs_past_its_repeat_sets_no_past_wake() {
    let t0 = Instant::now();
    let at = |seconds| t0 + secs(seconds);
    let timing = Timing {
        repeat: secs(1800),
        ..at_once()
    };
    let mut mail = waiting(&[NAVI]);
    assert!(mail.plan("s1", true, at(0), &timing).is_some());
    mail.sent("s1", at(0), &timing);
    // read mid-turn, seen handled by the plan after the agent's next line
    read(&mut mail, NAVI);
    assert_eq!(mail.plan("s1", false, at(10), &timing), None);
    // the turn runs on past the read's `repeat`: held back, and no wake in
    // the past (the hub's loop would spin on it till the turn ends)
    assert_eq!(mail.plan("s1", false, at(1811), &timing), None);
    assert!(
        wake(&mail).is_none_or(|wake| wake > at(1811)),
        "{:?}",
        wake(&mail)
    );
    // its repeat runs from the turn's end
    assert_eq!(mail.plan("s1", true, at(1900), &timing), None);
    assert_eq!(wake(&mail), Some(at(3700)));
}

fn stale_mail(stage: Stage) -> (Mail, Key) {
    let key = Key {
        microspace: "ms".into(),
        target: Target::Conversation(OLD.into()),
    };
    let mut mail = Mail::default();
    mail.stages.insert(key.clone(), stage);
    mail.messages
        .insert(key.clone(), BTreeSet::from([NAVI.to_owned()]));
    (mail, key)
}

#[test]
fn the_gap_between_stale_steps_is_none_before_the_first() {
    let timing = timing();
    assert_eq!(timing.stale_gap(0), Duration::ZERO);
    assert_eq!(timing.stale_gap(1), timing.stale_at(1) - timing.stale_at(0));
    // past the ladder, every `stale_every`
    assert_eq!(timing.stale_gap(5), timing.stale_every);
}

#[test]
fn mail_that_found_no_agent_is_stale_at_3_10_30_minutes_and_then_every_30() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let (mut mail, key) = stale_mail(Stage::Marked(Reason::NoAgent));
    // not seen yet: nothing is due
    assert_eq!(mail.stale_wake(&timing), None);
    mail.note_seen(t0);
    assert_eq!(mail.stale_wake(&timing), Some(at(180)));
    assert!(mail.stale_keys(at(179), &timing).is_empty());
    assert_eq!(mail.stale_keys(at(180), &timing), vec![key.clone()]);
    // raised: not again until the next step
    assert_eq!(mail.stale_wake(&timing), Some(at(600)));
    assert!(mail.stale_keys(at(599), &timing).is_empty());
    assert_eq!(mail.stale_keys(at(600), &timing), vec![key.clone()]);
    assert_eq!(mail.stale_wake(&timing), Some(at(1800)));
    assert_eq!(mail.stale_keys(at(1800), &timing), vec![key.clone()]);
    assert_eq!(mail.stale_wake(&timing), Some(at(3600)));
    assert_eq!(mail.stale_keys(at(3600), &timing), vec![key.clone()]);
    assert_eq!(mail.stale_wake(&timing), Some(at(5400)));
    // a long-unread id found late is raised once per tick at most
    let (mut mail, key) = stale_mail(Stage::Marked(Reason::NoAgent));
    mail.note_seen(t0);
    assert_eq!(mail.stale_keys(at(100_000), &timing), vec![key.clone()]);
    assert!(mail.stale_keys(at(100_001), &timing).is_empty());
    assert!(mail.stale_wake(&timing).unwrap() > at(100_001));
}

#[test]
fn only_mail_that_found_no_agent_goes_stale() {
    let (t0, timing) = (Instant::now(), timing());
    for stage in [
        Stage::Posted("s1".into()),
        Stage::Marked(Reason::Stopped),
        Stage::Marked(Reason::HeldElsewhere),
    ] {
        let (mut mail, _) = stale_mail(stage);
        mail.note_seen(t0);
        assert_eq!(mail.stale_wake(&timing), None);
        assert!(mail.stale_keys(t0 + secs(100_000), &timing).is_empty());
    }
}

#[test]
fn an_id_is_first_seen_once_and_forgotten_when_it_goes() {
    let (t0, timing) = (Instant::now(), timing());
    let (mut mail, key) = stale_mail(Stage::Marked(Reason::NoAgent));
    mail.note_seen(t0);
    // seen again later: the first time stands
    mail.note_seen(t0 + secs(100));
    assert_eq!(mail.first_seen[NAVI], t0);
    assert_eq!(mail.stale_wake(&timing), Some(t0 + secs(180)));
    assert_eq!(mail.stale_keys(t0 + secs(180), &timing), vec![key.clone()]);
    // it goes (read elsewhere): nothing of it is kept, the raise count too
    mail.messages.clear();
    mail.note_seen(t0 + secs(200));
    assert!(mail.first_seen.is_empty());
    assert!(mail.raised.is_empty());
    // the same id again is new mail: the ladder starts over
    mail.messages
        .insert(key.clone(), BTreeSet::from([NAVI.to_owned()]));
    mail.note_seen(t0 + secs(300));
    assert_eq!(mail.stale_wake(&timing), Some(t0 + secs(480)));
}

#[test]
fn a_message_was_created_when_its_id_says_in_utc() {
    // 2026-11-20 23:00:00 UTC
    assert_eq!(created("20261120230000-arch-maha.md"), Some(1_795_215_600));
    assert_eq!(created("19700101000000-a-b"), Some(0));
    assert_eq!(created("20240229120000-a-b"), Some(1_709_208_000));
    for other in [
        "m1.md",
        "2026112023000-arch",
        "20261120230000arch",
        "20261320230000-a-b",
    ] {
        assert_eq!(created(other), None, "{other}");
    }
}

#[test]
fn a_stop_holds_only_mail_created_by_then() {
    let at = created("20261120230000-x-y").unwrap();
    let ids = |list: &[&str]| {
        list.iter()
            .map(|id| (*id).to_owned())
            .collect::<Vec<String>>()
    };
    assert!(held_by_stop(
        at,
        &ids(&["20261120225959-arch-maha.md", "20261120230000-a-b.md"])
    ));
    assert!(!held_by_stop(
        at,
        &ids(&["20261120225959-arch-maha.md", "20261120230001-a-b.md"])
    ));
    // an id with no time stands with the Stop; none at all is nothing held
    assert!(held_by_stop(at, &ids(&["m1.md"])));
    assert!(!held_by_stop(at, &ids(&[])));
}

#[test]
fn an_archive_of_mail_posted_to_another_session_is_reported() {
    let mut mail = waiting(&[NAVI]);
    let other = Key {
        microspace: "ms".into(),
        target: Target::Conversation("2026-11-01-100000+1100".into()),
    };
    mail.stages
        .insert(other.clone(), Stage::Posted("s2".into()));
    mail.messages.insert(
        other,
        BTreeSet::from(["20261116005500-macs-maha.md".to_owned()]),
    );
    // its own mail: nothing to report
    assert!(mail
        .command_run("s1", &format!("fx-macromail archive -m {NAVI}"))
        .is_empty());
    // s2's: reported; a read of it is not
    assert!(mail
        .command_run("s1", "fx-macromail read -m 20261116005500-macs-maha")
        .is_empty());
    assert_eq!(
        mail.command_run("s1", "fx-macromail archive -m 20261116005500-macs-maha"),
        vec![("20261116005500-macs-maha.md".to_owned(), "s2".to_owned())]
    );
}

#[test]
fn an_id_is_named_only_as_a_whole_word() {
    let plain = "20261121050855-arch-maha";
    for command in [
        "fx-macromail read -m 20261121050855-arch-maha",
        "fx-macromail archive -m 20261121050855-arch-maha.md",
        "fx-macromail read -m '20261121050855-arch-maha'",
        "cat .microspace/mail/inbox/20261121050855-arch-maha.md",
    ] {
        assert!(names(command, plain), "{command}");
    }
    for command in [
        "fx-macromail archive -m 20261121050855-arch-maha-2",
        "fx-macromail archive -m 20261121050855-arch-maha-2.md",
        "fx-macromail read -m x20261121050855-arch-maha",
    ] {
        assert!(!names(command, plain), "{command}");
    }
    assert!(names(
        "fx-macromail archive -m 20261121050855-arch-maha-2",
        "20261121050855-arch-maha-2"
    ));
    assert!(!names("anything", ""));
}

#[test]
fn archiving_the_dash_2_id_handles_and_reports_only_that_one() {
    let (plain, two) = (
        "20261121050855-arch-maha.md",
        "20261121050855-arch-maha-2.md",
    );
    let mut mail = waiting(&[plain]);
    let other = Key {
        microspace: "ms".into(),
        target: Target::Conversation(OLD.into()),
    };
    mail.stages
        .insert(other.clone(), Stage::Posted("s2".into()));
    mail.messages
        .insert(other, BTreeSet::from([two.to_owned()]));
    // s1 archives s2's -2: reported as s2's, and s1's own plain id isn't handled
    assert_eq!(
        mail.command_run("s1", "fx-macromail archive -m 20261121050855-arch-maha-2"),
        vec![(two.to_owned(), "s2".to_owned())]
    );
    assert!(!mail.nudges["s1"].handled.contains(plain));
    // s2 archiving its own -2 doesn't report s1's plain one either
    assert!(mail
        .command_run("s2", "fx-macromail archive -m 20261121050855-arch-maha-2")
        .is_empty());
}

#[test]
fn mail_an_agent_read_and_kept_is_never_raised_after_it_exits() {
    let (t0, timing) = (Instant::now(), timing());
    let (mut mail, key) = stale_mail(Stage::Posted("s1".into()));
    mail.note_seen(t0);
    mail.command_run("s1", &format!("fx-macromail read -m {NAVI}"));
    assert!(mail.kept[&key].contains(NAVI));
    // the agent exits: its session's nudge goes, the key finds no agent
    mail.nudges.remove("s1");
    mail.stages
        .insert(key.clone(), Stage::Marked(Reason::NoAgent));
    mail.note_seen(t0 + secs(10));
    assert_eq!(mail.stale_wake(&timing), None);
    assert!(mail.stale_keys(t0 + secs(100_000), &timing).is_empty());
    // new mail for it is raised as ever
    mail.messages
        .get_mut(&key)
        .unwrap()
        .insert(MACS1.to_owned());
    mail.note_seen(t0 + secs(20));
    assert_eq!(mail.stale_keys(t0 + secs(200), &timing), vec![key.clone()]);
    // and once the kept id goes, it is forgotten
    mail.messages.get_mut(&key).unwrap().remove(NAVI);
    mail.note_seen(t0 + secs(300));
    assert!(!mail.kept.contains_key(&key));
}

// --- urgent mail ---

const URGENT2: &str = "20261116005800-navi-maha.md";
const URGENT3: &str = "20261116005900-macs-maha.md";

/// the `urgent-mail` text for one message, as the design gives it
fn urgent_line(id: &str, from: &str) -> String {
    let stem = id.strip_suffix(".md").unwrap();
    format!(
        "[urgent mail from {from}: \"Stop: {id}\" ({stem}). Read it now (fx-macromail read --message {stem}), then decide whether to change course before your next step.]"
    )
}

#[test]
fn the_nudge_names_urgent_mail_first() {
    let t0 = Instant::now();
    let mut mail = waiting(&[]);
    arrive_urgent(&mut mail, &[NAVI, MACS1], &[ARCH]);
    let text = mail.plan("s1", false, t0, &timing()).unwrap();
    assert!(
        text.starts_with(&format!("{PROMPT}: 3 new (1 urgent from arch; navi, macs)")),
        "{text}"
    );
    // urgent alone, from two senders
    let mut mail = waiting(&[]);
    arrive_urgent(&mut mail, &[], &[ARCH, URGENT2]);
    let text = mail.plan("s1", false, t0, &timing()).unwrap();
    assert!(
        text.starts_with(&format!("{PROMPT}: 2 new (2 urgent from arch, navi)")),
        "{text}"
    );
}

#[test]
fn a_working_agent_is_told_of_urgent_mail_once_and_at_most_once_a_gap() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let mut mail = waiting(&[]);
    arrive_urgent(&mut mail, &[NAVI], &[ARCH]);
    // idle: the nudge carries it, no line
    assert_eq!(mail.interject("s1", false, at(0), &timing), None);
    // working: one line, for the urgent message alone
    let urgent = mail.interject("s1", true, at(0), &timing).unwrap();
    assert_eq!(urgent.ids, [ARCH]);
    assert_eq!(urgent.text, urgent_line(ARCH, "arch"));
    mail.interjected("s1", &urgent.ids, at(0));
    // never the same id again
    assert_eq!(mail.interject("s1", true, at(500), &timing), None);
    assert_eq!(mail.urgent_wake(), None);

    // more inside the gap waits for its end, then goes as one line
    arrive_urgent(&mut mail, &[NAVI], &[ARCH, URGENT2]);
    assert_eq!(mail.interject("s1", true, at(30), &timing), None);
    assert_eq!(mail.urgent_wake(), Some(at(120)));
    arrive_urgent(&mut mail, &[NAVI], &[ARCH, URGENT2, URGENT3]);
    assert_eq!(mail.interject("s1", true, at(60), &timing), None);
    let urgent = mail.interject("s1", true, at(120), &timing).unwrap();
    assert_eq!(urgent.ids, [URGENT2, URGENT3]);
    assert_eq!(
        urgent.text,
        "[urgent mail from navi: \"Stop: 20261116005800-navi-maha.md\" (20261116005800-navi-maha); \
         urgent mail from macs: \"Stop: 20261116005900-macs-maha.md\" (20261116005900-macs-maha). \
         Read them now (fx-macromail read --new), then decide whether to change course before your next step.]"
    );
    mail.interjected("s1", &urgent.ids, at(120));
    assert_eq!(mail.urgent_wake(), None);
    // another session has a gap of its own
    assert!(mail.interject("s2", true, at(120), &timing).is_none());
}

#[test]
fn urgent_mail_a_nudge_has_named_gets_no_line() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[]);
    arrive_urgent(&mut mail, &[], &[ARCH]);
    assert!(mail.plan("s1", false, t0, &timing).is_some());
    mail.sent("s1", t0, &timing);
    // the nudged turn runs: the nudge covers it
    assert_eq!(mail.interject("s1", true, t0, &timing), None);
    // a subject or a sender unknown: left out
    let mut mail = waiting(&[]);
    mail.inboxes = vec![Inbox {
        path: "/m/maha".into(),
        address: Some("maha".into()),
        recipient: None,
        nominated: false,
        messages: vec![Message {
            id: "hand-made.md".into(),
            urgent: true,
            ..Message::default()
        }],
    }];
    mail.messages.insert(
        Key {
            microspace: "ms".into(),
            target: Target::New,
        },
        BTreeSet::from(["hand-made.md".to_owned()]),
    );
    let urgent = mail.interject("s1", true, t0, &timing).unwrap();
    assert_eq!(
        urgent.text,
        "[urgent mail (hand-made). Read it now (fx-macromail read --message hand-made), then decide whether to change course before your next step.]"
    );
}

#[test]
fn a_long_subject_is_cut_and_kept_on_one_line() {
    assert_eq!(short_subject("Stop:\n rows  10-40"), "Stop: rows 10-40");
    let long = "é".repeat(100);
    let short = short_subject(&long);
    assert_eq!(short.chars().count(), 80);
    assert!(short.ends_with('…'), "{short}");
    assert_eq!(short_subject(&"x".repeat(80)), "x".repeat(80));
}

#[test]
fn a_session_with_no_urgent_mail_gets_no_entry() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[]);
    arrive_urgent(&mut mail, &[NAVI], &[]);
    assert_eq!(mail.interject("s1", true, t0, &timing), None);
    assert!(mail.urgent.is_empty());
    // urgent mail while idle: still none until a line goes
    arrive_urgent(&mut mail, &[NAVI], &[ARCH]);
    assert_eq!(mail.interject("s1", false, t0, &timing), None);
    assert!(mail.urgent.is_empty());
    let urgent = mail.interject("s1", true, t0, &timing).unwrap();
    mail.interjected("s1", &urgent.ids, t0);
    assert!(mail.urgent.contains_key("s1"));
}

#[test]
fn a_rename_moves_each_key_of_the_conversation_and_no_other() {
    let key = |microspace: &str, id: &str| Key {
        microspace: microspace.into(),
        target: Target::Conversation(id.into()),
    };
    let renamed = format!("{OLD}-scratch");
    let mut mail = Mail::default();
    let ids: BTreeSet<String> = ["m1.md".to_owned()].into();
    for k in [key("ms", OLD), key("ms", NEW), key("other", OLD)] {
        mail.messages.insert(k.clone(), ids.clone());
        mail.stages
            .insert(k.clone(), Stage::Marked(Reason::NoAgent));
        mail.kept.insert(k.clone(), ids.clone());
        mail.raised.insert(k.clone(), (1, Instant::now()));
        mail.told.insert(k, (Reason::NoAgent, 1));
    }
    mail.renamed("ms", OLD, &renamed);
    let moved = key("ms", &renamed);
    for keys in [
        mail.messages.keys().cloned().collect::<Vec<_>>(),
        mail.stages.keys().cloned().collect(),
        mail.kept.keys().cloned().collect(),
        mail.raised.keys().cloned().collect(),
    ] {
        assert!(keys.contains(&moved), "{keys:?}");
        assert!(!keys.contains(&key("ms", OLD)), "{keys:?}");
        assert!(keys.contains(&key("ms", NEW)), "{keys:?}");
        assert!(keys.contains(&key("other", OLD)), "{keys:?}");
    }
    assert_eq!(mail.stages[&moved], Stage::Marked(Reason::NoAgent));
    // the clients were told of the old key: the next tell clears it
    assert!(mail.told.contains_key(&key("ms", OLD)));
    assert_eq!(mail.marks().get(&moved), Some(&(Reason::NoAgent, 1)));
}

/// 114029's timing: 90 seconds, and `arch/leadarch` 600
fn coord_timing() -> Timing {
    Timing {
        settle: secs(90),
        settle_by: BTreeMap::from([("arch/leadarch".to_owned(), secs(600))]),
        ..timing()
    }
}

#[test]
fn the_oldest_new_mail_waits_its_settle_busy_or_idle() {
    let (t0, timing) = (Instant::now(), coord_timing());
    let at = |seconds| t0 + secs(seconds);
    // busy: not at the turn's end, but once the oldest is 90 seconds old
    let mut mail = waiting(&[NAVI]);
    mail.note_seen(at(0));
    assert_eq!(mail.plan("s1", false, at(30), &timing), None);
    assert_eq!(wake(&mail), Some(at(90)));
    // more mail doesn't push it back
    arrive(&mut mail, &[NAVI, MACS1]);
    mail.note_seen(at(60));
    assert_eq!(mail.plan("s1", false, at(60), &timing), None);
    assert_eq!(wake(&mail), Some(at(90)));
    let text = mail.plan("s1", false, at(90), &timing).unwrap();
    assert!(text.starts_with("check your macromail: 2 new (navi, macs)"), "{text}");
    // idle the same: and mail that waited through a turn goes as it ends
    let mut mail = waiting(&[NAVI]);
    mail.note_seen(at(0));
    assert_eq!(mail.plan("s1", true, at(10), &timing), None);
    assert_eq!(wake(&mail), Some(at(90)));
    let mut mail = waiting(&[NAVI]);
    mail.note_seen(at(0));
    assert!(mail.plan("s1", true, at(200), &timing).is_some());
}

#[test]
fn an_address_has_its_own_wait() {
    let (t0, timing) = (Instant::now(), coord_timing());
    let at = |seconds| t0 + secs(seconds);
    assert_eq!(timing.settle_for(Some("arch/leadarch")), secs(600));
    assert_eq!(timing.settle_for(Some("arch/coord-code")), secs(90));
    assert_eq!(timing.settle_for(None), secs(90));
    let mut mail = waiting(&[NAVI]);
    mail.note_seen(at(0));
    let lead = Some("arch/leadarch");
    assert_eq!(mail.plan_for("s1", lead, true, at(90), &timing), None);
    assert_eq!(wake(&mail), Some(at(600)));
    assert!(mail.plan_for("s1", lead, true, at(600), &timing).is_some());
    // another address: the macrospace's wait
    let mut mail = waiting(&[NAVI]);
    mail.note_seen(at(0));
    assert!(mail
        .plan_for("s1", Some("arch/coord-code"), true, at(90), &timing)
        .is_some());
}

#[test]
fn urgent_mail_is_nudged_at_once_whatever_the_wait() {
    let (t0, timing) = (Instant::now(), coord_timing());
    for idle in [true, false] {
        let mut mail = waiting(&[]);
        arrive_urgent(&mut mail, &[NAVI], &[ARCH]);
        mail.note_seen(t0);
        let text = mail
            .plan_for("s1", Some("arch/leadarch"), idle, t0, &timing)
            .unwrap();
        // the mail waiting with it goes too
        assert!(
            text.starts_with(&format!("{PROMPT}: 2 new (1 urgent from arch; navi)")),
            "{text}"
        );
    }
}

#[test]
fn a_nudge_that_went_says_how_many_and_how_old_the_oldest() {
    let (t0, timing) = (Instant::now(), coord_timing());
    let at = |seconds| t0 + secs(seconds);
    let mut mail = waiting(&[NAVI]);
    mail.note_seen(at(0));
    arrive(&mut mail, &[NAVI, MACS1]);
    mail.note_seen(at(30));
    assert!(mail.plan("s1", true, at(100), &timing).is_some());
    assert_eq!(
        mail.sent("s1", at(100), &timing),
        Sent {
            named: vec![
                "20261116005438-navi-maha (navi, normal)".into(),
                "20261116005500-macs-maha (macs, normal)".into(),
            ],
            kinds: vec!["normal", "normal"],
            urgent: 0,
            normal: 2,
            low: 0,
            carried: 0,
            oldest: Some(secs(100)),
        }
    );
    // a message never reported has no age
    let mut mail = waiting(&[NAVI]);
    let sent = mail.sent("s1", at(0), &timing);
    assert_eq!(
        sent,
        Sent {
            named: vec!["20261116005438-navi-maha (navi, normal)".into()],
            kinds: vec!["normal"],
            urgent: 0,
            normal: 1,
            low: 0,
            carried: 0,
            oldest: None,
        }
    );
    // the log's line names each message with its sender and priority (084046)
    assert_eq!(
        sent.line("arch/leadarch"),
        "mail nudge to arch/leadarch: 1 message (0 urgent, 1 normal, 0 low): 20261116005438-navi-maha (navi, normal)"
    );
    let sent = Sent {
        named: vec![],
        kinds: vec![],
        urgent: 1,
        normal: 1,
        low: 1,
        carried: 0,
        oldest: Some(Duration::from_millis(612_400)),
    };
    assert_eq!(sent.count(), 3);
    assert_eq!(
        sent.line("arch/coord-code"),
        "mail nudge to arch/coord-code: 3 messages (1 urgent, 1 normal, 1 low), the oldest 612s old"
    );
    let sent = Sent { carried: 2, ..sent };
    assert_eq!(
        sent.line("arch/coord-code"),
        "mail nudge to arch/coord-code: 3 messages (1 urgent, 1 normal, 1 low), the oldest 612s old; 2 carried"
    );
}

#[test]
fn a_nudge_line_names_each_message_with_sender_and_priority() {
    let (t0, timing) = (Instant::now(), coord_timing());
    let mut mail = waiting(&[]);
    arrive_as(
        &mut mail,
        &[NAVI, MACS1, "20261116005600-odd.md"],
        &[MACS1],
        &["20261116005600-odd.md"],
    );
    mail.note_seen(t0);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    let line = mail.sent("s1", t0, &timing).line("arch/leadarch");
    assert!(line.contains("20261116005438-navi-maha (navi, normal)"), "{line}");
    assert!(line.contains("20261116005500-macs-maha (macs, urgent)"), "{line}");
    // an id of another shape has no sender, and no failure
    assert!(line.contains("20261116005600-odd (?, low)"), "{line}");
}

#[test]
fn a_nudge_line_caps_the_names_it_lists() {
    let sent = Sent {
        named: (0..23).map(|n| format!("m{n} (a, low)")).collect(),
        kinds: vec!["low"; 23],
        urgent: 0,
        normal: 0,
        low: 23,
        carried: 0,
        oldest: None,
    };
    let line = sent.line("x/y");
    assert!(line.contains("m19 (a, low)"), "{line}");
    assert!(!line.contains("m20 ("), "{line}");
    assert!(line.ends_with("; and 3 more"), "{line}");
}

// mail in the prompt (135945): the nudge carries the ids that fit

/// `waiting(ids)`, its inbox a real folder holding each message's file,
/// `size` bytes, and `s1`'s MICA reading its mail itself
fn carrying(ids: &[&str], size: usize) -> (tempfile::TempDir, Mail) {
    let root = tempfile::tempdir().unwrap();
    let inbox = root.path().join(".microspace/mail/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    for id in ids {
        std::fs::write(inbox.join(id), "x".repeat(size)).unwrap();
    }
    let mut mail = waiting(ids);
    mail.inboxes[0].path = root.path().display().to_string();
    mail.carries.insert("s1".into());
    (root, mail)
}

#[test]
fn a_nudge_carries_the_oldest_mail_that_fits_12_kb() {
    let (_root, mut mail) = carrying(&[ARCH, MACS2, NAVI, MACS1], 4 * 1024);
    assert_eq!(mail.carry("s1"), [NAVI, MACS1, MACS2]);
    // what the agent read is not carried again
    read(&mut mail, NAVI);
    assert_eq!(mail.carry("s1"), [MACS1, MACS2, ARCH]);
    // one past the cap stops it there, though a later one would fit
    let (root, mut mail) = carrying(&[NAVI, MACS1, MACS2], 5 * 1024);
    std::fs::write(
        root.path().join(".microspace/mail/inbox").join(MACS2),
        "x",
    )
    .unwrap();
    assert_eq!(mail.carry("s1"), [NAVI, MACS1, MACS2]);
    std::fs::write(
        root.path().join(".microspace/mail/inbox").join(MACS1),
        "x".repeat(8 * 1024),
    )
    .unwrap();
    assert_eq!(mail.carry("s1"), [NAVI]);
    // a message whose file is gone is left out
    std::fs::remove_file(root.path().join(".microspace/mail/inbox").join(NAVI)).unwrap();
    assert_eq!(mail.carry("s1"), [MACS1, MACS2]);
    // an older MICA's nudge carries nothing
    mail.carries.clear();
    assert_eq!(mail.carry("s1"), Vec::<String>::new());
}

#[test]
fn a_normal_end_counts_the_carried_mail_handled_and_nudges_the_rest_at_once() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let (_root, mut mail) = carrying(&[NAVI, MACS1, MACS2], 5 * 1024);
    assert!(mail.plan("s1", true, at(3), &timing).is_none());
    assert!(mail.plan("s1", true, at(6), &timing).is_some());
    let carried = mail.carry("s1");
    assert_eq!(carried, [NAVI, MACS1]);
    let sent = mail.sent_carrying("s1", &carried, at(6), &timing);
    assert_eq!((sent.count(), sent.carried), (3, 2));
    // the turn ends normally, the agent having run no mail command: the
    // carried two are handled, and the third is nudged at once
    let text = mail.plan("s1", true, at(20), &timing).unwrap();
    assert!(text.contains("1 waiting"), "{text}");
    let handled = &mail.nudges["s1"].handled;
    assert!(handled.contains(NAVI) && handled.contains(MACS1));
    assert!(!handled.contains(MACS2));
    assert_eq!(mail.carry("s1"), [MACS2]);
    // that one carried too: nothing more, ever
    mail.sent_carrying("s1", &[MACS2.to_owned()], at(20), &timing);
    for later in [21, 100, 5000] {
        assert_eq!(mail.plan("s1", true, at(later), &timing), None);
        assert_eq!(wake(&mail), None);
    }
}

#[test]
fn a_nudge_that_carries_mail_says_it_is_in_the_turn_and_one_that_doesnt_says_read_it() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let (_root, mut mail) = carrying(&[NAVI], 10);
    mail.note_seen(t0);
    let text = mail.plan("s1", true, at(6), &timing).unwrap();
    assert!(text.ends_with(INSTRUCTION_CARRIED), "{text}");
    assert!(!text.contains("read them all"), "{text}");
    // an older MICA's carries nothing: the agent reads it
    let (_root, mut mail) = carrying(&[NAVI], 10);
    mail.carries.clear();
    mail.note_seen(t0);
    let text = mail.plan("s1", true, at(6), &timing).unwrap();
    assert!(text.ends_with(INSTRUCTION), "{text}");
}

#[test]
fn carried_mail_kept_after_its_turn_is_never_raised_after_the_agent_exits() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let (_root, mut mail) = carrying(&[NAVI], 10);
    let key = mail.messages.keys().next().unwrap().clone();
    mail.note_seen(t0);
    assert!(mail.plan("s1", true, at(6), &timing).is_some());
    let carried = mail.carry("s1");
    mail.sent_carrying("s1", &carried, at(6), &timing);
    // the turn ends normally; the agent kept the message, so it waits on
    assert_eq!(mail.plan("s1", true, at(10), &timing), None);
    assert!(mail.kept[&key].contains(NAVI));
    // the agent exits: its key finds no agent, and is never raised for it
    mail.nudges.remove("s1");
    mail.stages
        .insert(key.clone(), Stage::Marked(Reason::NoAgent));
    mail.note_seen(at(20));
    assert_eq!(mail.stale_wake(&timing), None);
    assert!(mail.stale_keys(at(100_000), &timing).is_empty());
}

#[test]
fn a_cut_off_turn_counts_none_of_the_carried_mail() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let (_root, mut mail) = carrying(&[NAVI, MACS1], 10);
    assert!(mail.plan("s1", true, at(3), &timing).is_none());
    assert!(mail.plan("s1", true, at(6), &timing).is_some());
    let carried = mail.carry("s1");
    mail.sent_carrying("s1", &carried, at(10), &timing);
    mail.nudges.get_mut("s1").unwrap().failed();
    // a failed nudge, as before: nothing handled, the backoff's wait
    assert_eq!(mail.plan("s1", true, at(20), &timing), None);
    assert_eq!(wake(&mail), Some(at(80)));
    assert!(mail.nudges["s1"].handled.is_empty());
    assert_eq!(mail.carry("s1"), [NAVI, MACS1]);
}

#[test]
fn a_nudge_counts_each_kind_it_carried() {
    let (t0, timing) = (Instant::now(), timing());
    let mut mail = waiting(&[]);
    arrive_as(&mut mail, &[NAVI, MACS1], &[ARCH], &[MACS2]);
    mail.note_seen(t0);
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    let sent = mail.sent("s1", t0, &timing);
    assert_eq!((sent.urgent, sent.normal, sent.low), (1, 2, 1));
}

// the low kind (145030, 075434): it waits for the next nudge, at most its ceiling

#[test]
fn the_mover_reports_low_mail() {
    let line = json!({"type":"microboxes","microboxes":[{"path":"/m/a","inbox_messages":[
        {"id":"m1.md","low":true},{"id":"m2.md","low":false},{"id":"m3.md"}]}]});
    let inboxes = report(&line).unwrap();
    let low: Vec<bool> = inboxes[0].messages.iter().map(|message| message.low).collect();
    assert_eq!(low, [true, false, false]);
}

#[test]
fn normal_mail_goes_after_three_seconds_by_default() {
    let timing = Timing::default();
    assert_eq!((timing.settle, timing.low_max), (secs(3), secs(900)));
}

#[test]
fn low_mail_first_seen_comes_from_its_id_so_a_restart_keeps_its_wait() {
    let (t0, timing) = (Instant::now(), Timing { low_max: secs(900), ..timing() });
    let made = created(NAVI).unwrap();
    // 14 minutes old when first seen: due 1 minute later
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    mail.note_seen_aged(t0, Some((made + 14 * 60, secs(900))));
    assert_eq!(mail.plan("s1", true, t0 + secs(59), &timing), None);
    assert!(mail.plan("s1", true, t0 + secs(60), &timing).is_some());
    // older than the ceiling: due at once
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    mail.note_seen_aged(t0, Some((made + 3 * 3600, secs(900))));
    assert!(mail.plan("s1", true, t0, &timing).is_some());
    // stamped in the future: seen now
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    mail.note_seen_aged(t0, Some((made - 60, secs(900))));
    assert_eq!(mail.first_seen[NAVI], t0);
    // low and urgent: seen now
    let mut mail = waiting(&[]);
    arrive_as(&mut mail, &[], &[NAVI], &[NAVI]);
    mail.note_seen_aged(t0, Some((made + 14 * 60, secs(900))));
    assert_eq!(mail.first_seen[NAVI], t0);
}

#[test]
fn normal_mail_is_seen_now_however_old_its_id() {
    let (t0, timing) = (Instant::now(), timing());
    let made = created(NAVI).unwrap();
    let mut mail = waiting(&[]);
    arrive(&mut mail, &[NAVI]);
    mail.note_seen_aged(t0, Some((made + 20, secs(900))));
    assert_eq!(mail.first_seen[NAVI], t0);
    assert_eq!(mail.plan("s1", true, t0 + secs(2), &timing), None);
    assert!(mail.plan("s1", true, t0 + secs(3), &timing).is_some());
}

#[test]
fn low_mail_waits_for_its_ceiling_and_new_low_mail_does_not_move_it() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    mail.note_seen(at(0));
    assert_eq!(mail.plan("s1", true, at(10), &timing), None);
    assert_eq!(wake(&mail), Some(at(180)));
    // more low mail at 60: the ceiling is the oldest's
    arrive_low(&mut mail, &[], &[NAVI, MACS1]);
    mail.note_seen(at(60));
    assert_eq!(mail.plan("s1", true, at(179), &timing), None);
    assert_eq!(wake(&mail), Some(at(180)));
    let text = mail.plan("s1", true, at(180), &timing).unwrap();
    assert!(text.starts_with("check your macromail: 2 new (navi, macs)"), "{text}");
}

#[test]
fn low_mail_goes_at_its_ceiling_however_busy_the_inbox() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let mut mail = waiting(&[]);
    let mut low = vec![];
    for (seconds, id) in [(0, NAVI), (60, MACS1), (120, MACS2), (170, ARCH)] {
        low.push(id);
        arrive_low(&mut mail, &[], &low);
        mail.note_seen(at(seconds));
        assert_eq!(mail.plan("s1", true, at(seconds), &timing), None);
    }
    // the ceiling is 180 from the oldest
    assert_eq!(wake(&mail), Some(at(180)));
    let text = mail.plan("s1", true, at(180), &timing).unwrap();
    assert!(text.starts_with("check your macromail: 4 new"), "{text}");
}

#[test]
fn low_mail_rides_with_a_normal_nudge() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    mail.note_seen(at(0));
    assert_eq!(mail.plan("s1", true, at(5), &timing), None);
    assert_eq!(wake(&mail), Some(at(180)));
    // normal mail at 10: due at 13, and the low goes with it
    arrive_low(&mut mail, &[MACS1], &[NAVI]);
    mail.note_seen(at(10));
    assert_eq!(mail.plan("s1", true, at(11), &timing), None);
    assert_eq!(wake(&mail), Some(at(13)));
    let text = mail.plan("s1", true, at(13), &timing).unwrap();
    assert!(text.starts_with("check your macromail: 2 new (navi, macs)"), "{text}");
    let sent = mail.sent("s1", at(13), &timing);
    assert_eq!((sent.normal, sent.low), (1, 1));
}

#[test]
fn an_addresss_own_wait_holds_both_kinds() {
    let (t0, timing) = (Instant::now(), coord_timing());
    let at = |seconds| t0 + secs(seconds);
    let lead = Some("arch/leadarch");
    for (normal, low) in [(&[NAVI][..], &[][..]), (&[][..], &[NAVI][..])] {
        let mut mail = waiting(&[]);
        arrive_low(&mut mail, normal, low);
        mail.note_seen(at(0));
        // not at low's ceiling, nor at normal's wait: at its own
        assert_eq!(mail.plan_for("s1", lead, true, at(180), &timing), None);
        assert_eq!(wake(&mail), Some(at(600)));
        assert!(mail.plan_for("s1", lead, true, at(600), &timing).is_some());
    }
}

#[test]
fn a_busy_agent_gets_no_nudge_for_low_mail_before_it_is_due() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    mail.note_seen(at(0));
    for seconds in [0, 30, 179] {
        assert_eq!(mail.plan("s1", false, at(seconds), &timing), None);
    }
    assert_eq!(wake(&mail), Some(at(180)));
    // due: the nudge waits on its queue for the turn's end
    assert!(mail.plan("s1", false, at(180), &timing).is_some());
}

#[test]
fn a_message_with_no_report_waits_from_when_it_was_first_looked_at() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    assert_eq!(mail.plan("s1", true, at(20), &timing), None);
    assert_eq!(mail.plan("s1", true, at(50), &timing), None);
    assert_eq!(wake(&mail), Some(at(200)));
}

#[test]
fn low_mail_holds_an_inactive_agent_until_its_ceiling_and_never_with_normal_mail() {
    let (t0, timing) = (Instant::now(), timing());
    let at = |seconds| t0 + secs(seconds);
    let key = Key {
        microspace: "ms".into(),
        target: Target::New,
    };
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    mail.note_seen(at(0));
    assert!(mail.low_held(&key, at(179), &timing));
    assert!(!mail.low_held(&key, at(180), &timing));
    // one normal message among the low is never held
    arrive_low(&mut mail, &[MACS1], &[NAVI]);
    mail.note_seen(at(1));
    assert!(!mail.low_held(&key, at(2), &timing));
}

#[test]
fn kept_low_mail_comes_back_after_the_repeat_once_past_its_ceiling() {
    let (t0, mut timing) = (Instant::now(), timing());
    timing.repeat = secs(60);
    let at = |seconds| t0 + secs(seconds);
    let mut mail = waiting(&[]);
    arrive_low(&mut mail, &[], &[NAVI]);
    mail.note_seen(at(0));
    // nudged at the ceiling, the agent reads it and keeps it
    assert!(mail.plan("s1", true, at(180), &timing).is_some());
    mail.sent("s1", at(180), &timing);
    read(&mut mail, NAVI);
    assert_eq!(mail.plan("s1", true, at(181), &timing), None);
    // it comes back after the repeat, past its ceiling
    assert!(mail.plan("s1", true, at(241), &timing).is_some());
}

#[test]
fn a_stopped_agents_own_handled_mail_raises_no_mark_but_new_mail_does() {
    let mut mail = Mail::default();
    let key = Key {
        microspace: "ms".into(),
        target: Target::Conversation(OLD.into()),
    };
    let ids = |ids: &[&str]| -> BTreeSet<String> { ids.iter().map(|&id| id.to_owned()).collect() };
    mail.messages.insert(key.clone(), ids(&["m1"]));
    mail.stages.insert(key.clone(), Stage::Posted("s1".into()));
    mail.nudges
        .entry("s1".into())
        .or_default()
        .handled
        .insert("m1".into());
    // a guard, not a known gap: every handled id is already kept, but if one
    // were not, `keep_handled` folds it (015351)
    assert!(mail.kept.is_empty());
    mail.keep_handled("s1");
    assert_eq!(mail.kept.get(&key), Some(&ids(&["m1"])));
    mail.nudges.remove("s1");
    mail.stages
        .insert(key.clone(), Stage::Marked(Reason::Stopped));
    assert!(mail.marks().is_empty());
    // mail it never handled shows the mark again
    mail.messages.insert(key.clone(), ids(&["m1", "m2"]));
    assert_eq!(mail.marks().get(&key), Some(&(Reason::Stopped, 2)));
}

#[test]
fn the_wake_held_line_gives_the_wait_the_merge_and_each_class() {
    let sent = Sent {
        named: vec![
            "a (x, normal)".into(),
            "b (y, low)".into(),
            "c (z, urgent)".into(),
        ],
        kinds: vec!["normal", "low", "urgent"],
        urgent: 1,
        normal: 1,
        low: 1,
        carried: 0,
        oldest: Some(Duration::from_millis(61_250)),
    };
    assert_eq!(
        sent.wake_held_line("arch/coord-code"),
        "wake-held arch/coord-code: wait 61250 ms, 3 mails merged, classes normal,low,urgent"
    );
}
