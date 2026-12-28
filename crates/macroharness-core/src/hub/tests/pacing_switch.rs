//! The switch of `[pacing] accounts`, through the hub
//! (`hub::pacing::switch`): a hub not running, on a clock of the test's own,
//! with a fake `--claude-account` that writes the record (or fails), each
//! check followed by the messages it caused.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use macroharness_spaces::account_switch::{AccountDone, AccountSwitcher};
use microprotocol::pacing::{AccountSwitch, Policy, SwitchWhy};

use super::pacing_accounts::{hub_made, NOW};
use crate::hub::pacing::switch::RETRY_AFTER;
use super::*;

/// `active` the record's, of the accounts `default`, `anthropic2` and `work`
fn record(state: &Path, active: &str) {
    let record = json!({"active": active, "accounts": {
        "default": {"dir": "a"}, "anthropic2": {"dir": "b"}, "work": {"dir": "c"}}});
    std::fs::write(state.join("claude-accounts.json"), record.to_string()).unwrap();
}

/// `--claude-account`, faked: each name asked for kept; the record's
/// `active` set to it, or a failure (`fail`), or both (`written_fail`)
#[derive(Clone)]
struct FakeSwitcher {
    asked: Arc<Mutex<Vec<String>>>,
    fail: Arc<AtomicBool>,
    written_fail: Arc<AtomicBool>,
    state: PathBuf,
}

impl AccountSwitcher for FakeSwitcher {
    fn switch(&mut self, _dir: PathBuf, name: String, done: AccountDone) {
        self.asked.lock().unwrap().push(name.clone());
        if self.fail.load(Ordering::SeqCst) {
            return done(Err("no such account".to_owned()));
        }
        record(&self.state, microprotocol_util::claude_accounts::stored(&name));
        if self.written_fail.load(Ordering::SeqCst) {
            return done(Err("exit status: 1".to_owned()));
        }
        done(Ok(()));
    }
}

struct Switch {
    hub: Hub,
    now: Arc<AtomicI64>,
    fake: FakeSwitcher,
    state: PathBuf,
    root: tempfile::TempDir,
}

impl Switch {
    /// `accounts` listed, the record's active account `active`
    fn new(accounts: &[&str], active: &str, tweak: impl FnOnce(&mut Settings)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut hub = hub_made(root.path(), accounts, &[], tweak);
        let state = root.path().join("state");
        record(&state, active);
        let now = Arc::new(AtomicI64::new(NOW));
        let clock = now.clone();
        hub.pacing.clock = Arc::new(move || clock.load(Ordering::SeqCst));
        let fake = FakeSwitcher {
            asked: Arc::default(),
            fail: Arc::default(),
            written_fail: Arc::default(),
            state: state.clone(),
        };
        hub.account_switcher = Box::new(fake.clone());
        Self { hub, now, fake, state, root }
    }

    fn at(&self, now: i64) {
        self.now.store(now, Ordering::SeqCst);
    }

    /// `account`'s figures: its 5-hour window `used`, resetting at
    /// `resets_at`, seen at `seen`
    fn figures(&self, account: &str, used: f64, resets_at: i64, seen: i64) {
        let figures = json!({
            "type": "usage-limits", "source": "claude-subscription", "account": account,
            "observed_at": seen, "status": "allowed",
            "windows": [{"name": "five_hour", "utilization": used, "resets_at": resets_at}],
        });
        let file = self.state.join(format!("usage-limits-{account}.json"));
        std::fs::write(file, json!({"claude-subscription": figures}).to_string()).unwrap();
    }

    /// `account`'s figures: its weekly window `used`, near its end
    /// (`allowed_warning`), resetting at `resets_at`, seen at `seen`
    fn weekly(&self, account: &str, used: f64, resets_at: i64, seen: i64) {
        let figures = json!({
            "type": "usage-limits", "source": "claude-subscription", "account": account,
            "observed_at": seen, "status": "allowed_warning", "resets_at": resets_at,
            "limiting_window": "seven_day",
            "windows": [{"name": "seven_day", "utilization": used, "resets_at": resets_at,
                "status": "allowed_warning"}],
        });
        let file = self.state.join(format!("usage-limits-{account}.json"));
        std::fs::write(file, json!({"claude-subscription": figures}).to_string()).unwrap();
    }

    /// the switch's check, and the messages it caused
    fn check(&mut self) {
        self.hub.pacing_switch_check();
        while let Ok(msg) = self.hub.rx.try_recv() {
            self.hub.handle(msg);
        }
    }

    fn asked(&self) -> Vec<String> {
        self.fake.asked.lock().unwrap().clone()
    }

    fn active(&self) -> String {
        let text = std::fs::read_to_string(self.state.join("claude-accounts.json")).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["active"].as_str().unwrap().to_owned()
    }

    fn last(&self) -> Option<AccountSwitch> {
        self.hub.pacing.switching.last.clone()
    }
}

fn switch(from: &str, to: &str, why: SwitchWhy) -> Option<AccountSwitch> {
    Some(AccountSwitch { from: from.to_owned(), to: to.to_owned(), why })
}

/// spent: used to 100%, past any reserve
const FULL: f64 = 1.0;

#[test]
fn a_spent_account_moves_on_and_back_once_the_first_has_reset_a_minute() {
    let mut rig = Switch::new(&["anthropic", "anthropic2"], "default", |_| {});
    rig.figures("default", FULL, NOW + 3600, NOW - 120);
    rig.check();
    assert_eq!(rig.asked(), ["anthropic2"]);
    assert_eq!(rig.active(), "anthropic2");
    assert_eq!(rig.last(), switch("default", "anthropic2", SwitchWhy::Spent));
    // on the pacing event too
    assert_eq!(rig.hub.pacing.last().unwrap().account_switch, rig.last());
    // reset, but not yet a minute past: stays
    rig.at(NOW + 3630);
    rig.check();
    assert_eq!(rig.asked(), ["anthropic2"]);
    rig.at(NOW + 3661);
    rig.check();
    // the stored name, which every MICA takes
    assert_eq!(rig.asked(), ["anthropic2", "default"]);
    assert_eq!(rig.active(), "default");
    assert_eq!(rig.last(), switch("anthropic2", "default", SwitchWhy::Lifted));
}

/// a reserve of 5%, under `maximum`, as the human has it
fn human_s(settings: &mut Settings) {
    settings.pacing.reserve = Some(0.05);
    settings.pacing.policy = Some(Policy::Maximum);
}

/// bug 091334, as at 17:11:48 and 17:12:08 on 2026-12-05: anthropic2 first,
/// a reserve of 5%, its weekly window at 95% (`allowed_warning`): moved on,
/// as spent, though anthropic1 was free; then a session still on it read
/// 94%, and the pacer moved back 20 seconds later, as lifted, though nothing
/// had reset
#[test]
fn an_account_is_used_to_the_full_and_not_moved_back_to_before_its_window_resets() {
    let mut rig = Switch::new(&["anthropic2", "anthropic1"], "anthropic2", human_s);
    let reset = NOW + 2 * 86_400;
    rig.weekly("anthropic2", 0.95, reset, NOW - 120);
    rig.check();
    // another account free: used to 100%, the pacer told to keep no reserve
    assert!(rig.asked().is_empty());
    assert!(rig.hub.pacing.switching.to_the_full);
    rig.weekly("anthropic2", 1.0, reset, NOW + 10);
    rig.at(NOW + 20);
    rig.check();
    assert_eq!(rig.asked(), ["default"]);
    assert_eq!(rig.last(), switch("anthropic2", "default", SwitchWhy::Spent));
    // a figure under the line, from a session still on it: stays
    rig.weekly("anthropic2", 0.94, reset, NOW + 30);
    rig.at(NOW + 40);
    rig.check();
    assert_eq!(rig.asked(), ["default"]);
    rig.at(reset - 1);
    rig.check();
    assert_eq!(rig.asked(), ["default"]);
    // its weekly window reset a minute ago: back
    rig.at(reset + 61);
    rig.check();
    assert_eq!(rig.asked(), ["default", "anthropic2"]);
    assert_eq!(rig.last(), switch("default", "anthropic2", SwitchWhy::Lifted));
}

/// 091334: the reserve is kept on the last free account
#[test]
fn the_last_free_account_still_stops_at_the_reserve() {
    let mut rig = Switch::new(&["anthropic2", "anthropic1"], "default", human_s);
    let reset = NOW + 2 * 86_400;
    rig.weekly("anthropic2", 1.0, reset, NOW - 120);
    rig.weekly("default", 0.95, reset, NOW - 120);
    rig.check();
    // the pacer keeps the configured reserve, and holds the agents at it
    assert!(rig.asked().is_empty());
    assert!(!rig.hub.pacing.switching.to_the_full);
    assert_eq!(rig.last(), switch("default", "default", SwitchWhy::AllSpent));
}

#[test]
fn an_account_found_spent_on_its_first_fresh_figures_is_skipped_for_a_while() {
    let mut rig = Switch::new(&["anthropic2", "work", "anthropic"], "anthropic2", |_| {});
    rig.figures("anthropic2", FULL, NOW + 5 * 3600, NOW - 120);
    rig.check();
    assert_eq!(rig.asked(), ["work"]);
    rig.at(NOW + 10);
    rig.check();
    // `work`'s first figures since the move: spent; on to the next (its
    // window resets before the skip is over)
    rig.figures("work", FULL, NOW + 300, NOW + 20);
    rig.at(NOW + 30);
    rig.check();
    assert_eq!(rig.asked(), ["work", "default"]);
    rig.at(NOW + 40);
    rig.check();
    // `work` free again, but skipped; `default` spent: none free
    rig.figures("work", 0.1, NOW + 5 * 3600, NOW + 45);
    rig.figures("default", FULL, NOW + 5 * 3600, NOW + 50);
    rig.at(NOW + 60);
    rig.check();
    assert_eq!(rig.asked(), ["work", "default"]);
    assert_eq!(rig.last(), switch("default", "default", SwitchWhy::AllSpent));
    rig.hub.pacing_compute();
    assert_eq!(rig.hub.pacing.last().unwrap().account_switch, rig.last());
    // the skip over: back to `work`
    rig.at(NOW + 30 + RETRY_AFTER);
    rig.check();
    assert_eq!(rig.asked(), ["work", "default", "work"]);
    assert_eq!(rig.last(), switch("default", "work", SwitchWhy::Spent));
}

#[test]
fn human_s_pick_is_pinned_until_it_is_spent() {
    let mut rig = Switch::new(&["anthropic", "anthropic2"], "default", |_| {});
    rig.check();
    // by hand: kept, though the first is free
    record(&rig.state, "anthropic2");
    rig.check();
    assert_eq!(rig.last(), switch("default", "anthropic2", SwitchWhy::Pinned));
    rig.at(NOW + 600);
    rig.check();
    assert!(rig.asked().is_empty());
    // spent: moved on, and the pin is gone
    rig.figures("anthropic2", FULL, NOW + 3600, NOW + 600);
    rig.check();
    assert_eq!(rig.asked(), ["default"]);
    assert_eq!(rig.last(), switch("anthropic2", "default", SwitchWhy::Spent));
    // by hand to one not listed, then to the first in the list: each told
    record(&rig.state, "work");
    rig.check();
    assert_eq!(rig.last(), switch("default", "work", SwitchWhy::Pinned));
    record(&rig.state, "default");
    rig.check();
    assert_eq!(rig.last(), switch("work", "default", SwitchWhy::Pinned));
    assert_eq!(rig.asked(), ["default"]);
}

#[test]
fn a_failed_run_is_told_and_tried_again_at_the_next_check() {
    let mut rig = Switch::new(&["anthropic", "anthropic2"], "default", |_| {});
    rig.figures("default", FULL, NOW + 3600, NOW - 120);
    rig.fake.fail.store(true, Ordering::SeqCst);
    rig.check();
    assert_eq!(rig.active(), "default");
    assert_eq!(rig.last(), switch("default", "anthropic2", SwitchWhy::Failed));
    rig.at(NOW + 60);
    rig.check();
    assert_eq!(rig.asked(), ["anthropic2", "anthropic2"]);
    rig.fake.fail.store(false, Ordering::SeqCst);
    rig.at(NOW + 120);
    rig.check();
    assert_eq!(rig.active(), "anthropic2");
    assert_eq!(rig.last(), switch("default", "anthropic2", SwitchWhy::Spent));
}

#[test]
fn a_run_that_wrote_the_record_then_failed_is_the_pacer_s_switch_not_a_hand_one() {
    let mut rig = Switch::new(&["anthropic", "anthropic2"], "default", |_| {});
    rig.figures("default", FULL, NOW + 3600, NOW - 120);
    rig.fake.written_fail.store(true, Ordering::SeqCst);
    rig.check();
    assert_eq!(rig.active(), "anthropic2");
    rig.at(NOW + 60);
    rig.check();
    // told as its own move, not pinned, and not asked again
    assert_eq!(rig.last(), switch("default", "anthropic2", SwitchWhy::Spent));
    assert_eq!(rig.asked(), ["anthropic2"]);
}

#[test]
fn each_new_switch_is_one_audit_line_with_the_names_as_shown() {
    let mut rig = Switch::new(&["anthropic", "anthropic2"], "default", |settings| {
        settings.audit_dir = Some(settings.root.join("audit"));
    });
    std::fs::create_dir_all(rig.root.path().join(".macrospace")).unwrap();
    rig.figures("default", FULL, NOW + 3600, NOW - 120);
    rig.fake.fail.store(true, Ordering::SeqCst);
    rig.check();
    // the same failure again: no second line
    rig.check();
    rig.fake.fail.store(false, Ordering::SeqCst);
    rig.check();
    assert!(rig.hub.audit.flush(Duration::from_secs(5)));
    let all = super::audit::entries(&rig.root.path().join("audit"));
    let lines: Vec<_> = all
        .iter()
        .filter(|entry| entry["event"] == "account-switch")
        .map(|entry| (entry["from"].clone(), entry["to"].clone(), entry["why"].clone()))
        .collect();
    assert_eq!(
        lines,
        [
            (json!("anthropic1"), json!("anthropic2"), json!("failed")),
            (json!("anthropic1"), json!("anthropic2"), json!("spent")),
        ]
    );
}
