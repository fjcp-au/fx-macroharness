//! The wire batch of mitp 1.109.0 through the hub: the ask id on the gates,
//! the `pause` reply, the account's usage limits, and the mail nudge's origin.

use super::pushes::{ask_of, push_rig, PHONE};
use super::*;
use microprotocol::ui_events::{UsageLimits, UsageSpend};

fn spend(source: &str, fetched_at: i64, used: i64) -> Value {
    json!({"type":"usage-spend","source":source,"fetched_at":fetched_at,"enabled":true,
        "used":{"amount_minor":used,"currency":"USD","exponent":2}})
}

fn held_spend(source: &str, fetched_at: i64, used: i64) -> Outbound {
    let figures = serde_json::from_value::<UsageSpend>(spend(source, fetched_at, used)).unwrap();
    Outbound::UsageSpend(Box::new(figures))
}

#[test]
fn the_spend_goes_to_every_client_when_newer_and_on_connect_once_held() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (_session, mica) = rig.start(&a);
    b.next();
    a.quiet();
    b.quiet();

    mica.says(spend("claude-subscription", 100, 5));
    assert_eq!(a.event()["type"], "usage-spend");
    assert_eq!(a.next(), held_spend("claude-subscription", 100, 5));
    assert_eq!(b.next(), held_spend("claude-subscription", 100, 5));

    // an older fetch replaces nothing
    mica.says(spend("claude-subscription", 50, 1));
    a.event();
    a.quiet();
    b.quiet();

    // a tie goes to the later arrival
    mica.says(spend("claude-subscription", 100, 7));
    a.event();
    assert_eq!(a.next(), held_spend("claude-subscription", 100, 7));
    assert_eq!(b.next(), held_spend("claude-subscription", 100, 7));

    // a client connecting later is told it, after its hello
    let late = rig.client();
    assert_eq!(late.next(), held_spend("claude-subscription", 100, 7));
    late.quiet();

    // the line a client reads is the protocol's own
    assert_eq!(
        serde_json::to_value(held_spend("claude-subscription", 100, 7)).unwrap(),
        spend("claude-subscription", 100, 7)
    );
}

fn limits(source: &str, observed_at: i64) -> Value {
    json!({"type":"usage-limits","source":source,"observed_at":observed_at,"status":"allowed"})
}

fn held(source: &str, observed_at: i64) -> Outbound {
    let figures = serde_json::from_value::<UsageLimits>(limits(source, observed_at)).unwrap();
    Outbound::UsageLimits(Box::new(figures))
}

#[test]
fn usage_limits_go_to_every_client_when_newer_and_on_connect_once_held() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (_session, mica) = rig.start(&a);
    b.next();

    // nothing is sent until some core has seen figures
    a.quiet();
    b.quiet();

    // the watcher gets MICA's own line too; the client with no session only
    // the account's
    mica.says(limits("claude-subscription", 100));
    assert_eq!(a.event()["type"], "usage-limits");
    assert_eq!(a.next(), held("claude-subscription", 100));
    assert_eq!(b.next(), held("claude-subscription", 100));

    // an older set from a slower session replaces nothing
    mica.says(limits("claude-subscription", 50));
    a.event();
    a.quiet();
    b.quiet();

    // a newer one, and one of another source, each kept
    mica.says(limits("claude-subscription", 200));
    a.event();
    assert_eq!(a.next(), held("claude-subscription", 200));
    assert_eq!(b.next(), held("claude-subscription", 200));
    mica.says(limits("other", 10));
    a.event();
    assert_eq!(a.next(), held("other", 10));
    assert_eq!(b.next(), held("other", 10));

    // a client connecting later is told the latest of each, after its hello
    let late = rig.client();
    assert_eq!(late.next(), held("claude-subscription", 200));
    assert_eq!(late.next(), held("other", 10));
    late.quiet();

    // the line a client reads is the protocol's own
    assert_eq!(
        serde_json::to_value(held("claude-subscription", 200)).unwrap(),
        limits("claude-subscription", 200)
    );
}

/// `value` with the Claude account `account` named in it
fn of(mut value: Value, account: &str) -> Value {
    value["account"] = json!(account);
    value
}

/// the line a client reads for `value`, a `usage-limits` or `usage-spend`
fn told(value: Value) -> Outbound {
    if value["type"] == "usage-spend" {
        Outbound::UsageSpend(Box::new(serde_json::from_value(value).unwrap()))
    } else {
        Outbound::UsageLimits(Box::new(serde_json::from_value(value).unwrap()))
    }
}

/// the test harness's state directory
fn state(rig: &Rig) -> std::path::PathBuf {
    let state = rig.root.path().join("ms/.microspace/test-state");
    std::fs::create_dir_all(&state).unwrap();
    state
}

/// a rig whose accounts record is read every 50 ms, not 3 s
fn quick_rig() -> Rig {
    Rig::with(|settings| settings.account_check = Duration::from_millis(50))
}

/// the accounts record, made active `active`, written whole
fn switch_to(rig: &Rig, active: &str) {
    let state = state(rig);
    let text = json!({"active": active, "accounts": {active: {"dir": "dir"}}}).to_string();
    let partial = state.join("claude-accounts.json.partial");
    std::fs::write(&partial, text).unwrap();
    std::fs::rename(partial, state.join("claude-accounts.json")).unwrap();
}

#[test]
fn only_the_active_accounts_figures_are_kept_and_told() {
    let rig = Rig::new();
    let (a, b) = (rig.client(), rig.client());
    let (_session, mica) = rig.start(&a);
    b.next();
    a.quiet();
    b.quiet();

    // no record: `default` is active, and a figure naming it counts
    mica.says(of(limits("claude-subscription", 100), "default"));
    a.event();
    a.next();
    assert_eq!(b.next(), told(of(limits("claude-subscription", 100), "default")));
    // a core still on another account is not heard
    mica.says(of(limits("claude-subscription", 200), "work"));
    mica.says(of(spend("claude-subscription", 200, 9), "work"));
    a.event();
    a.event();
    a.quiet();
    b.quiet();
    // another source has no account
    mica.says(of(limits("other", 10), "work"));
    a.event();
    a.next();
    assert_eq!(b.next(), told(of(limits("other", 10), "work")));
    let late = rig.client();
    assert_eq!(late.next(), told(of(limits("claude-subscription", 100), "default")));
    assert_eq!(late.next(), told(of(limits("other", 10), "work")));
    late.quiet();
}

#[test]
fn a_switch_tells_the_new_accounts_figures_from_its_files_and_drops_the_old() {
    let rig = quick_rig();
    let (a, b) = (rig.client(), rig.client());
    let (_session, mica) = rig.start(&a);
    b.next();
    a.quiet();
    b.quiet();
    mica.says(limits("claude-subscription", 100));
    mica.says(spend("claude-subscription", 100, 5));
    for _ in 0..2 {
        a.event();
        a.next();
    }
    assert_eq!(b.next(), held("claude-subscription", 100));
    assert_eq!(b.next(), held_spend("claude-subscription", 100, 5));

    // `work`'s figures as the files keep them: the limits moved into
    // `usage-limits.json` at the switch, an older set left in its own file
    let state = state(&rig);
    let work = of(limits("claude-subscription", 300), "work");
    let old = of(limits("claude-subscription", 150), "work");
    std::fs::write(
        state.join("usage-limits.json"),
        json!({"claude-subscription": work}).to_string(),
    )
    .unwrap();
    std::fs::write(
        state.join("usage-limits-work.json"),
        json!({"claude-subscription": old}).to_string(),
    )
    .unwrap();
    let mut spent = of(spend("claude-subscription", 300, 7), "work");
    spent["next_after"] = json!(400);
    std::fs::write(state.join("usage-spend-work.json"), spent.to_string()).unwrap();
    switch_to(&rig, "work");
    assert_eq!(b.next(), told(work.clone()));
    assert_eq!(b.next(), told(of(spend("claude-subscription", 300, 7), "work")));
    a.next();
    a.next();

    // the old account's core is not heard; the new one's is
    mica.says(limits("claude-subscription", 400));
    a.event();
    b.quiet();
    mica.says(of(limits("claude-subscription", 500), "work"));
    a.event();
    assert_eq!(b.next(), told(of(limits("claude-subscription", 500), "work")));
}

/// the next usage figures `client` is told, past any other line
fn next_figures(client: &Watcher) -> Outbound {
    loop {
        let out = client.next();
        if matches!(out, Outbound::UsageLimits(_) | Outbound::UsageSpend(_)) {
            return out;
        }
    }
}

#[test]
fn an_agents_figures_reach_every_client_after_a_switch_and_an_old_accounts_are_dropped() {
    let rig = quick_rig();
    let (a, b) = (rig.client(), rig.client());
    let (_session, mica) = rig.start(&a);
    switch_to(&rig, "work");
    // long enough for the record to be read again a few times
    std::thread::sleep(Duration::from_millis(250));
    b.settle();
    // the agent's first turn on the new account: its figures go to a
    // client that watches nothing
    let work = of(limits("claude-subscription", 300), "work");
    mica.says(work.clone());
    assert_eq!(next_figures(&b), told(work));
    let spent = of(spend("claude-subscription", 300, 7), "work");
    mica.says(spent.clone());
    assert_eq!(next_figures(&b), told(spent));
    // an old account's figures from it are not heard
    mica.says(limits("claude-subscription", 400));
    mica.says(of(spend("claude-subscription", 400, 9), "default"));
    std::thread::sleep(Duration::from_millis(150));
    b.settle();
    let late = rig.client();
    assert_eq!(next_figures(&late), told(of(limits("claude-subscription", 300), "work")));
    assert_eq!(next_figures(&late), told(of(spend("claude-subscription", 300, 7), "work")));
}

#[test]
fn a_switch_with_no_figures_on_file_tells_nothing_until_a_core_reports() {
    let rig = quick_rig();
    let (a, b) = (rig.client(), rig.client());
    let (_session, mica) = rig.start(&a);
    b.next();
    a.quiet();
    b.quiet();
    mica.says(limits("claude-subscription", 100));
    a.event();
    a.next();
    assert_eq!(b.next(), held("claude-subscription", 100));
    // a figure of `default` on file is not `home`'s
    std::fs::write(
        state(&rig).join("usage-limits.json"),
        json!({"claude-subscription": limits("claude-subscription", 300)}).to_string(),
    )
    .unwrap();
    switch_to(&rig, "home");
    // long enough for the record to be read again a few times
    std::thread::sleep(Duration::from_millis(250));
    b.quiet();
    // the old figures are dropped: a client connecting now is told none
    rig.client().quiet();
    mica.says(of(limits("claude-subscription", 200), "home"));
    a.event();
    assert_eq!(b.next(), told(of(limits("claude-subscription", 200), "home")));
}

#[test]
fn the_ask_id_on_a_gate_is_the_pushs_and_decide_takes_it_from_any_client() {
    let rig = push_rig();
    let (a, phone, other) = (rig.client(), rig.client(), rig.client());
    a.register(PHONE, "sandbox");
    let (session, mica) = rig.start(&a);
    phone.next();
    other.next();
    other.attach(&session);

    mica.says(json!({"type":"approve","command":"run-shell-unsandboxed: ls","detail":""}));
    let seen = a.event();
    assert_eq!(other.event(), seen);
    a.settle();
    let ask = ask_of(&rig.pusher.take()[0]);
    assert_eq!(seen["ask"], json!(ask), "the ask id the push carries");

    // a watcher that never saw the push decides by it
    other.send(json!({"type":"decide","req":"d","session":session,"ask":ask,"decision":"approve"}));
    assert!(matches!(
        other.wait_until(|line| matches!(line, Outbound::Decided { .. })),
        Outbound::Decided { .. }
    ));
    assert_eq!(mica.received(), [r#"{"type":"decision","answer":"y"}"#]);

    // the question gate carries one too, a newer one
    mica.says(json!({"type":"reply","request":"which?"}));
    let question = a.until_event("reply");
    assert_ne!(question["ask"], json!(ask));
    assert!(question["ask"].as_str().is_some_and(|ask| !ask.is_empty()));
    // a prompt gate has none
    mica.says(prompt());
    assert_eq!(a.until_event("prompt").get("ask"), None);
}

#[test]
fn pause_goes_to_the_mica_and_answers_the_gate() {
    let rig = Rig::new();
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    let pause = json!({"type":"input","req":"p","session":session,"payload":{"type":"pause"}});

    mica.says(json!({"type":"hello","protocol":2,"version":"1.109.0","features":["pause"]}));
    a.event();
    mica.says(prompt());
    a.event();
    a.send(pause);
    assert_eq!(
        a.next(),
        Outbound::GateResolved {
            session: session.clone(),
            gate: "prompt".into()
        }
    );
    assert_eq!(mica.received(), [r#"{"type":"pause"}"#]);
}

impl Watcher {
    /// the next event of `kind`, past anything else
    pub(super) fn until_event(&self, kind: &str) -> Value {
        loop {
            if let Outbound::Event { payload, .. } = self.line() {
                if payload["type"] == kind {
                    return payload;
                }
            }
        }
    }

    pub(super) fn wait_until(&self, wanted: impl Fn(&Outbound) -> bool) -> Outbound {
        loop {
            let line = self.line();
            if wanted(&line) {
                return line;
            }
        }
    }
}
