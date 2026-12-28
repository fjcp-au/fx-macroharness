//! Pacing to the quota through the hub (`hub::pacing`): the hold on a
//! harness line, the `pacing` event, a client's and a MICA's `pacing-set`,
//! `pacing.json`, and the pushes; the pacer on a fake clock.

use std::sync::atomic::AtomicI64;
use std::time::SystemTime;

use super::pushes::{cold_gate, PHONE};
use super::starting::{
    answer, ask, caller, convo, summary_of, told, CALLER_STAMP, NEW, NEW_STAMP,
};
use super::*;
use macroharness_push::Message;
use microprotocol::pacing::{Pacing, Policy, Reason, Speed, HARNESS_FEATURE_PACING};
use microprotocol::ui_events::ORIGIN_AGENT;

/// a fake clock: epoch seconds, started at the real time
#[derive(Clone)]
struct Clock(Arc<AtomicI64>);

impl Clock {
    fn new() -> Self {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        Self(Arc::new(AtomicI64::new(i64::try_from(now).unwrap())))
    }

    fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }

    fn as_pacing(&self) -> super::super::pacing::Clock {
        let at = self.0.clone();
        Arc::new(move || at.load(Ordering::SeqCst))
    }
}

/// a rig over `root` whose pacer runs `policy` on `clock`, its state under
/// `root/state`, its summaries never held back
fn rig_over(root: tempfile::TempDir, policy: Policy, clock: &Clock) -> Rig {
    // a start's role needs a folder at some level (054519): `review` has one here
    std::fs::create_dir_all(root.path().join(".macrospace/roles/review")).unwrap();
    Rig::made(
        root,
        |settings| {
            settings.state_dir = settings.root.join("state");
            settings.summary_interval = Duration::ZERO;
            settings.pacing.policy = Some(policy);
        },
        None,
        Some(clock.as_pacing()),
    )
}

fn rig(policy: Policy, clock: &Clock) -> Rig {
    rig_over(tempfile::tempdir().unwrap(), policy, clock)
}

/// the next `pacing` event this client reads that `wanted` accepts
pub(super) fn pacing_until(watcher: &Watcher, wanted: impl Fn(&Pacing) -> bool) -> Pacing {
    loop {
        if let Outbound::Pacing(pacing) = watcher.0.recv_timeout(WAIT).expect("a pacing event") {
            if wanted(&pacing) {
                return *pacing;
            }
        }
    }
}

/// the alerts pushed so far, as their texts
fn alerts(rig: &Rig) -> Vec<String> {
    rig.pusher
        .take()
        .into_iter()
        .filter_map(|push| match push.message {
            Message::Alert { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

pub(super) fn usage(observed_at: i64, rejected_until: Option<i64>) -> Value {
    match rejected_until {
        Some(resets_at) => json!({
            "type":"usage-limits","source":"claude-subscription","observed_at":observed_at,
            "status":"rejected","resets_at":resets_at,"limiting_window":"five_hour",
            "windows":[{"name":"five_hour","status":"rejected","utilization":1.0,"resets_at":resets_at}]
        }),
        None => json!({
            "type":"usage-limits","source":"claude-subscription","observed_at":observed_at,
            "status":"allowed"
        }),
    }
}

/// the scout a caller starts, its conversation `meta`: its session, at its
/// first prompt
fn scout(rig: &Rig, a: &Watcher, mica: &Fake, meta: Value) -> (String, Fake) {
    ask(mica, json!({}));
    let Outbound::SessionStarted { session, .. } = a.next() else {
        panic!("not session-started")
    };
    convo(rig, "ms", NEW, meta);
    let scout = rig.fake(1);
    scout.says(json!({"type":"conversation-changed","id":"scout","stamp":NEW_STAMP}));
    answer(mica, "s1");
    scout.says(prompt());
    a.settle();
    (session, scout)
}

#[test]
fn a_stopped_helpers_held_task_waits_for_carry_on_not_the_pacer() {
    let clock = Clock::new();
    let rig = rig(Policy::Economy, &clock);
    let (a, _session, mica) = caller(&rig);
    let starter = format!("ms/{CALLER_STAMP}");
    let (new, scout) = scout(&rig, &a, &mica, json!({"name":"Scout","starter":starter}));
    assert_eq!(summary_of(&a, &new)["held"], "pace");
    assert_eq!(summary_of(&a, &new)["status"], "paused-by-pacer");
    a.send(json!({"type":"stop-after-turn","agent":"ms/scout"}));
    a.settle();
    assert_eq!(summary_of(&a, &new)["stop"]["state"], "stopped");
    // the stop wins over the pacer's hold
    assert_eq!(summary_of(&a, &new)["status"], "stopped");

    // the pacer lets it go, but the stop still holds it
    a.send(json!({"type":"pacing-set","policy":"finish"}));
    a.settle();
    thread::sleep(Duration::from_millis(100));
    assert!(scout.received().is_empty(), "{:?}", scout.received());

    a.send(json!({"type":"carry-on","agent":"ms/scout"}));
    wait_for("the task", || !scout.received().is_empty());
    assert_eq!(
        scout.received(),
        [json!({"type":"line","text":"look at x","origin":ORIGIN_AGENT}).to_string()]
    );
}

#[test]
fn a_folder_agent_is_offered_pacing_in_its_harness_line() {
    let clock = Clock::new();
    let rig = rig(Policy::Off, &clock);
    let (_a, _session, mica) = caller(&rig);
    let harness: Value = serde_json::from_str(&mica.received_all()[0]).unwrap();
    let features = harness["features"].as_array().unwrap();
    assert!(features.contains(&json!(HARNESS_FEATURE_PACING)), "{harness}");
}

#[test]
fn under_economy_a_helpers_task_is_held_until_the_policy_lets_it_go() {
    let clock = Clock::new();
    let rig = rig(Policy::Economy, &clock);
    let (a, _session, mica) = caller(&rig);
    let starter = format!("ms/{CALLER_STAMP}");
    let (new, scout) = scout(&rig, &a, &mica, json!({"name":"Scout","starter":starter}));
    // a helper runs no turn under economy: its task waits, and says so
    assert!(scout.received().is_empty(), "{:?}", scout.received());
    assert_eq!(summary_of(&a, &new)["held"], "pace");

    // The human's change: every client is told, and the task goes
    let b = rig.client();
    a.send(json!({"type":"pacing-set","policy":"finish"}));
    let told = pacing_until(&b, |pacing| pacing.policy == Policy::Finish);
    assert_eq!(told.effective_policy(), Policy::Finish);
    wait_for("the task", || !scout.received().is_empty());
    assert_eq!(
        scout.received(),
        [json!({"type":"line","text":"look at x","origin":ORIGIN_AGENT}).to_string()]
    );
    a.settle();
    assert!(summary_of(&a, &new).get("held").is_none());
}

#[test]
fn off_holds_nothing() {
    let clock = Clock::new();
    let rig = rig(Policy::Off, &clock);
    let (a, _session, mica) = caller(&rig);
    let starter = format!("ms/{CALLER_STAMP}");
    let (new, scout) = scout(&rig, &a, &mica, json!({"name":"Scout","starter":starter}));
    assert_eq!(scout.received().len(), 1);
    assert!(summary_of(&a, &new).get("held").is_none());
}

#[test]
fn a_clients_pacing_set_in_a_form_unknown_is_refused() {
    let clock = Clock::new();
    let rig = rig(Policy::Off, &clock);
    let a = rig.client();
    a.send(json!({"type":"pacing-set","policy":"sideways"}));
    a.error();
    a.send(json!({"type":"pacing-set"}));
    a.error();
    a.send(json!({"type":"pacing-set","override":"economy","for":"a-week"}));
    a.error();
    a.quiet();
}

#[test]
fn a_micas_pacing_set_is_answered_and_set_by_its_own_agent() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, session, mica) = caller(&rig);
    let ask = asked(&a, &mica, "override maximum for 30m");
    decided(&a, &session, &ask);
    // the line's own `by` is never the setter
    mica.says(json!({"type":"pacing-set","req":"p1","override":"maximum","for":"30m","by":microprotocol::agents::STARTER_FELIX}));
    let said = answer(&mica, "p1");
    assert_eq!(said["type"], "pacing-answer", "{said}");
    assert_eq!(said["ok"], true, "{said}");
    // the answer says what the pacing is now
    let detail = said["detail"].as_str().unwrap();
    assert!(detail.starts_with("policy finish, speed "), "{said}");
    assert!(detail.contains("; override maximum until "), "{said}");
    let told = pacing_until(&a, |pacing| pacing.r#override.is_some());
    let set = told.r#override.unwrap();
    assert_eq!(set.policy, Policy::Maximum);
    assert_ne!(set.by, microprotocol::agents::STARTER_FELIX);
    assert!(set.by.starts_with("ms/"), "{}", set.by);
    assert_eq!(set.until, clock.now() + 30 * 60);
}

/// MICA's approval of a pacing change (`set-pacing: {said}`), as `a` sees
/// it: its ask id
fn asked(a: &Watcher, mica: &Fake, said: &str) -> String {
    asked_as(a, mica, &format!("set-pacing: {said}"))
}

/// MICA's approval with the subject `subject`, as `a` sees it: its ask id
fn asked_as(a: &Watcher, mica: &Fake, subject: &str) -> String {
    mica.says(json!({"type":"approve","command":subject,"detail":""}));
    a.until_event("approve")["ask"].as_str().unwrap().to_owned()
}

/// The human's yes to the approval `ask`, from `a`, once the hub has taken it
fn decided(a: &Watcher, session: &str, ask: &str) {
    a.send(json!({"type":"decide","req":"d","session":session,"ask":ask,"decision":"approve"}));
    a.wait_until(|line| matches!(line, Outbound::Decided { .. }));
}

/// the pacing a client attaching now is told
fn pacing_now(rig: &Rig) -> Pacing {
    pacing_until(&rig.client(), |_| true)
}

/// a MICA's `pacing-set` was refused for want of the human's yes, and nothing changed
fn refused_unapproved(rig: &Rig, mica: &Fake, req: &str) {
    let said = answer(mica, req);
    assert_eq!(said["ok"], false, "{said}");
    assert_eq!(
        said["detail"], "The human has not approved this change --- nothing changed",
        "{said}"
    );
    let now = pacing_now(rig);
    assert_eq!(now.policy, Policy::Finish);
    assert!(now.r#override.is_none(), "{now:?}");
}

#[test]
fn an_unanswered_pacing_ask_changes_nothing() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, _session, mica) = caller(&rig);
    // no approval at all
    mica.says(json!({"type":"pacing-set","req":"p1","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p1");
    // an approval open, and nobody has answered it
    asked(&a, &mica, "policy maximum");
    mica.says(json!({"type":"pacing-set","req":"p2","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p2");
}

#[test]
fn a_pacing_set_needs_a_yes_to_that_very_change_and_it_counts_once() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, session, mica) = caller(&rig);
    // denied
    let ask = asked(&a, &mica, "policy maximum");
    a.send(json!({"type":"decide","req":"d","session":session,"ask":ask,"decision":"deny"}));
    a.wait_until(|line| matches!(line, Outbound::Decided { .. }));
    mica.says(json!({"type":"pacing-set","req":"p1","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p1");
    // a yes to another change
    let ask = asked(&a, &mica, "policy economy");
    decided(&a, &session, &ask);
    mica.says(json!({"type":"pacing-set","req":"p2","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p2");
    // the yes to that change counts, once
    let ask = asked(&a, &mica, "policy maximum");
    decided(&a, &session, &ask);
    mica.says(json!({"type":"pacing-set","req":"p3","policy":"maximum"}));
    assert_eq!(answer(&mica, "p3")["ok"], true);
    mica.says(json!({"type":"pacing-set","req":"p4","policy":"maximum"}));
    let said = answer(&mica, "p4");
    assert_eq!(said["ok"], false, "{said}");
    assert_eq!(pacing_now(&rig).policy, Policy::Maximum);
}

#[test]
fn a_typed_yes_never_approves_a_pacing_set() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, session, mica) = caller(&rig);
    // typed by a watcher, as MICA reads a yes (`y`, `y: go`, `5`)
    for (n, typed) in ["y", "Y: go", "5"].into_iter().enumerate() {
        asked(&a, &mica, "policy maximum");
        a.input(&session, json!({"type":"decision","answer":typed}));
        wait_for("the decision", || {
            told(&mica).iter().filter(|line| line["type"] == "decision").count() == n + 1
        });
        let req = format!("p{n}");
        mica.says(json!({"type":"pacing-set","req":req,"policy":"maximum"}));
        refused_unapproved(&rig, &mica, &req);
    }
}

#[test]
fn a_yes_is_void_after_a_newer_approval_a_hello_or_a_minute() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, session, mica) = caller(&rig);
    // a newer approval opened since the yes
    let ask = asked(&a, &mica, "policy maximum");
    decided(&a, &session, &ask);
    asked(&a, &mica, "policy economy");
    mica.says(json!({"type":"pacing-set","req":"p1","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p1");
    // MICA said hello again (a restart)
    let ask = asked(&a, &mica, "policy maximum");
    decided(&a, &session, &ask);
    mica.says(json!({"type":"hello","protocol":2,"version":"1.109.0","features":[]}));
    mica.says(json!({"type":"pacing-set","req":"p2","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p2");
    // over a minute since the yes
    let ask = asked(&a, &mica, "policy maximum");
    decided(&a, &session, &ask);
    clock.advance(61);
    mica.says(json!({"type":"pacing-set","req":"p3","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p3");
}

#[test]
fn a_yes_to_an_approval_not_pacings_approves_no_pacing_set() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, session, mica) = caller(&rig);
    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    let ask = a.until_event("approve")["ask"].as_str().unwrap().to_owned();
    decided(&a, &session, &ask);
    mica.says(json!({"type":"pacing-set","req":"p1","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p1");
}

#[test]
fn back_and_an_override_until_the_reset_are_approved_by_their_own_subjects() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, session, mica) = caller(&rig);
    let ask = asked(&a, &mica, "override economy for reset");
    decided(&a, &session, &ask);
    mica.says(json!({"type":"pacing-set","req":"p1","override":"economy","for":"reset"}));
    assert_eq!(answer(&mica, "p1")["ok"], true);
    let ask = asked(&a, &mica, "back to the policy");
    decided(&a, &session, &ask);
    mica.says(json!({"type":"pacing-set","req":"p2","back":true}));
    let said = answer(&mica, "p2");
    assert_eq!(said["ok"], true, "{said}");
    assert!(pacing_now(&rig).r#override.is_none());
}

#[test]
fn the_subject_a_toolbox_line_is_asked_with_approves_that_change_only() {
    // MICA 3.74 asks a toolbox's `set-pacing` line as `set-pacing ---
    // pacing-set {json}` (113452: the human's yes was refused)
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, session, mica) = caller(&rig);
    // a yes to another change, or to a subject that doesn't read
    for subject in [
        r#"set-pacing --- pacing-set {"policy":"economy"}"#,
        r#"set-pacing --- pacing-set {"override":"maximum","for":"1h"}"#,
        r#"set-pacing --- pacing-set {"override":"maximum""#,
    ] {
        let ask = asked_as(&a, &mica, subject);
        decided(&a, &session, &ask);
        mica.says(json!({"type":"pacing-set","req":"p0","override":"maximum","for":"reset"}));
        refused_unapproved(&rig, &mica, "p0");
    }
    // the yes to that very change, as the audit log had it
    let ask = asked_as(
        &a,
        &mica,
        r#"set-pacing --- pacing-set {"override":"maximum","for":"reset"}"#,
    );
    decided(&a, &session, &ask);
    mica.says(json!({"type":"pacing-set","req":"p1","override":"maximum","for":"reset"}));
    let said = answer(&mica, "p1");
    assert_eq!(said["ok"], true, "{said}");
    let over = pacing_now(&rig).r#override.expect("the override");
    assert_eq!(over.policy, Policy::Maximum);
    // and back
    let ask = asked_as(&a, &mica, r#"set-pacing --- pacing-set {"back":true}"#);
    decided(&a, &session, &ask);
    mica.says(json!({"type":"pacing-set","req":"p2","back":true}));
    let said = answer(&mica, "p2");
    assert_eq!(said["ok"], true, "{said}");
    assert!(pacing_now(&rig).r#override.is_none());
}

#[test]
fn a_pacing_set_is_audited_with_the_client_that_said_yes_and_a_refusal_too() {
    let clock = Clock::new();
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("audit");
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let dir = log.clone();
    let rig = Rig::made(
        root,
        move |settings| {
            settings.state_dir = settings.root.join("state");
            settings.summary_interval = Duration::ZERO;
            settings.pacing.policy = Some(Policy::Finish);
            settings.audit_dir = Some(dir);
        },
        None,
        Some(clock.as_pacing()),
    );
    let (a, session, mica) = caller(&rig);
    mica.says(json!({"type":"pacing-set","req":"p1","policy":"maximum"}));
    refused_unapproved(&rig, &mica, "p1");
    let ask = asked(&a, &mica, "policy maximum");
    decided(&a, &session, &ask);
    mica.says(json!({"type":"pacing-set","req":"p2","policy":"maximum"}));
    assert_eq!(answer(&mica, "p2")["ok"], true);
    let _root = rig.shutdown_keeping_root();
    let all = super::audit::entries(&log);
    let refused: Vec<_> = all.iter().filter(|e| e["event"] == "pacing-refused").collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0]["detail"], "The human has not approved this change --- nothing changed");
    let set: Vec<_> = all.iter().filter(|e| e["event"] == "pacing-set").collect();
    assert_eq!(set.len(), 1, "{set:?}");
    assert_eq!(set[0]["via"], "agent", "{}", set[0]);
    assert_eq!(set[0]["client"], "mac", "{}", set[0]);
    assert_eq!(set[0]["remote"], false, "{}", set[0]);
    assert!(set[0]["client_id"].is_u64(), "{}", set[0]);
}

#[test]
fn a_micas_pacing_set_is_refused_when_unreadable_or_away() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (_a, _session, mica) = caller(&rig);
    mica.says(json!({"type":"pacing-set","req":"p1","policy":"sideways"}));
    let said = answer(&mica, "p1");
    assert_eq!(said["ok"], false, "{said}");
    assert!(!said["detail"].as_str().unwrap().is_empty(), "{said}");

    mica.says(json!({"type":"title","activity":"away"}));
    mica.says(json!({"type":"pacing-set","req":"p2","policy":"economy"}));
    let said = answer(&mica, "p2");
    assert_eq!(said["ok"], false, "{said}");
    assert_eq!(said["detail"], "the agent is away", "{said}");
}

#[test]
fn a_pacing_answer_from_a_client_is_refused() {
    let clock = Clock::new();
    let rig = rig(Policy::Off, &clock);
    let (a, session, mica) = caller(&rig);
    a.input(&session, json!({"type":"pacing-answer","req":"p1","ok":true,"detail":""}));
    assert!(a.error().contains("harness's own"));
    assert!(super::starting::told(&mica)
        .iter()
        .all(|line| line["type"] != "pacing-answer"));
}

#[test]
fn the_pacing_is_kept_and_a_late_client_is_told_it() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let a = rig.client();
    a.send(json!({"type":"pacing-set","policy":"economy"}));
    pacing_until(&a, |pacing| pacing.policy == Policy::Economy);
    a.quiet();
    // a client connecting later is told the last value
    let late = rig.client();
    let told = pacing_until(&late, |_| true);
    assert_eq!(told.policy, Policy::Economy);
    // one file, the macrospace's own, and no temporary one left beside it
    let dir = rig.root.path().join("state/macroharness/pacing");
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0].file_name().unwrap().to_str().unwrap().to_owned();
    assert!(name.len() == 16 + ".json".len() && name.ends_with(".json"), "{name}");
    assert!(std::fs::read_to_string(&files[0]).unwrap().contains("economy"));

    // the choice outlives the harness: the next one starts with it
    let root = rig.shutdown_keeping_root();
    let rig = rig_over(root, Policy::Finish, &clock);
    let a = rig.client();
    let (_session, mica) = rig.start(&a);
    mica.says(usage(clock.now(), None));
    a.settle();
    // (a's own `pacing` may have gone by in `start`: a new client's replay)
    let told = pacing_until(&rig.client(), |_| true);
    assert_eq!(told.policy, Policy::Economy);
}

#[test]
fn a_rejected_window_stops_the_pace_and_tells_the_phones() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let (_session, mica) = rig.start(&a);
    mica.says(usage(clock.now(), Some(clock.now() + 3600)));
    let told = pacing_until(&a, |pacing| pacing.speed == Speed::Stopped);
    assert_eq!(told.slots, 0);
    a.settle();
    let pushed = alerts(&rig);
    assert!(
        pushed.iter().any(|text| text.starts_with("Pace: stopped, no agent starts a turn; until ")),
        "{pushed:?}"
    );
    // the pacer is no worker: no workers' index is written
    a.settle();
    assert!(!rig.root.path().join("state/workers").exists());
}

#[test]
fn agents_all_on_an_api_provider_are_not_stopped_by_the_subscription() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let a = rig.client();
    let (_session, mica) = rig.start(&a);
    // an API key's provider reports no usage, whatever its name
    mica.says(json!({"type":"provider-changed","name":"claude-code-opus","usage_limits":false}));
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(usage(clock.now(), Some(clock.now() + 3600)));
    a.settle();
    // (a set to the policy already chosen computes nothing new: economy)
    a.send(json!({"type":"pacing-set","policy":"economy"}));
    let told = pacing_until(&a, |pacing| pacing.policy == Policy::Economy);
    assert_eq!((told.in_use, told.slots, told.speed), (1, 1, Speed::Economy), "{told:?}");
    assert_ne!(told.reason, Reason::Window, "{told:?}");
    // back on the subscription: the rejected figure stops it
    mica.says(json!({"type":"provider-changed","name":"claude-code-opus-high","usage_limits":true}));
    a.settle();
    a.send(json!({"type":"pacing-set","policy":"finish"}));
    let told = pacing_until(&a, |pacing| pacing.speed == Speed::Stopped);
    assert_eq!(told.slots, 0);
    // a provider that doesn't say (an older MICA) counts as the subscription
    mica.says(json!({"type":"provider-changed","name":"anthropic/opus"}));
    a.settle();
    a.send(json!({"type":"pacing-set","policy":"economy"}));
    let told = pacing_until(&a, |pacing| pacing.policy == Policy::Economy);
    assert_eq!((told.slots, told.speed), (0, Speed::Stopped), "{told:?}");
}

#[test]
fn one_agent_on_the_subscription_paces_them_all_though_an_api_agent_works() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let (a, _session, mica) = caller(&rig);
    // the caller on an API key, in a turn; the subscription's window rejected
    mica.says(json!({"type":"provider-changed","name":"anthropic/opus","usage_limits":false}));
    mica.says(json!({"type":"title","activity":"working"}));
    mica.says(usage(clock.now(), Some(clock.now() + 3600)));
    a.settle();
    // its helper on the subscription (its provider not told yet): the
    // subscription's figures pace it, so its task is held, not run on the
    // API agent's `api_slots`
    let starter = format!("ms/{CALLER_STAMP}");
    let (new, scout) = scout(&rig, &a, &mica, json!({"name":"Scout","starter":starter}));
    assert!(scout.received().is_empty(), "{:?}", scout.received());
    assert_eq!(summary_of(&a, &new)["held"], "pace");
    let told = pacing_until(&rig.client(), |_| true);
    assert_eq!((told.slots, told.speed), (0, Speed::Stopped), "{told:?}");
    // held, it still counts: the minute's tick keeps the subscription's pace
    clock.advance(61);
    a.send(json!({"type":"pacing-set","policy":"economy"}));
    let told = pacing_until(&a, |pacing| pacing.policy == Policy::Economy);
    assert_eq!((told.slots, told.speed), (0, Speed::Stopped), "{told:?}");
    assert!(scout.received().is_empty(), "{:?}", scout.received());
}

#[test]
fn the_cold_resume_gate_gives_its_slot_back() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let a = rig.client();
    let (_session, mica) = rig.start(&a);
    mica.says(cold_gate());
    a.settle();
    a.send(json!({"type":"pacing-set","policy":"economy"}));
    let told = pacing_until(&a, |pacing| pacing.policy == Policy::Economy);
    assert_eq!(told.in_use, 0, "{told:?}");
    // an ordinary approval is in a turn
    mica.says(json!({"type":"approve","command":"rm x","detail":"",
        "choices":[{"id":"yes","label":"Yes"},{"id":"no","label":"No"}],"default":"no"}));
    a.settle();
    a.send(json!({"type":"pacing-set","policy":"finish"}));
    let told = pacing_until(&a, |pacing| pacing.policy == Policy::Finish);
    assert_eq!(told.in_use, 1, "{told:?}");
}

#[test]
fn an_override_that_ends_tells_the_phones() {
    let clock = Clock::new();
    let rig = rig(Policy::Finish, &clock);
    let a = rig.client();
    a.register(PHONE, "sandbox");
    a.send(json!({"type":"pacing-set","override":"economy","for":"30m"}));
    pacing_until(&a, |pacing| pacing.r#override.is_some());
    a.settle();
    assert!(alerts(&rig).is_empty());
    clock.advance(31 * 60);
    let (_session, mica) = rig.start(&a);
    mica.says(usage(clock.now(), None));
    let told = pacing_until(&a, |pacing| pacing.r#override.is_none());
    assert_eq!(told.effective_policy(), Policy::Finish);
    a.settle();
    let pushed = alerts(&rig);
    assert!(
        pushed.contains(&"Pace: the economy override has ended; back to finish".to_owned()),
        "{pushed:?}"
    );
}
