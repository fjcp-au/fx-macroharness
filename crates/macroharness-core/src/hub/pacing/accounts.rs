//! Which of `[pacing] accounts` are spent (213420; design: the suite's design repo's
//! `docs/2026-12-02-pacer-switches-accounts-design.md`, "The switch"). The
//! switch itself (move on, move back, the pin) reads this (`switch`).
//!
//! - **The list:** `[pacing] accounts`, preferred first
//!   - a name the accounts record (`claude-accounts.json`) doesn't hold is
//!     logged, once per name, and skipped; never fatal
//!   - `anthropic1` and `anthropic` are the base account, `default`
//!     (mitp's `claude_accounts::stored`)
//!   - fewer than two accounts left: no list, so no switching
//! - **Spent:** the pacer would give the account 0 slots for quota
//!   - a paced window (5-hour, weekly) at or over `1 - reserve`
//!   - or its figures rejected with a reset ahead (as a whole, or a paced
//!     window's)
//!   - the policy doesn't count, but under `off` only a rejection does
//! - **The figures:** each account's newest, as the `claude-accounts` line
//!   has them (`account_figures`)
//!   - a window whose reset is past counts as 0%
//!   - no figures at all: free
//! - **Full:** spent with no reserve: a paced window at 100%, or rejected;
//!   the switch reads it for the active account while another is free, so
//!   each account is used to 100% and the reserve kept on the last (091334)
//! - **Lifted:** free as at `LIFT_GRACE` ago, so a reset counts only once it
//!   is at least that far past
//! - **`spent` and the pacer's slots:** `spent` counts any rejection of the
//!   whole figure, while the pacer counts one only through the limiting
//!   window, and otherwise falls to its credit rule; so with
//!   `credit_per_day` above 0, an account the pacer still gives credit slots
//!   is spent here: right for "spent for quota"

use microprotocol::emergency_provider::AccountFigures;
use microprotocol::pacing::Policy;
use microprotocol::ui_events::UsageLimits;
use microprotocol_util::claude_accounts::stored;

use super::pacer::paced;
use super::switch::LIFT_GRACE;
use super::{config_of, Hub};

/// the status that stops the agents
const REJECTED: &str = "rejected";

/// one listed account, as the switch reads it
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::hub) struct ListedAccount {
    /// its stored name (`default` for the base account)
    pub name: String,
    /// whether it is the record's active account
    pub active: bool,
    /// whether the pacer would give it no slot for quota
    pub spent: bool,
    /// when what spends it resets (the latest, when several do); none when
    /// it isn't spent, or no reset is known
    pub spent_until: Option<i64>,
    /// whether it is spent with no reserve: used to 100%, or rejected
    pub full: bool,
    /// `spent_until` for `full`
    pub full_until: Option<i64>,
    /// whether it was free as at `LIFT_GRACE` ago: a reset at least that
    /// far past
    pub lifted: bool,
    /// when its newest figures were seen; none without figures
    pub observed_at: Option<i64>,
}

/// `account` of the `claude-accounts` line, as the switch reads it
fn listed(account: &AccountFigures, reserve: f64, policy: Policy, now: i64) -> ListedAccount {
    let usage = account.usage.as_ref();
    let until = spent_until(usage, reserve, policy, now);
    let full = spent_until(usage, 0.0, policy, now);
    ListedAccount {
        name: account.name.clone(),
        active: account.active,
        spent: until.is_some(),
        spent_until: until.flatten(),
        full: full.is_some(),
        full_until: full.flatten(),
        lifted: !spent(usage, reserve, policy, now - LIFT_GRACE),
        observed_at: usage.map(|figures| figures.observed_at),
    }
}

/// whether an account with `figures` is spent at `now`, with the pacer's
/// `reserve` and its policy in force
pub(super) fn spent(figures: Option<&UsageLimits>, reserve: f64, policy: Policy, now: i64) -> bool {
    spent_until(figures, reserve, policy, now).is_some()
}

/// `spent`, and if so, when what spends it resets: the latest reset of
/// the whole figure's rejection and of each window that spends it (none
/// when no reset is known)
fn spent_until(figures: Option<&UsageLimits>, reserve: f64, policy: Policy, now: i64) -> Option<Option<i64>> {
    let limits = figures?;
    let ahead = |at: Option<i64>| at.is_none_or(|at| at > now);
    let mut resets = Vec::new();
    if limits.status.as_deref() == Some(REJECTED) && ahead(limits.resets_at) {
        resets.push(limits.resets_at);
    }
    for window in limits.windows.iter().filter(|window| paced(&window.name)) {
        let resets_at = window.resets_at.or(limits.resets_at);
        let over = policy != Policy::Off && window.fraction().is_some_and(|u| (1.0 - reserve) - u <= 0.0);
        if ahead(resets_at) && (window.status.as_deref() == Some(REJECTED) || over) {
            resets.push(resets_at);
        }
    }
    (!resets.is_empty()).then(|| resets.into_iter().flatten().max())
}

impl Hub {
    /// `[pacing] accounts` as the record holds them, preferred first, each
    /// with whether it is spent; empty when fewer than two are usable
    #[cfg(test)]
    pub(in crate::hub) fn pacing_accounts(&mut self) -> Vec<ListedAccount> {
        self.pacing_accounts_read().0
    }

    /// `pacing_accounts`, and the record's active account (listed or not)
    pub(in crate::hub) fn pacing_accounts_read(&mut self) -> (Vec<ListedAccount>, Option<ListedAccount>) {
        let Some(names) = self.settings.pacing.accounts.clone().filter(|names| names.len() >= 2) else {
            return (Vec::new(), None);
        };
        let line = self.claude_accounts_now();
        let now = self.pacing_now();
        let reserve = config_of(&self.settings.pacing).reserve;
        let policy = self.pacer().effective();
        let mut accounts = Vec::new();
        for name in names {
            let held = |wanted: &str| line.accounts.iter().find(|account| account.name == wanted);
            // `anthropic1` and `anthropic` are the record's `default`
            let Some(account) = held(stored(&name)) else {
                if self.pacing.unknown_accounts.insert(name.clone()) {
                    tracing::warn!("pacing: no Claude account {name} in the accounts record; skipped");
                }
                continue;
            };
            if accounts.iter().any(|listed: &ListedAccount| listed.name == account.name) {
                continue;
            }
            accounts.push(listed(account, reserve, policy, now));
        }
        if accounts.len() < 2 {
            return (Vec::new(), None);
        }
        let active = line
            .accounts
            .iter()
            .find(|account| account.active)
            .map(|account| listed(account, reserve, policy, now));
        (accounts, active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_000_000;

    fn figures(value: serde_json::Value) -> UsageLimits {
        let mut value = value;
        value["type"] = json!("usage-limits");
        value["source"] = json!("claude-subscription");
        value["observed_at"] = json!(NOW - 60);
        serde_json::from_value(value).unwrap()
    }

    fn window(name: &str, used: f64, resets_at: i64) -> serde_json::Value {
        json!({"name": name, "utilization": used, "resets_at": resets_at})
    }

    #[test]
    fn no_figures_is_free() {
        assert!(!spent(None, 0.1, Policy::Finish, NOW));
    }

    #[test]
    fn a_paced_window_at_or_over_the_reserve_is_spent_under_its_reset() {
        let at = |used: f64| figures(json!({"status": "allowed", "windows": [window("five_hour", used, NOW + 600)]}));
        assert!(!spent(Some(&at(0.89)), 0.1, Policy::Finish, NOW));
        assert!(spent(Some(&at(0.9)), 0.1, Policy::Finish, NOW));
        assert!(spent(Some(&at(0.95)), 0.1, Policy::Economy, NOW));
        assert!(!spent(Some(&at(0.95)), 0.0, Policy::Maximum, NOW));
        // the weekly window counts the same
        let weekly = figures(json!({"windows": [window("seven_day", 0.92, NOW + 3600)]}));
        assert!(spent(Some(&weekly), 0.1, Policy::Finish, NOW));
        // a window the pacer doesn't pace (a model's weekly) doesn't
        let model = figures(json!({"windows": [window("seven_day_opus", 0.99, NOW + 3600)]}));
        assert!(!spent(Some(&model), 0.1, Policy::Finish, NOW));
    }

    #[test]
    fn a_window_whose_reset_is_past_counts_as_nothing_used() {
        let past = figures(json!({"windows": [window("five_hour", 1.0, NOW - 1)]}));
        assert!(!spent(Some(&past), 0.1, Policy::Finish, NOW));
        let rejected = figures(json!({"windows": [{"name": "five_hour", "utilization": 1.0, "status": "rejected", "resets_at": NOW}]}));
        assert!(!spent(Some(&rejected), 0.1, Policy::Finish, NOW));
        let whole = figures(json!({"status": "rejected", "resets_at": NOW - 30, "windows": []}));
        assert!(!spent(Some(&whole), 0.1, Policy::Finish, NOW));
    }

    #[test]
    fn rejected_with_a_reset_ahead_is_spent_whatever_the_policy() {
        let whole = figures(json!({"status": "rejected", "resets_at": NOW + 600, "windows": [window("five_hour", 0.5, NOW + 600)]}));
        let window = figures(json!({"windows": [{"name": "seven_day", "utilization": 0.5, "status": "rejected", "resets_at": NOW + 600}]}));
        for policy in [Policy::Finish, Policy::Economy, Policy::Maximum, Policy::Off] {
            assert!(spent(Some(&whole), 0.1, policy, NOW), "{policy:?}");
            assert!(spent(Some(&window), 0.1, policy, NOW), "{policy:?}");
        }
    }

    #[test]
    fn a_spent_account_is_free_again_at_the_latest_reset_of_what_spends_it() {
        let both = figures(json!({"status": "rejected", "resets_at": NOW + 600, "windows": [
            window("five_hour", 0.95, NOW + 900), window("seven_day", 0.97, NOW + 86_400),
            window("seven_day_opus", 1.0, NOW + 2 * 86_400)]}));
        assert_eq!(spent_until(Some(&both), 0.1, Policy::Finish, NOW), Some(Some(NOW + 86_400)));
        // only the 5-hour window over the line
        let five = figures(json!({"windows": [window("five_hour", 0.95, NOW + 900), window("seven_day", 0.5, NOW + 86_400)]}));
        assert_eq!(spent_until(Some(&five), 0.1, Policy::Finish, NOW), Some(Some(NOW + 900)));
        // no reset known; and free
        let unknown = figures(json!({"status": "rejected", "windows": []}));
        assert_eq!(spent_until(Some(&unknown), 0.1, Policy::Finish, NOW), Some(None));
        let free = figures(json!({"windows": [window("five_hour", 0.5, NOW + 900)]}));
        assert_eq!(spent_until(Some(&free), 0.1, Policy::Finish, NOW), None);
    }

    #[test]
    fn under_off_only_a_rejection_spends_an_account() {
        let full = figures(json!({"status": "allowed", "windows": [window("five_hour", 0.97, NOW + 600)]}));
        assert!(spent(Some(&full), 0.1, Policy::Finish, NOW));
        assert!(!spent(Some(&full), 0.1, Policy::Off, NOW));
    }
}
