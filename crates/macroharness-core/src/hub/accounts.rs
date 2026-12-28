//! The active Claude account (fx-microprotocol's `docs/claude-accounts.md`;
//! design: the suite's design `2026-11-27-claude-accounts-design.md`).
//!
//! - **The record:** `claude-accounts.json` in the state directory, read at
//!   most every `Settings::account_check` (3 s) while a client is connected
//!   or a session runs; a missing or damaged file is `default`, as micl
//!   reads it (the design's "Damaged file"; its contents never logged); the
//!   first read is no switch, but the agents held by another account's
//!   limit are tried on it (`resuming.rs`, `account_first_read`)
//! - **The figures:** a Claude subscription's `usage-limits` and
//!   `usage-spend` are kept and told to the clients only when their
//!   `account` (absent: `default`) is the active one, so a core still on the
//!   old account until its next turn is not heard; other sources have no
//!   account and always count
//! - **A switch:** the held Claude figures are dropped, and the new
//!   account's last ones are read from the state directory and told
//!   (`usage-limits.json` or `usage-limits-<name>.json`; `usage-spend.json`
//!   or `usage-spend-<name>.json`), whichever is newest and is the
//!   account's; with none, nothing until a core reports. The resume queue
//!   then tries the agents held by a subscription limit (`resuming.rs`,
//!   `account_try`)
//! - **A limit of another account:** with no switch at all, an agent held by
//!   a limit its notice says is another account's is tried as soon as the
//!   active one's figure allows (`resuming.rs`, `resume_off_account`); a
//!   re-run of `--claude-account` for the active account writes nothing,
//!   so the harness doesn't see it, and needs not

use std::path::Path;
use std::time::Instant;

use microprotocol::ui_events::{UsageLimits, UsageSpend, USAGE_SOURCE_CLAUDE_SUBSCRIPTION};
use microprotocol_util::claude_accounts::{self, DEFAULT_ACCOUNT};
use serde_json::Value;

use super::{Hub, Outbound};

/// the active account's usage figures, by source
pub(super) const LIMITS_FILE: &str = "usage-limits.json";

/// the default account's extra-usage spend
pub(super) const SPEND_FILE: &str = "usage-spend.json";

/// the active account, as the record was last read well
#[derive(Debug, Default)]
pub(super) struct Account {
    /// none before the first read
    active: Option<String>,
    read_at: Option<Instant>,
}

impl Account {
    fn active(&self) -> &str {
        self.active.as_deref().unwrap_or(DEFAULT_ACCOUNT)
    }
}

/// whether `account` is known not to be `active` (none: not yet read)
pub(super) fn known_other(active: Option<&str>, account: &str) -> bool {
    active.is_some_and(|active| active != account)
}

/// the usage figures in `file`, an object of them by source; none when it
/// is missing or damaged
pub(super) fn read_limits(file: &Path) -> Vec<UsageLimits> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let Ok(Value::Object(entries)) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    entries
        .into_values()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect()
}

/// the spend in `file` (the event's fields, with keys of the fetcher's own
/// that are ignored); none when it is missing or damaged
pub(super) fn read_spend(file: &Path) -> Option<UsageSpend> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
}

impl Hub {
    /// the record read when due; on a change of `active`, the switch
    pub(super) fn account_watch(&mut self, now: Instant) {
        if self
            .account
            .read_at
            .is_some_and(|at| now < at + self.settings.account_check)
        {
            return;
        }
        self.account.read_at = Some(now);
        let file = self.settings.state_dir.join(claude_accounts::FILE_NAME);
        // missing or damaged: `default`, the account micl then runs on
        let active = match claude_accounts::try_read_from(&file) {
            Ok(Some(accounts)) => accounts.active,
            Ok(None) | Err(_) => DEFAULT_ACCOUNT.to_owned(),
        };
        let before = self.account.active.replace(active.clone());
        // a name only as the record's rules allow one, never raw text, and
        // as shown (`default` is `anthropic1`)
        let shown = |name: &str| {
            if name == DEFAULT_ACCOUNT || claude_accounts::is_valid_name(name) {
                claude_accounts::shown(name).to_owned()
            } else {
                "(an invalid name)".to_owned()
            }
        };
        match before {
            None => {
                tracing::info!("account: first read, active {}", shown(&active));
                self.account_first_read();
            }
            Some(before) if before != active => {
                tracing::info!(
                    "account: switched from {} to {}",
                    shown(&before),
                    shown(&active)
                );
                self.account_switched();
                // every live agent told, by the name the human sees (`hub::run_notes`)
                self.run_account_switched(&shown(&active));
            }
            Some(_) => {}
        }
        // every account's figures, read at the same pace (`account_figures`)
        self.figures_update();
    }

    /// the record read now, whenever it was last (after the pacer's own
    /// switch)
    pub(super) fn account_read_now(&mut self, now: Instant) {
        self.account.read_at = None;
        self.account_watch(now);
    }

    /// when the record is next read: while a client is connected or a
    /// session runs (the first read comes with the first message)
    pub(super) fn account_deadline(&self) -> Option<Instant> {
        if self.clients.0.is_empty() && self.sessions.is_empty() {
            return None;
        }
        self.account
            .read_at
            .map(|at| at + self.settings.account_check)
    }

    /// whether figures of `source` for `account` (absent: `default`) are
    /// the active account's; a source other than a Claude subscription's
    /// has no account
    pub(super) fn account_current(&self, source: &str, account: Option<&str>) -> bool {
        source != USAGE_SOURCE_CLAUDE_SUBSCRIPTION
            || account.unwrap_or(DEFAULT_ACCOUNT) == self.account.active()
    }

    /// the active account's name, none before the first read of the record
    pub(super) fn account_active(&self) -> Option<&str> {
        self.account.active.as_deref()
    }

    /// whether `account` is known not to be the active one (unknown before
    /// the first read of the record)
    pub(super) fn account_other(&self, account: &str) -> bool {
        known_other(self.account.active.as_deref(), account)
    }

    /// a new active account: its own figures in place of the old one's, the
    /// agents its limit held tried, and the starts on screen resolved again
    fn account_switched(&mut self) {
        let claude = USAGE_SOURCE_CLAUDE_SUBSCRIPTION;
        self.usage.remove(claude);
        self.spend.remove(claude);
        let name = self.account.active().to_owned();
        let state = self.settings.state_dir.clone();
        let mut limit_files = vec![state.join(LIMITS_FILE)];
        limit_files.extend(claude_accounts::usage_file_for(&state, &name));
        for figures in limit_files.iter().flat_map(|file| read_limits(file)) {
            if figures.source != claude || !self.account_current(claude, figures.account.as_deref())
            {
                continue;
            }
            let held = self.usage.get(claude);
            if held.is_none_or(|held| figures.supersedes(held)) {
                self.usage.insert(claude.to_owned(), figures);
            }
        }
        let mut spend_files = vec![state.join(SPEND_FILE)];
        if name != DEFAULT_ACCOUNT && claude_accounts::is_valid_name(&name) {
            spend_files.push(state.join(format!("usage-spend-{name}.json")));
        }
        for spend in spend_files.iter().filter_map(|file| read_spend(file)) {
            if spend.source != claude || !self.account_current(claude, spend.account.as_deref()) {
                continue;
            }
            let held = self.spend.get(claude);
            if held.is_none_or(|held| spend.supersedes(held)) {
                self.spend.insert(claude.to_owned(), spend);
            }
        }
        if let Some(figures) = self.usage.get(claude) {
            self.clients
                .send_all(&Outbound::UsageLimits(Box::new(figures.clone())));
        }
        if let Some(spend) = self.spend.get(claude) {
            self.clients
                .send_all(&Outbound::UsageSpend(Box::new(spend.clone())));
        }
        self.quota_check();
        self.account_try();
    }
}
