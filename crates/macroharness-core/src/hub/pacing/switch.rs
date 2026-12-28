//! The switch of `[pacing] accounts` (213420; design: the suite's design repo's
//! `docs/2026-12-02-pacer-switches-accounts-design.md`, "The switch"; wire:
//! fx-microprotocol's `docs/pacing.md`, the `account_switch` field). Which
//! accounts are spent is `accounts`'s.
//!
//! - **When it checks:** on the minute tick, and when the active account's
//!   figures arrive; never while a run of its own is under way
//! - **Move on:** the active account is spent: the first other account in
//!   the list that is free (an earlier one only once lifted), why `spent`;
//!   none free: `all-spent`, and the pacer holds every agent
//! - **Move back:** an earlier account in the list is lifted (free, its
//!   reset at least `LIFT_GRACE` past), why `lifted`
//! - **No flapping:** an account the pacer moved to and found spent on its
//!   first fresh figures (seen after the move) is skipped for `RETRY_AFTER`;
//!   an account the pacer leaves as spent is skipped until what spent it
//!   resets, plus `LIFT_GRACE` (`RETRY_AFTER` from now when no reset is
//!   known), whatever its figures say meanwhile: a figure that bounces
//!   about the line is not a reset (bug 091334)
//! - **The human's pin:** a change of the record's `active` to a name the pacer
//!   didn't ask for is a hand switch (another harness's looks the same), why
//!   `pinned`; the pacer moves away from it only once it is spent; the pin
//!   clears then, or on a hand switch to the first account in the list
//! - **An active account not in the list** is left alone until it is spent
//! - **How:** `fx-microharness --claude-account NAME`
//!   (`macroharness_spaces::account_switch`), off the hub's thread; the
//!   record's change then reaches the hub as any switch does
//!   (`account_watch`); a failed run is logged, why `failed`, and tried
//!   again at the next tick
//! - **Told:** the latest switch is the `pacing` event's `account_switch`
//!   until the next; absent before the first; each new one is one audit
//!   `harness` line (`account-switch`), the only record of it

use std::collections::BTreeMap;
use std::time::Instant;

use microprotocol::pacing::{AccountSwitch, SwitchWhy};
use microprotocol_util::audit::KIND_HARNESS;
use microprotocol_util::claude_accounts;
use serde_json::json;

use super::accounts::ListedAccount;
use super::super::{auditing, Hub, HubMsg};

/// how far past its reset an earlier account must be before the pacer
/// moves back to it, so the reset has truly happened
pub(in crate::hub) const LIFT_GRACE: i64 = 60;

/// how long an account found spent on its first fresh figures is skipped
pub(in crate::hub) const RETRY_AFTER: i64 = 10 * 60;

/// the switch's own state
#[derive(Debug, Default)]
pub(in crate::hub) struct Switching {
    /// the record's active account as the switch last saw it
    seen: Option<String>,
    /// the switch of a run that failed, until the record is next read: a
    /// run that wrote the record but exited non-zero still made this
    /// switch, not the human's hand
    asked: Option<AccountSwitch>,
    /// the run under way
    running: Option<AccountSwitch>,
    /// The human's own pick, kept until it is spent
    pin: Option<String>,
    /// the account the pacer moved to, and when that showed, until its
    /// first fresh figures
    landed: Option<(String, i64)>,
    /// the accounts skipped, until when (`skip`)
    skipped: BTreeMap<String, i64>,
    /// another listed account is free to move to: the active one is used
    /// to 100%, the reserve kept for the last free one (091334)
    pub(in crate::hub) to_the_full: bool,
    /// the latest switch, on every `pacing` event
    pub(in crate::hub) last: Option<AccountSwitch>,
}

/// what the switch does
#[derive(Debug, PartialEq, Eq)]
enum Move {
    Stay,
    To(String, SwitchWhy),
    AllSpent,
}

/// the move from `active`, with `accounts` listed and the accounts
/// `skipped`, and the human's `pin`
fn choose(
    accounts: &[ListedAccount],
    active: &ListedAccount,
    pin: Option<&str>,
    skipped: impl Fn(&str) -> bool,
) -> Move {
    if active.spent {
        return next_free(accounts, active, &skipped).map_or(Move::AllSpent, |account| {
            Move::To(account.name.clone(), SwitchWhy::Spent)
        });
    }
    let Some(at) = accounts.iter().position(|account| account.name == active.name) else {
        return Move::Stay;
    };
    if pin == Some(active.name.as_str()) {
        return Move::Stay;
    }
    accounts[..at]
        .iter()
        .find(|account| !account.spent && account.lifted && !skipped(&account.name))
        .map_or(Move::Stay, |account| Move::To(account.name.clone(), SwitchWhy::Lifted))
}

/// the account to move to from `active` once it is spent: the first other
/// one in the list that is free and not `skipped`, an earlier one only once
/// lifted
fn next_free<'a>(
    accounts: &'a [ListedAccount],
    active: &ListedAccount,
    skipped: impl Fn(&str) -> bool,
) -> Option<&'a ListedAccount> {
    let at = accounts.iter().position(|account| account.name == active.name);
    accounts
        .iter()
        .enumerate()
        .filter(|(_, account)| account.name != active.name && !skipped(&account.name))
        .find(|(index, account)| {
            if at.is_some_and(|at| *index < at) {
                !account.spent && account.lifted
            } else {
                !account.spent
            }
        })
        .map(|(_, account)| account)
}

impl Hub {
    /// the switch's check: a hand switch seen, the first fresh figures of
    /// an account moved to, and the move, if any
    pub(in crate::hub) fn pacing_switch_check(&mut self) {
        if self.pacing.switching.running.is_some() {
            return;
        }
        let (accounts, active) = self.pacing_accounts_read();
        let Some(mut active) = active.filter(|_| !accounts.is_empty()) else {
            self.pacing.switching.to_the_full = false;
            return;
        };
        let now = self.pacing_now();
        let first = accounts[0].name.clone();
        let switching = &mut self.pacing.switching;
        switching.skipped.retain(|_, until| now < *until);
        // another account free: this one is used to 100%, and the reserve
        // kept for the last free one (091334)
        let to_the_full = next_free(&accounts, &active, |name| switching.skipped.contains_key(name)).is_some();
        switching.to_the_full = to_the_full;
        if to_the_full {
            active.spent = active.full;
            active.spent_until = active.full_until;
        }
        let asked = switching.asked.take();
        let mut told = None;
        match switching.seen.replace(active.name.clone()) {
            Some(before) if before != active.name => {
                if let Some(asked) = asked.filter(|asked| asked.to == active.name) {
                    // the failed run moved it after all
                    switching.landed = Some((active.name.clone(), now));
                    told = Some(asked);
                } else {
                    switching.landed = None;
                    switching.pin = (active.name != first).then(|| active.name.clone());
                    told = Some(AccountSwitch {
                        from: before,
                        to: active.name.clone(),
                        why: SwitchWhy::Pinned,
                    });
                }
            }
            _ => {}
        }
        if let Some((name, since)) = switching.landed.clone() {
            if name != active.name {
                switching.landed = None;
            } else if active.observed_at.is_some_and(|at| at >= since) {
                switching.landed = None;
                if active.spent {
                    skip(&mut switching.skipped, &name, now + RETRY_AFTER);
                }
            }
        }
        let skipped = |name: &str| self.pacing.switching.skipped.contains_key(name);
        let next = choose(&accounts, &active, self.pacing.switching.pin.as_deref(), skipped);
        if let Some(told) = told {
            self.pacing_switch_told(told);
        }
        match next {
            Move::Stay => {}
            Move::AllSpent => self.pacing_switch_told(AccountSwitch {
                from: active.name.clone(),
                to: active.name,
                why: SwitchWhy::AllSpent,
            }),
            Move::To(to, why) => {
                if active.spent {
                    let until = active.spent_until.map_or(now + RETRY_AFTER, |at| at + LIFT_GRACE);
                    skip(&mut self.pacing.switching.skipped, &active.name, until);
                }
                self.pacing.switching.pin = None;
                self.pacing_switch_run(AccountSwitch {
                    from: active.name,
                    to,
                    why,
                });
            }
        }
    }

    /// run `--claude-account` for the switch
    fn pacing_switch_run(&mut self, switch: AccountSwitch) {
        tracing::info!(
            "pacing: switching account from {} to {} ({})",
            claude_accounts::shown(&switch.from),
            claude_accounts::shown(&switch.to),
            why_word(switch.why)
        );
        // the stored name (`default` for the base account), which every
        // MICA takes, before and after `anthropic1` came in
        let name = switch.to.clone();
        self.pacing.switching.running = Some(switch);
        let tx = self.tx.clone();
        self.account_switcher.switch(
            self.settings.root.clone(),
            name,
            Box::new(move |result| {
                let _ = tx.send(HubMsg::AccountSet { result });
            }),
        );
    }

    /// the run of `--claude-account` is over: the switch told, or its
    /// failure, and the record read at once
    pub(in crate::hub) fn pacing_switch_done(&mut self, result: Result<(), String>) {
        let Some(mut switch) = self.pacing.switching.running.take() else {
            return;
        };
        let now = self.pacing_now();
        let switching = &mut self.pacing.switching;
        match result {
            // landed now: a hand switch from here on is from this one
            Ok(()) => {
                switching.seen = Some(switch.to.clone());
                switching.landed = Some((switch.to.clone(), now));
            }
            Err(error) => {
                tracing::warn!(
                    "pacing: can't switch to account {}: {error}; tried again at the next tick",
                    claude_accounts::shown(&switch.to)
                );
                switching.asked = Some(switch.clone());
                switch.why = SwitchWhy::Failed;
            }
        }
        self.pacing_switch_told(switch);
        self.account_read_now(Instant::now());
        self.pacing_compute();
        self.pacing_grant();
    }

    /// a new latest switch: kept for the `pacing` event, and its audit line
    fn pacing_switch_told(&mut self, switch: AccountSwitch) {
        if self.pacing.switching.last.as_ref() == Some(&switch) {
            return;
        }
        if self.audit.is_on() {
            let who = self.harness_who();
            self.audit.append(
                who,
                KIND_HARNESS,
                auditing::fields(vec![
                    ("event", json!("account-switch")),
                    ("from", json!(claude_accounts::shown(&switch.from))),
                    ("to", json!(claude_accounts::shown(&switch.to))),
                    ("why", json!(why_word(switch.why))),
                ]),
            );
        }
        self.pacing.switching.last = Some(switch);
    }
}

/// `name` skipped until `until`, or longer if it already is
fn skip(skipped: &mut BTreeMap<String, i64>, name: &str, until: i64) {
    let held = skipped.entry(name.to_owned()).or_insert(until);
    *held = (*held).max(until);
}

/// `why` as the wire spells it
fn why_word(why: SwitchWhy) -> &'static str {
    match why {
        SwitchWhy::Spent => "spent",
        SwitchWhy::Lifted => "lifted",
        SwitchWhy::Failed => "failed",
        SwitchWhy::AllSpent => "all-spent",
        SwitchWhy::Pinned => "pinned",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(name: &str, spent: bool, lifted: bool) -> ListedAccount {
        ListedAccount {
            name: name.into(),
            active: false,
            spent,
            spent_until: None,
            full: spent,
            full_until: None,
            lifted,
            observed_at: None,
        }
    }

    fn to(name: &str, why: SwitchWhy) -> Move {
        Move::To(name.into(), why)
    }

    const NONE: fn(&str) -> bool = |_| false;

    #[test]
    fn a_spent_account_moves_on_to_the_first_free_one_after_it() {
        let list = [account("a", true, true), account("b", true, true), account("c", false, true), account("d", false, true)];
        assert_eq!(choose(&list, &list[1], None, NONE), to("c", SwitchWhy::Spent));
        // skipped: the next
        assert_eq!(choose(&list, &list[1], None, |name| name == "c"), to("d", SwitchWhy::Spent));
        // none free
        assert_eq!(choose(&list, &list[1], None, |name| name != "a"), Move::AllSpent);
    }

    #[test]
    fn a_spent_account_takes_an_earlier_one_only_once_lifted_and_free_still() {
        // `a` is free, but its reset is under the grace
        let list = [account("a", false, false), account("b", true, false), account("c", false, true)];
        assert_eq!(choose(&list, &list[1], None, NONE), to("c", SwitchWhy::Spent));
        let list = [account("a", false, true), account("b", true, false), account("c", false, true)];
        assert_eq!(choose(&list, &list[1], None, NONE), to("a", SwitchWhy::Spent));
        // free a minute ago, spent since
        let list = [account("a", true, true), account("b", true, false), account("c", false, true)];
        assert_eq!(choose(&list, &list[1], None, NONE), to("c", SwitchWhy::Spent));
        let list = [account("a", true, true), account("b", false, true)];
        assert_eq!(choose(&list, &list[1], None, NONE), Move::Stay);
    }

    #[test]
    fn a_free_account_moves_back_to_an_earlier_lifted_one() {
        let list = [account("a", false, false), account("b", false, true), account("c", false, true)];
        assert_eq!(choose(&list, &list[2], None, NONE), to("b", SwitchWhy::Lifted));
        assert_eq!(choose(&list, &list[2], None, |name| name == "b"), Move::Stay);
        // the first stays
        assert_eq!(choose(&list, &list[0], None, NONE), Move::Stay);
    }

    #[test]
    fn a_pinned_account_stays_until_it_is_spent() {
        let list = [account("a", false, true), account("b", false, true)];
        assert_eq!(choose(&list, &list[1], Some("b"), NONE), Move::Stay);
        let list = [account("a", false, true), account("b", true, true)];
        assert_eq!(choose(&list, &list[1], Some("b"), NONE), to("a", SwitchWhy::Spent));
    }

    #[test]
    fn an_active_account_not_listed_stays_until_it_is_spent() {
        let list = [account("a", false, true), account("b", false, true)];
        let work = account("work", false, true);
        assert_eq!(choose(&list, &work, None, NONE), Move::Stay);
        let work = account("work", true, true);
        assert_eq!(choose(&list, &work, None, NONE), to("a", SwitchWhy::Spent));
    }
}
