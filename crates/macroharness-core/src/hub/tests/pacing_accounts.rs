//! Which of `[pacing] accounts` are spent, through the hub
//! (`hub::pacing::accounts`): the names the record holds, in order, each
//! with its newest figures from the state directory. A hub not running, on
//! the pacer's fake clock.

use std::sync::Arc;

use super::*;
use crate::hub::pacing::accounts::ListedAccount;
use microprotocol::pacing::Policy;

pub(super) const NOW: i64 = 2_000_000;

/// a hub with `accounts` listed, under policy `finish`, whose record holds
/// `default` and `anthropic2` (active), with the figures `files` names
pub(super) fn hub_with(root: &Path, accounts: &[&str], files: &[(&str, Value)]) -> Hub {
    hub_made(root, accounts, files, |_| {})
}

/// `hub_with`, its settings changed by `tweak`
pub(super) fn hub_made(
    root: &Path,
    accounts: &[&str],
    files: &[(&str, Value)],
    tweak: impl FnOnce(&mut Settings),
) -> Hub {
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let record = json!({"active": "anthropic2", "accounts": {"default": {"dir": "a"}, "anthropic2": {"dir": "b"}}});
    std::fs::write(state.join("claude-accounts.json"), record.to_string()).unwrap();
    for (file, figures) in files {
        std::fs::write(state.join(file), json!({"claude-subscription": figures}).to_string()).unwrap();
    }
    let mut settings = Settings::new(root);
    settings.user_config = root.join("no-user-config");
    settings.state_dir = state;
    settings.pacing.policy = Some(Policy::Finish);
    settings.pacing.accounts = Some(accounts.iter().map(|name| (*name).to_owned()).collect());
    tweak(&mut settings);
    let (mut hub, _handle) = Hub::new(settings, Box::new(FakeSpawner::default()));
    hub.pacing.clock = Arc::new(|| NOW);
    hub
}

/// a Claude figure for `account`, its 5-hour window `used` and resetting at `resets_at`
pub(super) fn five_hour(account: &str, used: f64, resets_at: i64) -> Value {
    json!({
        "type": "usage-limits", "source": "claude-subscription", "account": account,
        "observed_at": NOW - 120, "status": "allowed",
        "windows": [{"name": "five_hour", "utilization": used, "resets_at": resets_at}],
    })
}

/// a listed account, not at 100%; `seen`: its figures, seen at `NOW - 120`
fn listed(name: &str, active: bool, spent: bool, lifted: bool, seen: bool) -> ListedAccount {
    let observed_at = seen.then_some(NOW - 120);
    let name = name.to_owned();
    let (spent_until, full, full_until) = (None, false, None);
    ListedAccount { name, active, spent, spent_until, full, full_until, lifted, observed_at }
}

#[test]
fn the_listed_accounts_come_in_order_each_spent_or_not_by_its_newest_figures() {
    let root = tempfile::tempdir().unwrap();
    let files = [
        // the active account's, past the reserve
        ("usage-limits.json", five_hour("anthropic2", 0.93, NOW + 600)),
        // the base account's: full, but its window has reset since
        ("usage-limits-default.json", five_hour("default", 1.0, NOW - 60)),
    ];
    // `work` isn't in the record: skipped; `anthropic` is `default`
    let mut hub = hub_with(root.path(), &["anthropic2", "work", "anthropic"], &files);
    // spent until its 5-hour window resets; not full
    let mut active = listed("anthropic2", true, true, false, true);
    active.spent_until = Some(NOW + 600);
    // the base account's at 100%, before its reset
    let full = ("usage-limits-default.json", five_hour("default", 1.0, NOW + 900));
    let other = tempfile::tempdir().unwrap();
    let mut base = hub_with(other.path(), &["anthropic2", "anthropic"], &[full]);
    let listed_base = base.pacing_accounts().remove(1);
    assert_eq!((listed_base.full, listed_base.full_until), (true, Some(NOW + 900)));
    assert_eq!(
        hub.pacing_accounts(),
        // the base account's reset is a minute past: lifted
        vec![active, listed("default", false, false, true, true)]
    );
    // logged once, however often it is read
    assert!(hub.pacing.unknown_accounts.contains("work"));
    assert_eq!(hub.pacing_accounts().len(), 2);
}

#[test]
fn an_account_with_no_figures_is_free() {
    let root = tempfile::tempdir().unwrap();
    let mut hub = hub_with(root.path(), &["default", "anthropic2"], &[]);
    assert_eq!(
        hub.pacing_accounts(),
        vec![listed("default", false, false, true, false), listed("anthropic2", true, false, true, false)]
    );
}

#[test]
fn anthropic1_is_the_base_account() {
    let root = tempfile::tempdir().unwrap();
    let mut hub = hub_with(root.path(), &["anthropic1", "anthropic2"], &[]);
    assert_eq!(
        hub.pacing_accounts(),
        vec![listed("default", false, false, true, false), listed("anthropic2", true, false, true, false)]
    );
}

#[test]
fn fewer_than_two_usable_accounts_is_no_list() {
    let root = tempfile::tempdir().unwrap();
    for accounts in [&["anthropic2"][..], &["anthropic2", "work"], &["default", "anthropic"], &[]] {
        let mut hub = hub_with(root.path(), accounts, &[]);
        assert_eq!(hub.pacing_accounts(), Vec::new(), "{accounts:?}");
    }
}
