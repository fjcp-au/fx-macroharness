//! Phone notifications through the hub: `push-register`, `focus` and
//! `on-screen`, and the pushes a fake pusher is handed.
//!
//! The tests that read or make the credentials file are named `outside_`:
//! MICA's sandbox denies making a `secrets` folder anywhere, even in a
//! temporary folder

use super::*;
use macroharness_push::{Device, Done, Environment, Message, Outcome, Push, Pusher};
use macroharness_sessions::secrets::Credentials;
use macroharness_sessions::viewer::Remembered;
use macroharness_wire::wire::Decision;

pub(super) const PHONE: &str = "a1b2c3d4e5f60718";
const PAD: &str = "ffeeddccbbaa9988";

/// records each push, and answers as told (`Sent` by default)
#[derive(Clone, Default)]
pub(super) struct FakePusher {
    pushes: Arc<Mutex<Vec<Push>>>,
    pub(super) gone: Arc<AtomicBool>,
}

impl Pusher for FakePusher {
    fn push(&mut self, push: Push, done: Done) {
        self.pushes.lock().unwrap().push(push);
        done(if self.gone.load(Ordering::SeqCst) {
            Outcome::Gone
        } else {
            Outcome::Sent
        });
    }
}

impl FakePusher {
    /// the pushes so far, taken
    pub(super) fn take(&self) -> Vec<Push> {
        std::mem::take(&mut *self.pushes.lock().unwrap())
    }
}

/// a rig whose macrospace keeps state, its summaries never held back
pub(super) fn push_rig() -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    Rig::over(root, |settings| settings.summary_interval = Duration::ZERO)
}

impl Watcher {
    /// everything sent so far handled: a ping's pong, past any other line
    pub(super) fn settle(&self) {
        self.send(json!({"type":"ping","req":"settle"}));
        while self.line()
            != (Outbound::Pong {
                req: Some("settle".into()),
            })
        {}
    }

    pub(super) fn register(&self, token: &str, environment: &str) {
        self.send(
            json!({"type":"push-register","req":"p","token":token,"environment":environment}),
        );
        assert_eq!(
            self.next(),
            Outbound::PushRegistered {
                req: Some("p".into())
            }
        );
    }

    /// registered as a phone that offers the quiet end alert
    fn register_ended_alert(&self, token: &str) {
        self.send(json!({"type":"push-register","req":"p","token":token,
            "environment":"sandbox","features":["ended-alert"]}));
        assert_eq!(
            self.next(),
            Outbound::PushRegistered {
                req: Some("p".into())
            }
        );
    }

    fn focus_on(&self, session: Option<&str>) {
        let request = match session {
            Some(session) => json!({"type":"focus","req":"f","session":session}),
            None => json!({"type":"focus","req":"f"}),
        };
        self.send(request);
        assert_eq!(
            self.next(),
            Outbound::Focused {
                req: Some("f".into()),
                session: session.map(str::to_owned),
            }
        );
    }

    /// the focus moves, and everything it set off is handled (lines read
    /// past, none checked)
    pub(super) fn focus_settled(&self, session: Option<&str>) {
        let request = match session {
            Some(session) => json!({"type":"focus","req":"f","session":session}),
            None => json!({"type":"focus","req":"f"}),
        };
        self.send(request);
        self.settle();
    }

    /// the session's next summary, past any other line
    fn summary_of(&self, session: &str) -> Value {
        loop {
            if let Outbound::SessionUpdated {
                session: updated,
                summary,
            } = self.line()
            {
                if updated == session {
                    return summary;
                }
            }
        }
    }
}

/// the phones the credentials file keeps; the state file never holds one
fn devices(rig: &Rig) -> Vec<Device> {
    let state = std::fs::read_to_string(Remembered::file(rig.root.path())).unwrap_or_default();
    assert!(!state.contains("devices"), "{state}");
    assert!(
        !state.contains(PHONE) && !state.contains(PAD),
        "a token in the state file"
    );
    Credentials::read(rig.root.path()).unwrap().devices
}

fn alert_text(push: &Push) -> &str {
    match &push.message {
        Message::Alert { text, .. } => text,
        _ => panic!("not an alert: {push:?}"),
    }
}

#[test]
fn outside_a_phone_registered_is_kept_across_harnesses_until_it_unregisters() {
    let rig = push_rig();
    let a = rig.client();
    // a token is the device token's hex digits, kept lower-cased
    a.register(&PHONE.to_uppercase(), "sandbox");
    a.register(PAD, "production");
    a.register(PAD, "sandbox");
    let phone = Device::new(PHONE.into(), Environment::Sandbox);
    let pad = Device::new(PAD.into(), Environment::Sandbox);
    assert_eq!(devices(&rig), [phone.clone(), pad.clone()], "one each");

    for bad in [
        json!({"type":"push-register","req":"x","token":"not hex","environment":"sandbox"}),
        json!({"type":"push-register","req":"x","token":"","environment":"sandbox"}),
        json!({"type":"push-register","req":"x","token":PHONE,"environment":"staging"}),
    ] {
        a.send(bad);
        assert!(
            matches!(a.next(), Outbound::Error { req: Some(req), .. } if req == "x"),
            "refused"
        );
    }

    // the next harness has them still
    drop(a);
    let root = rig.shutdown_keeping_root();
    let rig = Rig::over(root, |_| {});
    let a = rig.client();
    let (_, mica) = rig.start(&a);
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    let pushed: Vec<Device> = rig
        .pusher
        .take()
        .into_iter()
        .map(|push| push.device)
        .collect();
    assert_eq!(pushed, [phone, pad.clone()]);

    a.send(json!({"type":"push-unregister","req":"u","token":PHONE}));
    assert_eq!(
        a.next(),
        Outbound::PushUnregistered {
            req: Some("u".into())
        }
    );
    assert_eq!(devices(&rig), [pad]);
}

#[test]
fn focus_puts_a_session_on_screen_until_it_moves_or_the_client_goes() {
    let rig = push_rig();
    let (a, b) = (rig.client(), rig.client());
    let (session, _) = rig.start(&a);
    b.next();

    let starting = json!({"status": "starting"});
    let on_screen = json!({"on-screen": true, "status": "starting"});
    b.focus_on(Some(&session));
    assert_eq!(a.summary_of(&session), on_screen);
    b.focus_on(None);
    assert_eq!(a.summary_of(&session), starting);

    // a client that drops loses its focus at once, grace period or not
    b.focus_on(Some(&session));
    assert_eq!(a.summary_of(&session), on_screen);
    b.0.input.lose();
    assert_eq!(a.summary_of(&session), starting);

    // and so does one that leaves
    a.focus_on(Some(&session));
    let c = rig.client();
    c.focus_on(Some(&session));
    a.summary_of(&session);
    c.0.input.close();
    a.settle();
    a.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = a.next() else {
        panic!("not sessions")
    };
    assert_eq!(
        sessions[0].summary,
        Some(on_screen),
        "a's still"
    );

    a.send(json!({"type":"focus","req":"f","session":"s99"}));
    assert_eq!(
        a.next(),
        Outbound::Error {
            req: Some("f".into()),
            session: Some("s99".into()),
            message: "no session s99".into(),
            reason: None,
            file_agent: None,
        }
    );
}

#[test]
fn an_ask_alerts_every_phone_once_and_its_end_takes_the_badge_down() {
    let rig = push_rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    a.register(PAD, "production");
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":"2026-11-05-100000+1100"}));
    mica.says(json!({"type":"title","activity":"working"}));
    a.settle();
    assert!(rig.pusher.take().is_empty(), "working asks nothing");

    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    // MICA's title saying it works changes nothing: the gate is still open
    mica.says(json!({"type":"title","activity":"working"}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 2, "one per phone, once: {pushes:?}");
    let push = &pushes[0];
    assert_eq!(
        push.message,
        Message::Alert {
            text: "tabs needs your approval: run-shell-unsandboxed `ls`".into(),
            collapse_id: session.clone(),
            category: Some("approval".into()),
        }
    );
    assert_eq!(push.badge, 1);
    assert_eq!(push.thread_id, rig.root.path().display().to_string());
    let ask = push.custom["ask"]
        .as_str()
        .expect("the ask's id")
        .to_owned();
    assert_eq!(
        push.custom,
        json!({
            "harness": {"root": rig.root.path().display().to_string()},
            "session": session,
            "kind": "agent",
            "location": "ms",
            "conversation": "2026-11-05-100000+1100",
            "ask": ask,
        })
    );
    assert_eq!(pushes[1].device.token, PAD);

    // answered: a background push takes the badge down
    a.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 2);
    assert_eq!(pushes[0].message, Message::Background);
    assert_eq!(pushes[0].badge, 0);
    assert_eq!(pushes[0].custom["ended"], json!(true));

    // a question, then the session stopped
    mica.says(json!({"type":"reply","request":"which?"}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(alert_text(&pushes[0]), "tabs has a question");
    let Message::Alert { category, .. } = &pushes[0].message else {
        panic!("an alert")
    };
    assert_eq!(
        category.as_deref(),
        Some("question"),
        "no actions, but its dismissal is told"
    );
    assert_ne!(pushes[0].custom["ask"], json!(ask), "an ask of its own");
    a.send(json!({"type":"stop","session":session}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 2);
    assert!(pushes
        .iter()
        .all(|push| push.message == Message::Background));
}

#[test]
fn a_session_on_screen_on_a_phone_alerts_no_phone() {
    let rig = push_rig();
    let (a, b) = (rig.client(), rig.client());
    let (session, mica) = rig.start(&a);
    b.next();
    b.register(PHONE, "sandbox");
    b.focus_settled(Some(&session));
    mica.says(json!({"type":"reply","request":"which?"}));
    a.settle();
    assert!(rig.pusher.take().is_empty());

    // the ask began on screen: moving away later doesn't push it
    b.focus_settled(None);
    a.settle();
    assert!(rig.pusher.take().is_empty());
    // its end still sets the badge
    a.send(json!({"type":"input","session":session,"payload":{"type":"answer","text":"main"}}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].message, Message::Background);
}

#[test]
fn a_mac_windows_focus_never_silences_a_phone_push() {
    let rig = push_rig();
    let (mac, phone) = (rig.client(), rig.client());
    let (session, mica) = rig.start(&mac);
    phone.next();
    phone.register(PHONE, "sandbox");
    mac.focus_settled(Some(&session));
    mica.says(json!({"type":"reply","request":"which?"}));
    mac.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(alert_text(&pushes[0]), "ms has a question");
}

#[test]
fn macromail_holding_mail_alerts_once_named_by_its_folder() {
    let rig = push_rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    a.send(json!({"type":"start","kind":"mover","location":"."}));
    assert!(matches!(a.next(), Outbound::Started { .. }));
    let mover = rig.fake(0);
    mover.says(json!({"type":"held","id":"m1.md"}));
    mover.says(json!({"type":"held","id":"m2.md"}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "one push while it holds: {pushes:?}");
    assert_eq!(alert_text(&pushes[0]), "Macromail is holding a message");
    assert_eq!(category_of(&pushes[0]).as_deref(), Some("question"));
    assert_eq!(pushes[0].custom["ask"], "held", "for its dismissal");
    // nothing to decide
    a.send(json!({"type":"decide","req":"x","session":"s1","ask":"held","decision":"approve"}));
    assert_eq!(a.error(), "this session asks for no approvals");
    mover.says(json!({"type":"delivered","id":"m1.md"}));
    mover.says(json!({"type":"delivered","id":"m2.md"}));
    a.settle();
    assert_eq!(rig.pusher.take()[0].message, Message::Background);

    // an agent with no title yet is named by its folder
    let (_, mica) = rig.start(&a);
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    assert_eq!(
        alert_text(&rig.pusher.take()[0]),
        "ms needs your approval: run-shell-unsandboxed `ls`"
    );
}

fn quiet(text: &str, session: &str) -> Message {
    Message::Quiet {
        text: text.into(),
        collapse_id: session.into(),
    }
}

#[test]
fn outside_an_ended_ask_is_a_quiet_alert_where_the_phone_offers_it_saying_where_it_was_answered() {
    let rig = push_rig();
    let a = rig.client();
    // a Mac over the tailnet: remote, but no phone
    let other_mac = rig.remote();
    // the phone's app stays connected (in the background, as like as not)
    let app = rig.remote();
    app.register_ended_alert(PHONE);
    assert!(devices(&rig)[0].offers(macroharness_push::ENDED_ALERT));
    let pad = rig.remote();
    pad.register(PAD, "sandbox");
    let (session, mica) = rig.start(&a);

    // answered on the Mac
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    assert_eq!(rig.pusher.take().len(), 2);
    a.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes[0].device.token, PHONE);
    assert_eq!(pushes[0].message, quiet("Answered on the Mac", &session));
    assert_eq!(pushes[0].badge, 0);
    assert_eq!(pushes[0].custom["ended"], json!(true));
    assert_eq!(pushes[1].message, Message::Background, "no ended-alert");

    // answered on the other Mac: remote, but it registered no phone
    other_mac.settle();
    other_mac.attach(&session);
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: pwd","detail":""}));
    a.settle();
    rig.pusher.take();
    other_mac
        .send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    other_mac.settle();
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes[0].message, quiet("Answered on the Mac", &session));

    // answered on the iPhone, by `decide`
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: rm x","detail":""}));
    a.settle();
    let ask = ask_of(&rig.pusher.take()[0]);
    app.settle();
    app.send(json!({"type":"decide","session":session,"ask":ask,"decision":"approve"}));
    assert!(matches!(app.next(), Outbound::Decided { .. }));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes[0].message, quiet("Answered on the iPhone", &session));

    // gone with nobody's answer
    mica.says(json!({"type":"reply","request":"which?"}));
    a.settle();
    rig.pusher.take();
    a.send(json!({"type":"stop","session":session}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes[0].message, quiet("Ended", &session));
}

#[test]
fn an_ended_ask_is_a_background_push_to_a_phone_not_alerted_for_it() {
    let rig = push_rig();
    let (a, b) = (rig.client(), rig.client());
    let app = rig.remote();
    app.register_ended_alert(PHONE);
    let (session, mica) = rig.start(&a);
    b.next();

    // an ask that began on the phone's screen alerted no phone
    app.focus_settled(Some(&session));
    mica.says(json!({"type":"reply","request":"which now?"}));
    a.settle();
    assert!(rig.pusher.take().is_empty());
    app.focus_settled(None);
    a.send(json!({"type":"input","session":session,"payload":{"type":"answer","text":"dev"}}));
    a.settle();
    assert_eq!(rig.pusher.take()[0].message, Message::Background);
}

/// a rig with its audit log at `log`, a macrospace that keeps phones,
/// summaries never held back, and an open ask reminded `after` it began
fn reminding_rig(log: &Path, after: Duration) -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let log = log.to_owned();
    Rig::over(root, move |settings| {
        settings.audit_dir = Some(log);
        settings.stop_timeout = Duration::from_millis(50);
        settings.summary_interval = Duration::ZERO;
        settings.ask_reminder = after;
    })
}

#[test]
fn an_ask_still_open_after_its_wait_alerts_every_phone_once_more_even_on_screen() {
    let log = tempfile::tempdir().unwrap();
    let rig = reminding_rig(log.path(), Duration::from_secs(1));
    let mac = rig.client();
    let app = rig.remote();
    app.register_ended_alert(PHONE);
    let (session, mica) = rig.start(&mac);
    super::audit::announce(&mica, &mac);
    // the phone says the session is on screen, though nobody looks at it
    app.focus_settled(Some(&session));
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    mac.settle();
    assert!(rig.pusher.take().is_empty(), "on screen: no first alert");

    wait_for("the reminder", || !rig.pusher.pushes.lock().unwrap().is_empty());
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "one per phone: {pushes:?}");
    assert_eq!(pushes[0].device.token, PHONE);
    assert_eq!(
        pushes[0].message,
        Message::Alert {
            text: "tabs needs your approval: run-shell-unsandboxed `ls`".into(),
            collapse_id: session.clone(),
            category: Some("approval".into()),
        },
        "the same alert, so Approve and Deny still answer it"
    );
    assert_eq!(pushes[0].badge, 1);
    let ask = ask_of(&pushes[0]);

    // once only
    thread::sleep(Duration::from_millis(1500));
    mac.settle();
    assert!(rig.pusher.take().is_empty(), "one reminder per ask");

    // answered on the Mac: the reminded phone hears where
    mac.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    mac.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].message, quiet("Answered on the Mac", &session));
    rig.shutdown();

    let notes = super::audit::of_kind(&super::audit::entries(log.path()), "notification");
    let events: Vec<&Value> = notes.iter().map(|note| &note["event"]).collect();
    assert_eq!(events, ["asked", "reminded", "ended"], "{notes:?}");
    assert_eq!(notes[0]["pushed"], 0);
    let reminded = &notes[1];
    assert_eq!(reminded["ask"], json!(ask));
    assert_eq!(reminded["ask_kind"], "approval");
    assert_eq!(reminded["pushed"], 1);
    assert_eq!(reminded["on_screen"], true);
}

#[test]
fn an_ask_answered_replaced_or_dismissed_before_its_wait_is_not_reminded() {
    let log = tempfile::tempdir().unwrap();
    let wait = Duration::from_secs(3);
    let rig = reminding_rig(log.path(), wait);
    let mac = rig.client();
    let app = rig.remote();
    app.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&mac);
    super::audit::announce(&mica, &mac);
    let begun = Instant::now();

    // answered
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    mac.settle();
    mac.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    mac.settle();
    // replaced: a question, then an approval in its place
    mica.says(json!({"type":"reply","request":"which?"}));
    mac.settle();
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: pwd","detail":""}));
    mac.settle();
    // dismissed: the approval that replaced it, which still waits
    let pushes = rig.pusher.take();
    let ask = ask_of(pushes.last().expect("its alert"));
    app.settle();
    app.send(json!({"type":"dismiss","req":"d","session":session,"ask":ask}));
    while !matches!(app.line(), Outbound::Dismissed { .. }) {}
    assert!(begun.elapsed() < wait, "all done before any wait was up");

    thread::sleep((begun + wait + Duration::from_secs(1)).saturating_duration_since(Instant::now()));
    mac.settle();
    // (the dismissal's own end pushes may come after its answer)
    let pushes = rig.pusher.take();
    assert!(
        pushes
            .iter()
            .all(|push| !matches!(push.message, Message::Alert { .. })),
        "no reminder: {pushes:?}"
    );
    rig.shutdown();

    let notes = super::audit::of_kind(&super::audit::entries(log.path()), "notification");
    assert!(
        notes.iter().all(|note| note["event"] != "reminded"),
        "{notes:?}"
    );
}

/// the hub's ask and focus lines so far, each `after N.Ns` as `after _`
fn ask_lines(rig: &Rig) -> Vec<String> {
    rig.ask_log
        .lock()
        .unwrap()
        .iter()
        .map(|line| match line.split_once(", after ") {
            Some((head, age)) => {
                let secs = age.strip_suffix('s').expect("an age in seconds");
                assert!(secs.parse::<f64>().is_ok(), "{line}");
                format!("{head}, after _")
            }
            None => line.clone(),
        })
        .collect()
}

/// the ask id an ask line names (its fourth word)
fn ask_in(line: &str) -> String {
    line.split_whitespace().nth(3).expect("an ask id").to_owned()
}

#[test]
fn the_log_has_each_asks_beginning_and_end_and_each_change_of_focus() {
    let rig = push_rig();
    // client 1, and client 2, the phone
    let mac = rig.client();
    let phone = rig.client();
    phone.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&mac);
    phone.settle();

    // off screen: the phone alerted; answered there
    mica.says(
        json!({"type":"approve","command":"run-shell-unsandboxed: rm -rf secret-dir","detail":""}),
    );
    mac.settle();
    let first = ask_of(&rig.pusher.take()[0]);
    phone.settle();
    phone.send(json!({"type":"decide","session":session,"ask":first,"decision":"approve"}));
    assert!(matches!(phone.next(), Outbound::Decided { .. }));
    mac.settle();

    // on the phone's screen (the same focus twice is one change): no phone
    // alerted; a question replaced by an approval, answered on the Mac
    phone.focus_settled(Some(&session));
    phone.focus_settled(Some(&session));
    mica.says(json!({"type":"reply","request":"which?"}));
    mac.settle();
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: pwd","detail":""}));
    mac.settle();
    mac.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    mac.settle();

    // the focus moves to another session, then the phone drops
    let (other, _) = rig.start(&mac);
    phone.focus_settled(Some(&other));
    phone.0.input.lose();
    wait_for("the drop's focus line", || {
        rig.ask_log.lock().unwrap().len() >= 9
    });

    let lines = ask_lines(&rig);
    assert_eq!(lines.len(), 9, "{lines:#?}");
    let (question, second) = (ask_in(&lines[3]), ask_in(&lines[5]));
    assert_ne!(question, second);
    assert_eq!(
        lines,
        [
            format!(
                "ask: {session} approval {first} began (run-shell-unsandboxed): on screen: no, \
                 phones alerted: 1"
            ),
            format!("ask: {session} approval {first} answered on the iPhone, after _"),
            format!("focus: client 2: none -> {session}"),
            format!(
                "ask: {session} question {question} began: on screen: yes (a phone has it \
                 showing), phones alerted: 0"
            ),
            format!("ask: {session} question {question} ended, after _"),
            format!(
                "ask: {session} approval {second} began (run-shell-unsandboxed): on screen: yes \
                 (a phone has it showing), phones alerted: 0"
            ),
            format!("ask: {session} approval {second} answered on the Mac, after _"),
            format!("focus: client 2: {session} -> {other}"),
            format!("focus: client 2: {other} -> none"),
        ],
        "{lines:#?}"
    );
    assert!(
        lines.iter().all(|line| !line.contains("secret") && !line.contains("pwd")),
        "never a command: {lines:#?}"
    );
}

#[test]
fn a_dismissal_tells_every_client_and_the_other_phones_and_leaves_the_ask_waiting() {
    let rig = push_rig();
    let a = rig.client();
    let phone = rig.remote();
    phone.register_ended_alert(PHONE);
    let pad = rig.remote();
    pad.register_ended_alert(PAD);
    pad.0.input.close();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    let ask = ask_of(&rig.pusher.take()[0]);
    phone.settle();

    phone.send(json!({"type":"dismiss","req":"x","session":session,"ask":"99"}));
    assert_eq!(phone.error(), "99 isn't the session's open ask");
    phone.send(json!({"type":"dismiss","req":"x","session":"s99","ask":ask}));
    assert_eq!(phone.error(), "no session s99");
    assert!(
        rig.pusher.take().is_empty(),
        "a stale dismissal does nothing"
    );

    phone.send(json!({"type":"dismiss","req":"d","session":session,"ask":ask}));
    assert_eq!(
        phone.next(),
        Outbound::Dismissed {
            req: Some("d".into()),
            session: session.clone(),
            ask: ask.clone(),
        }
    );
    assert_eq!(a.summary_of(&session)["dismissed"], json!(ask));
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 2);
    assert_eq!(pushes[0].device.token, PHONE);
    assert_eq!(
        pushes[0].message,
        Message::Background,
        "the dismisser's own"
    );
    assert_eq!(pushes[1].message, quiet("Dismissed", &session));
    assert_eq!(pushes[1].badge, 0, "off the badge");
    assert_eq!(pushes[1].custom["ended"], json!(true));

    // once is enough; the ask still waits, and its answer ends it
    phone.send(json!({"type":"dismiss","session":session,"ask":ask}));
    assert!(matches!(phone.next(), Outbound::Dismissed { .. }));
    assert!(rig.pusher.take().is_empty());
    a.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    assert_eq!(a.summary_of(&session).get("dismissed"), None);
    a.settle();
    assert!(rig
        .pusher
        .take()
        .iter()
        .all(|push| push.message == Message::Background));

    // Macromail's ask is `held`
    a.send(json!({"type":"start","kind":"mover","location":"."}));
    let Outbound::Started { session: mover, .. } = a.next() else {
        panic!("not started")
    };
    rig.fake(1).says(json!({"type":"held","id":"m1.md"}));
    a.settle();
    a.send(json!({"type":"dismiss","session":mover,"ask":"held"}));
    assert!(matches!(a.next(), Outbound::Dismissed { .. }));
    assert_eq!(a.summary_of(&mover)["dismissed"], json!("held"));
}

/// the push's ask id
pub(super) fn ask_of(push: &Push) -> String {
    push.custom["ask"].as_str().expect("an ask id").to_owned()
}

#[test]
fn an_approvals_alert_names_its_tool_and_headline_cut_short() {
    let rig = push_rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&a);
    let long = format!("cargo build {}", "--release ".repeat(20));
    mica.says(json!({"type":"approve","command":format!("run-shell: {long}"),"detail":""}));
    a.settle();
    let text = alert_text(&rig.pusher.take()[0]).to_owned();
    let headline = text
        .strip_prefix("ms needs your approval: run-shell `")
        .and_then(|rest| rest.strip_suffix("…`"))
        .unwrap_or_else(|| panic!("cut short: {text}"));
    assert!(long.starts_with(headline), "{headline}");
    assert!(headline.chars().count() < 80);

    // a subject with no tool is quoted whole
    a.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    mica.says(json!({"type":"approve","command":"something odd","detail":""}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(
        pushes.last().map(alert_text),
        Some("ms needs your approval: something odd")
    );

    // an approval MICA's title tells of, with no gate the harness holds:
    // no subject and no ask, so no actions: a question's category
    let (_, mica) = rig.start(&a);
    mica.says(json!({"type":"title","activity":"approval"}));
    a.settle();
    let push = &rig.pusher.take()[0];
    assert_eq!(
        push.message,
        Message::Alert {
            text: "ms needs your approval".into(),
            collapse_id: "s2".into(),
            category: Some("question".into()),
        }
    );
    assert_eq!(push.custom.get("ask"), None);
}

#[test]
fn decide_answers_the_pushed_approval_and_nothing_newer() {
    let rig = push_rig();
    let (a, phone) = (rig.client(), rig.client());
    a.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&a);
    phone.next();
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    let first = ask_of(&rig.pusher.take()[0]);

    // the phone needn't attach: its Approve goes to MICA as a `y`, and
    // every watcher sees the gate close
    phone.send(
        json!({"type":"decide","req":"d","session":session,"ask":first,"decision":"approve"}),
    );
    assert_eq!(
        phone.next(),
        Outbound::Decided {
            req: Some("d".into()),
            session: session.clone(),
            ask: first.clone(),
            decision: Decision::Approve,
        }
    );
    assert_eq!(
        mica.received().last().map(String::as_str),
        Some(r#"{"type":"decision","answer":"y"}"#)
    );
    a.settle();
    let refused = |ask: &str, decision: &str, message: String| {
        phone.send(
            json!({"type":"decide","req":"x","session":session,"ask":ask,"decision":decision}),
        );
        assert_eq!(
            phone.next(),
            Outbound::Error {
                req: Some("x".into()),
                session: Some(session.clone()),
                message,
                reason: None,
                file_agent: None,
            }
        );
    };
    refused(
        &first,
        "deny",
        format!("the approval {first} was already answered"),
    );

    // a newer approval: the old ask's Deny reaches nothing
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: rm x","detail":""}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes[0].message, Message::Background, "the first's end");
    let second = ask_of(&pushes[1]);
    assert_ne!(second, first);
    refused(
        &first,
        "deny",
        format!("the approval {first} is over: the session has asked again since"),
    );
    phone.send(json!({"type":"decide","session":session,"ask":second,"decision":"deny"}));
    assert_eq!(
        phone.next(),
        Outbound::Decided {
            req: None,
            session: session.clone(),
            ask: second.clone(),
            decision: Decision::Deny,
        }
    );
    assert_eq!(
        mica.received().last().map(String::as_str),
        Some(r#"{"type":"decision","answer":"n"}"#)
    );

    // a session that's gone, or one that asks for no approvals
    a.send(json!({"type":"stop","session":session}));
    a.settle();
    phone.settle();
    phone.send(
        json!({"type":"decide","req":"x","session":session,"ask":second,"decision":"approve"}),
    );
    assert_eq!(
        phone.next(),
        Outbound::Error {
            req: Some("x".into()),
            session: Some(session.clone()),
            message: format!("no session {session}"),
            reason: None,
            file_agent: None,
        }
    );
}

#[test]
fn decide_read_pass_takes_the_pass_only_an_approval_that_offered_it_has() {
    let rig = push_rig();
    let (a, phone) = (rig.client(), rig.client());
    a.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&a);
    phone.next();

    // one that offered none: refused, and still open to a plain answer
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    let plain = ask_of(&rig.pusher.take()[0]);
    phone.send(
        json!({"type":"decide","req":"r","session":session,"ask":plain,"decision":"read-pass"}),
    );
    assert_eq!(
        phone.next(),
        Outbound::Error {
            req: Some("r".into()),
            session: Some(session.clone()),
            message: format!("the approval {plain} offers no read pass: answer approve or deny"),
            reason: None,
            file_agent: None,
        }
    );
    assert_ne!(
        mica.received().last().map(String::as_str),
        Some(r#"{"type":"decision","answer":"r"}"#)
    );
    phone.send(json!({"type":"decide","session":session,"ask":plain,"decision":"deny"}));
    assert_eq!(
        phone.next(),
        Outbound::Decided {
            req: None,
            session: session.clone(),
            ask: plain.clone(),
            decision: Decision::Deny,
        }
    );

    // one that offered it (the host, or none for `chrome-tabs`): `r` goes to MICA
    mica.says(json!({"type":"approve","command":"chrome-read-unsandboxed: https://docs.rs/serde","detail":"","read_pass_host":"docs.rs"}));
    a.settle();
    let pushes = rig.pusher.take();
    let offered = ask_of(&pushes[1]);
    phone.send(
        json!({"type":"decide","req":"r","session":session,"ask":offered,"decision":"read-pass"}),
    );
    assert_eq!(
        phone.next(),
        Outbound::Decided {
            req: Some("r".into()),
            session: session.clone(),
            ask: offered.clone(),
            decision: Decision::ReadPass,
        }
    );
    assert_eq!(
        mica.received().last().map(String::as_str),
        Some(r#"{"type":"decision","answer":"r"}"#)
    );
    mica.says(json!({"type":"approve","command":"chrome-tabs-unsandboxed","detail":"{}","read_pass_host":""}));
    a.settle();
    let tabs = ask_of(&rig.pusher.take()[1]);
    phone.send(json!({"type":"decide","session":session,"ask":tabs,"decision":"read-pass"}));
    assert_eq!(
        phone.next(),
        Outbound::Decided {
            req: None,
            session: session.clone(),
            ask: tabs,
            decision: Decision::ReadPass,
        }
    );
}

fn category_of(push: &Push) -> Option<String> {
    match &push.message {
        Message::Alert { category, .. } => category.clone(),
        other => panic!("not an alert: {other:?}"),
    }
}

#[test]
fn the_timed_category_goes_only_when_set_and_only_without_a_read_pass() {
    // off (the default): `approval`, as before
    let rig = push_rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let (_, mica) = rig.start(&a);
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    assert_eq!(
        category_of(&rig.pusher.take()[0]).as_deref(),
        Some("approval")
    );

    // on: `approval-timed`, but a read-pass gate keeps `approval`
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let rig = Rig::over(root, |settings| {
        settings.summary_interval = Duration::ZERO;
        settings.timed_approval = true;
    });
    let (a, phone) = (rig.client(), rig.client());
    a.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&a);
    phone.next();
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    let push = &rig.pusher.take()[0];
    assert_eq!(category_of(push).as_deref(), Some("approval-timed"));
    let ask = ask_of(push);
    phone.send(json!({"type":"decide","session":session,"ask":ask,"decision":"five-minutes"}));
    assert_eq!(
        phone.next(),
        Outbound::Decided {
            req: None,
            session: session.clone(),
            ask,
            decision: Decision::FiveMinutes,
        }
    );
    assert_eq!(
        mica.received().last().map(String::as_str),
        Some(r#"{"type":"decision","answer":"5"}"#)
    );
    mica.says(json!({"type":"approve","command":"chrome-read-unsandboxed: https://docs.rs/serde","detail":"","read_pass_host":"docs.rs"}));
    a.settle();
    let pushes = rig.pusher.take();
    let alert = pushes
        .iter()
        .find(|push| matches!(push.message, Message::Alert { .. }))
        .unwrap();
    assert_eq!(category_of(alert).as_deref(), Some("approval"));
    // a Chrome tool's, with no read pass offered: `approval` too
    mica.says(
        json!({"type":"approve","command":"chrome-act-unsandboxed: click on docs.rs","detail":""}),
    );
    a.settle();
    let pushes = rig.pusher.take();
    let alert = pushes
        .iter()
        .find(|push| matches!(push.message, Message::Alert { .. }))
        .unwrap();
    assert_eq!(category_of(alert).as_deref(), Some("approval"));
    // a pacing change's: `approval` too, never the five-minute pass
    mica.says(json!({"type":"approve","command":"set-pacing: economy","detail":""}));
    a.settle();
    let pushes = rig.pusher.take();
    let alert = pushes
        .iter()
        .find(|push| matches!(push.message, Message::Alert { .. }))
        .unwrap();
    assert_eq!(category_of(alert).as_deref(), Some("approval"));
}

#[test]
fn a_phone_apns_calls_gone_is_forgotten() {
    let rig = push_rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    rig.pusher.gone.store(true, Ordering::SeqCst);
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    a.settle();
    assert_eq!(rig.pusher.take().len(), 1);
    wait_for("the phone forgotten", || devices(&rig).is_empty());
    a.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    a.settle();
    assert!(rig.pusher.take().is_empty(), "no phone left");
}

#[test]
fn with_no_key_or_one_that_wont_read_pushes_are_off() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::new(dir.path());
    assert!(super::push::pusher(&settings).is_none(), "not asked for");
    settings.apns = Some(dir.path().join("apns.toml"));
    assert!(super::push::pusher(&settings).is_none(), "no file");
    std::fs::write(
        dir.path().join("apns.toml"),
        "key-id = \"K\"\nteam-id = \"T\"\nkey-file = \"none.p8\"\ntopic = \"t\"\n",
    )
    .unwrap();
    assert!(super::push::pusher(&settings).is_none(), "no key");
}

/// MICA's `limit` event for Claude's 5-hour window, resetting in an hour
fn claude_window() -> Value {
    let resets = microprotocol_util::clock::LocalTime::now().epoch + 3600;
    json!({"type":"limit","limit":{"kind":"window","source":"claude-subscription",
        "window":"five_hour","resets_at":resets}})
}

/// the session's summary, once its state is `state`
fn summary_in(a: &Watcher, session: &str, state: &str) -> Value {
    loop {
        let summary = a.summary_of(session);
        if summary["state"] == state {
            return summary;
        }
    }
}

/// a started agent that has said its conversation (its starter a client of
/// its own, so `_a`'s lines stay its own)
fn named_agent(rig: &Rig, _a: &Watcher, id: &str, stamp: &str) -> (String, Fake) {
    let (session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":id,"stamp":stamp}));
    (session, mica)
}

#[test]
fn a_limited_agent_at_its_prompt_is_limited_unless_it_asks() {
    let rig = push_rig();
    let a = rig.client();
    let (session, mica) = named_agent(&rig, &a, "tabs", "2026-11-05-100000+1100");
    mica.says(claude_window());
    mica.says(prompt());
    let limited = summary_in(&a, &session, "limited");
    assert_eq!(limited["limit"]["kind"], "window");
    assert!(limited["limit"]["resets_at"].is_i64(), "{limited}");

    // an open approval decides first
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    let asking = summary_in(&a, &session, "approval");
    assert!(asking.get("limit").is_none(), "{asking}");
    a.send(json!({"type":"input","session":session,"payload":{"type":"decision","answer":"y"}}));
    mica.says(prompt());
    summary_in(&a, &session, "limited");

    // the lift: idle again
    mica.says(json!({"type":"limit"}));
    let idle = summary_in(&a, &session, "idle");
    assert!(idle.get("limit").is_none(), "{idle}");
}

#[test]
fn one_alert_per_limit_updated_as_agents_join_and_ended_quietly_on_the_lift() {
    let rig = push_rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let (_, tabs) = named_agent(&rig, &a, "tabs", "2026-11-05-100000+1100");
    let (_, notes) = named_agent(&rig, &a, "notes", "2026-11-06-100000+1100");
    a.settle();
    rig.pusher.take();

    tabs.says(claude_window());
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let Message::Alert {
        text,
        collapse_id,
        category,
    } = pushes[0].message.clone()
    else {
        panic!("an alert: {pushes:?}")
    };
    assert!(
        text.starts_with("Usage limit · tabs stopped · Claude 5-hour window, until "),
        "{text}"
    );
    assert!(collapse_id.starts_with("limit-"), "{collapse_id}");
    assert_eq!(category, None, "no top-up: no Try now");
    assert_eq!(pushes[0].custom["limit"]["kind"], "window");
    assert_eq!(pushes[0].custom["try_now"], false);
    assert_eq!(
        pushes[0].custom["agents"][0]["stamp"],
        "2026-11-05-100000+1100"
    );
    assert_eq!(pushes[0].badge, 0, "a limit counts towards no badge");

    // a second agent on the same limit: the same notification, updated
    notes.says(claude_window());
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let Message::Update {
        text,
        collapse_id: updated,
        ..
    } = pushes[0].message.clone()
    else {
        panic!("an update: {pushes:?}")
    };
    assert!(text.contains(" and 1 more stopped · "), "{text}");
    assert_eq!(updated, collapse_id);
    assert_eq!(pushes[0].custom["agents"].as_array().unwrap().len(), 2);

    // both lift: one quiet end
    tabs.says(json!({"type":"limit"}));
    a.settle();
    assert!(matches!(
        rig.pusher.take()[..],
        [Push {
            message: Message::Update { .. },
            ..
        }]
    ));
    notes.says(json!({"type":"limit"}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(pushes[0].message, Message::Background);
    assert_eq!(pushes[0].custom["ended"], json!(true));
}

#[test]
fn a_credit_limit_offers_try_now() {
    let rig = push_rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let (_, tabs) = named_agent(&rig, &a, "tabs", "2026-11-05-100000+1100");
    a.settle();
    rig.pusher.take();
    tabs.says(json!({"type":"limit","limit":{"kind":"credit","provider":"anthropic-opus"}}));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(category_of(&pushes[0]).as_deref(), Some("limited"));
    assert_eq!(pushes[0].custom["try_now"], true);
    assert_eq!(
        alert_text(&pushes[0]),
        "Usage limit · tabs stopped · anthropic-opus: out of credit"
    );
}

/// MICA's cold-resume gate
pub(super) fn cold_gate() -> Value {
    json!({"type":"approve","command":"resume on a cold cache","detail":"182k tokens",
        "choices":[{"id":"send","label":"Send"},{"id":"compact","label":"Compact first"},
            {"id":"clear","label":"Clear context"},{"id":"cancel","label":"Cancel"}],
        "default":"send"})
}

/// an `ask-yes-no` gate, as miha's `approve_choice` opens it
pub(super) fn yes_no_gate(question: &str) -> Value {
    json!({"type":"approve","command":format!("ask-yes-no: {question}"),"detail":"",
        "choices":[{"id":"yes","label":"Yes"},{"id":"no","label":"No"},
            {"id":"cancel","label":"Cancel"}],"default":"yes"})
}

#[test]
fn a_yes_no_question_alerts_with_its_own_category_and_a_choice_answers_it() {
    let rig = push_rig();
    let (a, phone) = (rig.client(), rig.client());
    a.register(PHONE, "sandbox");
    let (session, mica) = named_agent(&rig, &a, "tabs", "2026-11-05-100000+1100");
    a.settle();
    rig.pusher.take();

    // a long question is quoted whole up to 240 characters, not cut at 80
    let question = "Shall I merge the branch? ".repeat(5);
    mica.says(yes_no_gate(&question));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(
        pushes[0].message,
        Message::Alert {
            text: format!("tabs asks: {}", question.trim()),
            collapse_id: session.clone(),
            category: Some("yes-no-cancel".into()),
        }
    );
    assert_eq!(pushes[0].custom["choices"][1], json!({"id":"no","label":"No"}));
    let ask = ask_of(&pushes[0]);

    phone.send(
        json!({"type":"decide","req":"d","session":session,"ask":ask,
        "decision":"approve","choice":"no"}),
    );
    phone.until(|line| matches!(line, Outbound::Decided { .. }));
    assert_eq!(
        mica.received().last().map(String::as_str),
        Some(r#"{"type":"decision","answer":"no"}"#)
    );
}

#[test]
fn cold_gates_gather_in_one_notification_and_a_choice_answers_each() {
    let rig = push_rig();
    let (a, phone) = (rig.client(), rig.client());
    a.register(PHONE, "sandbox");
    let (tabs_session, tabs) = named_agent(&rig, &a, "tabs", "2026-11-05-100000+1100");
    let (_, notes) = named_agent(&rig, &a, "notes", "2026-11-06-100000+1100");
    a.settle();
    rig.pusher.take();

    // one gate: an ordinary approval alert, with the cold category
    tabs.says(cold_gate());
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(
        pushes[0].message,
        Message::Alert {
            text: "tabs needs your approval: resume on a cold cache".into(),
            collapse_id: "cold-resume".into(),
            category: Some("cold-resume".into()),
        }
    );
    let first = ask_of(&pushes[0]);
    // the gate's choices ride the push, as the summary's `pending` has them
    assert_eq!(
        pushes[0].custom["choices"][1],
        json!({"id":"compact","label":"Compact first"})
    );
    assert_eq!(pushes[0].custom["default"], "send");
    let pending = &super::mail::listed(&a, &tabs_session)["pending"];
    assert_eq!(pending["choices"], cold_gate()["choices"]);
    assert_eq!(pending["default"], "send");

    // a second: the same notification, gathered
    notes.says(cold_gate());
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(
        pushes[0].message,
        Message::Update {
            text: "2 agents waiting to resume on a cold cache".into(),
            collapse_id: "cold-resume".into(),
            category: Some("cold-resume".into()),
        }
    );
    let gates = pushes[0].custom["gates"].as_array().unwrap().clone();
    assert_eq!(gates.len(), 2);
    assert_eq!(pushes[0].custom["choices"], cold_gate()["choices"]);

    // Compact first, for the first gate
    phone.send(
        json!({"type":"decide","req":"d","session":tabs_session,"ask":first,
        "decision":"approve","choice":"compact"}),
    );
    phone.until(|line| matches!(line, Outbound::Decided { .. }));
    assert_eq!(
        tabs.received().last().map(String::as_str),
        Some(r#"{"type":"decision","answer":"compact"}"#)
    );
    a.settle();
    let pushes = rig.pusher.take();
    let Message::Update { text, .. } = &pushes.last().unwrap().message else {
        panic!("an update: {pushes:?}")
    };
    assert_eq!(text, "notes needs your approval: resume on a cold cache");

    // a choice the gate doesn't offer is refused
    let second = gates
        .iter()
        .find(|gate| gate["ask"] != json!(first))
        .unwrap();
    phone.send(
        json!({"type":"decide","req":"x","session":second["session"],
        "ask":second["ask"],"decision":"approve","choice":"bogus"}),
    );
    phone.until(|line| matches!(line, Outbound::Error { .. }));
}
