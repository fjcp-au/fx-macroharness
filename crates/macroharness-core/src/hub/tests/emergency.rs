//! The emergency provider through the hub (fx-microprotocol's
//! `docs/emergency-provider.md`): the requests, the `claude-accounts` line
//! and the pushes. The switcher of inactive agents is a fake: the real one
//! runs `fx-microharness` (`macroharness_spaces::emergency_switch`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use macroharness_push::Message;
use macroharness_spaces::emergency_switch::{SwitchDone, Switcher};
use microprotocol::emergency_provider::{AgentResult, ClaudeAccounts, Outcome};
use microprotocol::file_session::About;
use microprotocol_util::clock::LocalTime;

use super::files::conversation;
use super::pushes::PHONE;
use super::*;

/// one switch asked of the fake: microspace, target, on, by
type Asked = (PathBuf, String, bool, String);

/// records each switch, and answers it `switched` at once
#[derive(Clone, Default)]
pub(super) struct FakeSwitcher {
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl FakeSwitcher {
    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }
}

impl Switcher for FakeSwitcher {
    fn switch(
        &mut self,
        microspace: PathBuf,
        target: String,
        on: bool,
        by: String,
        done: SwitchDone,
    ) {
        self.asked
            .lock()
            .unwrap()
            .push((microspace, target.clone(), on, by));
        done(AgentResult {
            agent: target,
            outcome: Outcome::Switched,
            ..Default::default()
        });
    }
}

const BOSS: &str = "2026-11-13-080000+1100";
const TABS: &str = "2026-11-13-100000+1100";
const NOTES: &str = "2026-11-13-120000+1100";

/// a rig whose accounts record is read every 50 ms, its summaries never
/// held back, over a macrospace that keeps state
fn rig() -> Rig {
    rig_after(|_| {})
}

/// [`rig`], once `before` has written into its state directory
fn rig_after(before: impl FnOnce(&std::path::Path)) -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let state = root.path().join("ms/.microspace/test-state");
    std::fs::create_dir_all(&state).unwrap();
    before(&state);
    Rig::over(root, |settings| {
        settings.summary_interval = Duration::ZERO;
        settings.account_check = Duration::from_millis(50);
    })
}

/// a folder agent of `ms`, running in a session of its own
fn running(rig: &Rig, stamp: &str, name: &str) -> (String, Fake) {
    conversation(rig.root.path(), &format!("{stamp}-{name}"), &About::Folder);
    let (session, mica) = rig.start(&rig.client());
    mica.says(json!({"type":"conversation-changed","id":name,"stamp":stamp}));
    (session, mica)
}

/// the `emergency-result` lines `mica` was sent
fn results_of(mica: &Fake) -> Vec<Value> {
    mica.received()
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["type"] == "emergency-result")
        .collect()
}

/// waits for what `ready` finds in `mica`'s lines
fn wait_for<T>(mica: &Fake, ready: impl Fn(&Fake) -> Option<T>) -> T {
    let until = std::time::Instant::now() + WAIT;
    loop {
        if let Some(found) = ready(mica) {
            return found;
        }
        assert!(std::time::Instant::now() < until, "{:?}", mica.received());
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_micas_emergency_on_for_all_switches_the_others_and_never_the_asker() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = running(&rig, TABS, "tabs");
    let a = rig.client();
    a.settle();

    boss.says(json!({"type":"emergency-on","req":"e1","all":true}));
    let answer = wait_for(&boss, |mica| results_of(mica).pop());
    assert_eq!(answer["req"], "e1");
    let results = answer["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{answer}");
    assert!(
        results.iter().all(|result| result["outcome"] == "switched"),
        "{answer}"
    );
    // the inactive one by MICA's command, by the asker
    let asked = rig.switcher.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1, format!("{NOTES}-notes"));
    assert!(asked[0].2);
    assert!(asked[0].3.ends_with("/boss"), "{asked:?}");
    // the active one at its next prompt, by the harness's own line
    assert!(!tabs
        .received()
        .iter()
        .any(|line| line.contains("/emergency-on")));
    tabs.says(prompt());
    wait_for(&tabs, |mica| {
        mica.received()
            .iter()
            .find(|line| line.contains("/emergency-on") && line.contains("harness"))
            .cloned()
    });
    // the asker never gets the line: it switches itself
    a.settle();
    assert!(!boss
        .received()
        .iter()
        .any(|line| line.contains("/emergency-on")));
}

#[test]
fn emergency_on_with_no_provider_is_refused_and_off_needs_none() {
    let rig = rig();
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let (_, boss) = running(&rig, BOSS, "boss");
    boss.says(json!({"type":"emergency-on","req":"e1","agents":["notes"]}));
    let answer = wait_for(&boss, |mica| results_of(mica).pop());
    assert!(
        answer["detail"]
            .as_str()
            .unwrap()
            .contains("emergency-provider"),
        "{answer}"
    );
    assert!(rig.switcher.asked().is_empty());

    boss.says(json!({"type":"emergency-off","req":"e2","agents":["notes","boss"]}));
    let answer = wait_for(&boss, |mica| {
        results_of(mica).into_iter().find(|r| r["req"] == "e2")
    });
    let results = answer["results"].as_array().unwrap();
    assert_eq!(results[0]["outcome"], "switched", "{answer}");
    assert_eq!(results[1]["outcome"], "already", "the asker: {answer}");
    assert!(!rig.switcher.asked()[0].2, "off");

    // a scope that names nothing
    boss.says(json!({"type":"emergency-on","req":"e3"}));
    let answer = wait_for(&boss, |mica| {
        results_of(mica).into_iter().find(|r| r["req"] == "e3")
    });
    assert!(
        answer["detail"].as_str().unwrap().contains("all"),
        "{answer}"
    );
}

#[test]
fn a_clients_emergency_on_is_by_human_and_answers_nothing() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let a = rig.client();
    a.send(json!({"type":"emergency-on","all":true}));
    a.settle();
    let asked = rig.switcher.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].3, microprotocol::agents::STARTER_FELIX);
}

/// the conversation of an agent on a file of `ms`, `c.md`
fn file_agent(rig: &Rig, id: &str) {
    let about = About::File {
        path: "c.md".into(),
        file_id: None,
        orphaned: false,
        hash: None,
        candidates: Vec::new(),
    };
    conversation(rig.root.path(), id, &about);
}

#[test]
fn all_reaches_inactive_agents_on_files_and_a_named_one_too() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    let file = format!("{NOTES}-c");
    file_agent(&rig, &file);
    let a = rig.client();
    a.send(json!({"type":"emergency-on","all":true}));
    a.settle();
    let asked = rig.switcher.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1, file);

    let (_, boss) = running(&rig, BOSS, "boss");
    boss.says(json!({"type":"emergency-off","req":"e1","agents":[file]}));
    let answer = wait_for(&boss, |mica| results_of(mica).pop());
    assert_eq!(answer["results"][0]["outcome"], "switched", "{answer}");
    let asked = rig.switcher.asked();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!((asked[1].1.as_str(), asked[1].2), (file.as_str(), false));
}

#[test]
fn all_reaches_a_lost_agent_through_the_switcher() {
    // a lost agent runs as a folder agent: it has a pin to switch (084222)
    let rig = rig();
    rig.starts.emergency("fireworks");
    let lost = super::files::file_package(rig.root.path(), "docs/gone.md.agent-test", NOTES);
    assert!(!lost.with_extension("").exists(), "its file is gone");
    let a = rig.client();
    a.send(json!({"type":"emergency-on","all":true}));
    a.settle();
    let asked = rig.switcher.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].1.contains("gone.md"), "{asked:?}");
    assert!(asked[0].2, "on: {asked:?}");
}

#[test]
fn an_active_agent_on_a_file_is_named_by_its_name_and_switched_at_its_prompt() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    file_agent(&rig, &format!("{NOTES}-c"));
    let (_, c) = rig.start(&rig.client());
    c.says(json!({"type":"conversation-changed","id":"c","stamp":NOTES}));
    let (_, boss) = running(&rig, BOSS, "boss");
    boss.says(json!({"type":"emergency-on","req":"e1","agents":["c"]}));
    let answer = wait_for(&boss, |mica| results_of(mica).pop());
    assert_eq!(answer["results"][0]["outcome"], "switched", "{answer}");
    // switched as any agent is, never by MICA's command
    assert!(rig.switcher.asked().is_empty());
    c.says(prompt());
    wait_for(&c, |mica| {
        mica.received()
            .iter()
            .find(|line| line.contains("/emergency-on") && line.contains("harness"))
            .cloned()
    });
}

#[test]
fn on_then_off_before_the_prompt_takes_the_held_line_back() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = running(&rig, TABS, "tabs");
    boss.says(json!({"type":"emergency-on","req":"e1","agents":["tabs"]}));
    wait_for(&boss, |mica| results_of(mica).pop());
    boss.says(json!({"type":"emergency-off","req":"e2","agents":["tabs"]}));
    let answer = wait_for(&boss, |mica| {
        results_of(mica).into_iter().find(|r| r["req"] == "e2")
    });
    assert_eq!(answer["results"][0]["outcome"], "switched", "{answer}");
    tabs.says(prompt());
    rig.client().settle();
    assert!(
        !tabs.received().iter().any(|line| line.contains("/emergency-")),
        "{:?}",
        tabs.received()
    );
    assert!(rig.switcher.asked().is_empty());
}

#[test]
fn a_held_line_goes_on_through_a_restart() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = running(&rig, TABS, "tabs");
    boss.says(json!({"type":"emergency-on","req":"e1","agents":["tabs"]}));
    wait_for(&boss, |mica| results_of(mica).pop());
    tabs.says(json!({"type":"restart-requested"}));
    rig.client().settle();
    tabs.events.exited(Some(0));
    // the new MICA is spawned once the hub has handled the exit
    super::wait_for("the restarted MICA", || rig.spawned() == 3);
    let new = rig.fake(2);
    new.says(prompt());
    wait_for(&new, |mica| {
        mica.received()
            .iter()
            .find(|line| line.contains("/emergency-on"))
            .cloned()
    });
    assert!(rig.switcher.asked().is_empty());
}

#[test]
fn a_held_line_whose_session_ends_is_done_by_micas_command() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = running(&rig, TABS, "tabs");
    boss.says(json!({"type":"emergency-on","req":"e1","agents":["tabs"]}));
    wait_for(&boss, |mica| results_of(mica).pop());
    tabs.events.exited(Some(1));
    rig.client().settle();
    let asked = rig.switcher.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1, TABS);
    assert!(asked[0].2);
    assert!(asked[0].3.ends_with("/boss"), "{asked:?}");
}

/// the next `claude-accounts` line `a` is told that `ready` takes
fn accounts_line(a: &Watcher, ready: impl Fn(&ClaudeAccounts) -> bool) -> ClaudeAccounts {
    loop {
        if let Outbound::ClaudeAccounts(line) = a.0.recv_timeout(WAIT).expect("a line in time") {
            if ready(&line) {
                return *line;
            }
        }
    }
}

/// the test harness's state directory
fn state(rig: &Rig) -> PathBuf {
    let state = rig.root.path().join("ms/.microspace/test-state");
    std::fs::create_dir_all(&state).unwrap();
    state
}

/// the accounts record: `active`, of `default` and `work`
fn record(rig: &Rig, active: &str) {
    std::fs::write(state(rig).join("claude-accounts.json"), accounts(active)).unwrap();
}

/// the accounts record's text
fn accounts(active: &str) -> String {
    json!({"active": active,
        "accounts": {"default": {"dir": "d"}, "work": {"dir": "w"}}})
    .to_string()
}

/// `work`'s figures, seen at `observed_at`, its 5-hour window as given
fn work(observed_at: i64, window: Value) -> Value {
    json!({"source":"claude-subscription","observed_at":observed_at,"status":"rejected",
        "limiting_window":"five_hour","windows":[window],"account":"work"})
}

#[test]
fn the_claude_accounts_line_has_every_accounts_newest_figures_and_the_providers() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    record(&rig, "default");
    let state = state(&rig);
    let default = json!({"source":"claude-subscription","observed_at":100,"status":"allowed"});
    std::fs::write(
        state.join("usage-limits.json"),
        json!({"claude-subscription": default}).to_string(),
    )
    .unwrap();
    let window = json!({"name":"five_hour","utilization":0.4});
    std::fs::write(
        state.join("usage-limits-work.json"),
        json!({"claude-subscription": work(200, window)}).to_string(),
    )
    .unwrap();
    let a = rig.client();
    a.send(json!({"type":"microspaces","req":"m"}));
    let line = accounts_line(&a, |line| !line.emergency_providers.is_empty());
    assert_eq!(line.emergency_providers, vec!["fireworks".to_owned()]);
    let names: Vec<&str> = line.accounts.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["default", "work"]);
    // 123640: each with its name to show, `default` as `anthropic1` (mitp 8.10.0)
    let shown: Vec<Option<&str>> = line.accounts.iter().map(|a| a.shown.as_deref()).collect();
    assert_eq!(shown, [Some("anthropic1"), Some("work")]);
    assert!(line.accounts[0].active && !line.accounts[1].active);
    let usage = line.accounts[0].usage.as_ref().unwrap();
    assert_eq!(
        (usage.observed_at, usage.account.as_deref()),
        (100, Some("default"))
    );
    assert_eq!(line.accounts[1].usage.as_ref().unwrap().observed_at, 200);

    // the active account's own report, newer than its file
    let (_, mica) = rig.start(&a);
    mica.says(
        json!({"type":"usage-limits","source":"claude-subscription","observed_at":300,
        "status":"allowed"}),
    );
    let line = accounts_line(&a, |line| {
        line.accounts[0]
            .usage
            .as_ref()
            .is_some_and(|usage| usage.observed_at == 300)
    });
    // names and figures only
    let told = serde_json::to_string(&line).unwrap();
    assert!(!told.contains("\"dir\""), "{told}");

    // a client attaching later is told it
    let late = rig.client();
    assert_eq!(accounts_line(&late, |_| true), line);
}

/// a Claude subscription's spend file, `fetched_at`, `used` cents, for `account`
fn spend_file(fetched_at: i64, used: i64, account: Option<&str>) -> String {
    let mut spend = json!({"source":"claude-subscription","fetched_at":fetched_at,
        "enabled":true,"used":{"amount_minor":used,"currency":"USD","exponent":2}});
    if let Some(account) = account {
        spend["account"] = json!(account);
    }
    spend.to_string()
}

/// each entry's spend: its account and fetch time
fn spends(line: &ClaudeAccounts) -> Vec<Option<(Option<String>, i64)>> {
    line.accounts
        .iter()
        .map(|entry| {
            let spend = entry.spend.as_ref()?;
            Some((spend.account.clone(), spend.fetched_at))
        })
        .collect()
}

#[test]
fn the_claude_accounts_line_has_each_accounts_spend_under_its_own_entry() {
    let rig = rig();
    record(&rig, "default");
    let state = state(&rig);
    std::fs::write(state.join("usage-spend.json"), spend_file(100, 5, None)).unwrap();
    std::fs::write(
        state.join("usage-spend-work.json"),
        spend_file(200, 7, Some("work")),
    )
    .unwrap();
    let a = rig.client();
    let line = accounts_line(&a, |line| line.accounts.iter().all(|a| a.spend.is_some()));
    let default = || Some("default".to_owned());
    let work = || Some("work".to_owned());
    assert_eq!(spends(&line), [Some((default(), 100)), Some((work(), 200))]);

    // the active account's own report, newer than its file
    let (_, mica) = rig.start(&a);
    mica.says(json!({"type":"usage-spend","source":"claude-subscription","fetched_at":300,
        "enabled":true,"used":{"amount_minor":9,"currency":"USD","exponent":2}}));
    let line = accounts_line(&a, |line| spends(line)[0] == Some((default(), 300)));
    assert_eq!(spends(&line)[1], Some((work(), 200)));

    // a client attaching later is told every account's
    let late = rig.client();
    assert_eq!(accounts_line(&late, |_| true), line);
}

#[test]
fn another_accounts_spend_in_the_shared_file_stays_out_of_defaults_entry() {
    let rig = rig();
    record(&rig, "default");
    let state = state(&rig);
    std::fs::write(
        state.join("usage-spend.json"),
        spend_file(300, 5, Some("work")),
    )
    .unwrap();
    std::fs::write(
        state.join("usage-spend-work.json"),
        spend_file(200, 7, Some("work")),
    )
    .unwrap();
    let a = rig.client();
    let line = accounts_line(&a, |line| line.accounts[1].spend.is_some());
    assert_eq!(spends(&line), [None, Some((Some("work".to_owned()), 300))]);
}

#[test]
fn a_non_active_accounts_reset_is_pushed_once_per_window_and_reset() {
    let now = LocalTime::now().epoch;
    let write = |state: &std::path::Path, observed: i64, reset: i64| {
        let window = json!({"name":"five_hour","status":"rejected","resets_at":reset});
        std::fs::write(
            state.join("usage-limits-work.json"),
            json!({"claude-subscription": work(observed, window)}).to_string(),
        )
        .unwrap();
    };
    // a reset already past when the harness first looks: recorded, not pushed
    let rig = rig_after(|state| {
        std::fs::write(state.join("claude-accounts.json"), accounts("default")).unwrap();
        write(state, 100, now - 60);
    });
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let state = state(&rig);
    let until = std::time::Instant::now() + WAIT;
    while !state.join("account-resets.json").exists() {
        assert!(std::time::Instant::now() < until, "no account-resets.json");
        thread::sleep(Duration::from_millis(10));
    }
    a.settle();
    assert!(rig.pusher.take().is_empty());
    let resets = std::fs::read_to_string(state.join("account-resets.json")).unwrap();
    assert!(resets.contains("five_hour"), "{resets}");

    // a later reset: pushed, once
    write(&state, 200, now - 30);
    accounts_line(&a, |line| {
        line.accounts[1].usage.as_ref().unwrap().observed_at == 200
    });
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let Message::Alert {
        text, collapse_id, ..
    } = &pushes[0].message
    else {
        panic!("an alert: {pushes:?}")
    };
    assert_eq!(collapse_id, "account-reset");
    assert!(text.contains("work") && text.contains("5-hour"), "{text}");
    assert_eq!(pushes[0].custom["account"], "work");
    thread::sleep(Duration::from_millis(150));
    a.settle();
    assert!(rig.pusher.take().is_empty(), "once per window and reset");
}

#[test]
fn the_base_accounts_reset_push_shows_anthropic_and_keeps_the_stored_name() {
    // 123640: `default`, not active, its weekly window reset
    let now = LocalTime::now().epoch;
    let write = |state: &std::path::Path, observed: i64, reset: i64| {
        let window = json!({"name":"seven_day","status":"rejected","resets_at":reset});
        let figures = json!({"source":"claude-subscription","observed_at":observed,
            "status":"rejected","limiting_window":"seven_day","windows":[window]});
        std::fs::write(
            state.join("usage-limits.json"),
            json!({"claude-subscription": figures}).to_string(),
        )
        .unwrap();
    };
    // the first look is a baseline: recorded, not pushed
    let rig = rig_after(|state| {
        std::fs::write(state.join("claude-accounts.json"), accounts("work")).unwrap();
        write(state, 100, now - 60);
    });
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let state = state(&rig);
    let until = std::time::Instant::now() + WAIT;
    while !state.join("account-resets.json").exists() {
        assert!(std::time::Instant::now() < until, "no account-resets.json");
        thread::sleep(Duration::from_millis(10));
    }
    a.settle();
    assert!(rig.pusher.take().is_empty());

    write(&state, 200, now - 30);
    accounts_line(&a, |line| {
        line.accounts[0].usage.as_ref().is_some_and(|usage| usage.observed_at == 200)
    });
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let Message::Alert { text, .. } = &pushes[0].message else {
        panic!("an alert: {pushes:?}")
    };
    assert!(text.starts_with("Claude account anthropic1: "), "{text}");
    assert!(!text.contains("default"), "{text}");
    assert_eq!(pushes[0].custom["account"], "default");
}

/// whether `a` is told a `claude-accounts` line naming a provider while
/// lines keep coming (each within 300 ms)
fn told_a_provider(a: &Watcher) -> bool {
    let mut told = false;
    while let Some(line) = a.0.recv_timeout(Duration::from_millis(300)) {
        if let Outbound::ClaudeAccounts(line) = line {
            told |= !line.emergency_providers.is_empty();
        }
    }
    told
}

#[test]
fn the_provider_cache_is_read_again_on_a_new_listing() {
    let rig = rig();
    let a = rig.client();
    a.send(json!({"type":"microspaces","req":"m"}));
    // the cache has read the microspace's config, naming no provider
    assert!(!told_a_provider(&a));
    rig.starts.emergency("fireworks");
    assert!(!told_a_provider(&a), "cached until the listing changes");
    std::fs::create_dir_all(rig.root.path().join("ms2/.microspace")).unwrap();
    a.send(json!({"type":"microspaces","req":"m2"}));
    let line = accounts_line(&a, |line| !line.emergency_providers.is_empty());
    assert_eq!(line.emergency_providers, vec!["fireworks".to_owned()]);
}

#[test]
fn a_request_sees_a_provider_set_after_the_cache_was_read() {
    let rig = rig();
    conversation(rig.root.path(), &format!("{NOTES}-notes"), &About::Folder);
    let a = rig.client();
    a.send(json!({"type":"microspaces","req":"m"}));
    let (_, boss) = running(&rig, BOSS, "boss");
    assert!(!told_a_provider(&a));
    rig.starts.emergency("fireworks");
    boss.says(json!({"type":"emergency-on","req":"e1","agents":["notes"]}));
    let answer = wait_for(&boss, |mica| results_of(mica).pop());
    assert_eq!(answer["results"][0]["outcome"], "switched", "{answer}");
    // and the line has it from the request's read, the listing unchanged
    let line = accounts_line(&a, |line| !line.emergency_providers.is_empty());
    assert_eq!(line.emergency_providers, vec!["fireworks".to_owned()]);
}

#[test]
fn a_damaged_resets_file_is_taken_as_a_baseline() {
    let now = LocalTime::now().epoch;
    let rig = rig_after(|state| {
        std::fs::write(state.join("claude-accounts.json"), accounts("default")).unwrap();
        std::fs::write(state.join("account-resets.json"), "{damaged").unwrap();
        let window = json!({"name":"five_hour","status":"rejected","resets_at":now - 60});
        std::fs::write(
            state.join("usage-limits-work.json"),
            json!({"claude-subscription": work(100, window)}).to_string(),
        )
        .unwrap();
    });
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let file = state(&rig).join("account-resets.json");
    let until = std::time::Instant::now() + WAIT;
    while !std::fs::read_to_string(&file).unwrap().contains("five_hour") {
        assert!(std::time::Instant::now() < until, "not rewritten");
        thread::sleep(Duration::from_millis(10));
    }
    thread::sleep(Duration::from_millis(150));
    a.settle();
    assert!(rig.pusher.take().is_empty(), "recorded, not pushed");
}

#[test]
fn a_limit_the_emergency_provider_could_lift_has_its_category() {
    let rig = rig();
    rig.starts.emergency("fireworks");
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let (_, tabs) = running(&rig, TABS, "tabs");
    a.settle();
    rig.pusher.take();
    let resets = LocalTime::now().epoch + 3600;
    tabs.says(
        json!({"type":"limit","limit":{"kind":"window","source":"claude-subscription",
        "window":"five_hour","resets_at":resets}}),
    );
    a.settle();
    let pushes = rig.pusher.take();
    let Message::Alert { category, .. } = &pushes[0].message else {
        panic!("an alert: {pushes:?}")
    };
    assert_eq!(category.as_deref(), Some("limited-emergency"));
    assert_eq!(pushes[0].custom["emergency"], true);
}

#[test]
fn claude_with_quota_again_while_agents_are_switched_is_pushed() {
    let rig = rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let (_, tabs) = running(&rig, TABS, "tabs");
    let limits = |observed: i64, status: &str| {
        json!({"type":"usage-limits","source":"claude-subscription","observed_at":observed,
            "status":status})
    };
    tabs.says(
        json!({"type":"provider-changed","name":"fireworks/kimi","emergency":true,
        "emergency_provider":"fireworks"}),
    );
    tabs.says(limits(100, "rejected"));
    a.settle();
    rig.pusher.take();
    tabs.says(limits(200, "allowed"));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let Message::Alert { category, text, .. } = &pushes[0].message else {
        panic!("an alert: {pushes:?}")
    };
    assert_eq!(category.as_deref(), Some("emergency-over"));
    assert!(text.contains("1 agent"), "{text}");
    // allowed again: no repeat
    tabs.says(limits(300, "allowed"));
    a.settle();
    assert!(rig.pusher.take().is_empty());
}

#[test]
fn claude_with_quota_again_counts_the_inactive_agents_switched_too() {
    let rig = rig();
    // an inactive folder agent of `ms` and an inactive one on a file (one
    // kind of agent, 084222), each switched in its meta
    let on_file = About::File {
        path: "c.md".into(),
        file_id: None,
        orphaned: false,
        hash: None,
        candidates: Vec::new(),
    };
    let switched = json!({"provider":"fireworks","since":"2026-11-28 14:00:00+11:00","by":microprotocol::agents::STARTER_FELIX});
    for (id, about) in [(format!("{NOTES}-notes"), About::Folder), (format!("{BOSS}-c"), on_file)] {
        conversation(rig.root.path(), &id, &about);
        let meta = json!({"format":"mica-conversation-meta","version":2,"about":about,
            "emergency":switched});
        std::fs::write(
            super::files::convos(rig.root.path()).join(&id).join("meta.json"),
            meta.to_string(),
        )
        .unwrap();
    }
    let a = rig.client();
    a.register(PHONE, "sandbox");
    a.send(json!({"type":"microspaces","req":"m"}));
    let (_, tabs) = running(&rig, TABS, "tabs");
    let limits = |observed: i64, status: &str| {
        json!({"type":"usage-limits","source":"claude-subscription","observed_at":observed,
            "status":status})
    };
    tabs.says(
        json!({"type":"provider-changed","name":"fireworks/kimi","emergency":true,
        "emergency_provider":"fireworks"}),
    );
    tabs.says(limits(100, "rejected"));
    a.settle();
    rig.pusher.take();
    tabs.says(limits(200, "allowed"));
    a.settle();
    let pushes = rig.pusher.take();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let Message::Alert { text, .. } = &pushes[0].message else {
        panic!("an alert: {pushes:?}")
    };
    assert!(text.contains("3 agents are"), "the running one and the inactive two: {text}");
    assert_eq!(pushes[0].custom["switched"], 3);
}

#[test]
fn claude_with_quota_again_and_no_agent_switched_is_not_pushed() {
    let rig = rig();
    let a = rig.client();
    a.register(PHONE, "sandbox");
    let (_, tabs) = running(&rig, TABS, "tabs");
    let limits = |observed: i64, status: &str| {
        json!({"type":"usage-limits","source":"claude-subscription","observed_at":observed,
            "status":status})
    };
    tabs.says(limits(100, "rejected"));
    a.settle();
    rig.pusher.take();
    tabs.says(limits(200, "allowed"));
    a.settle();
    let pushes = rig.pusher.take();
    assert!(
        !pushes.iter().any(|push| matches!(&push.message,
            Message::Alert { category, .. } if category.as_deref() == Some("emergency-over"))),
        "{pushes:?}"
    );
}
