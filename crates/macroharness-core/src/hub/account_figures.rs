//! Every Claude account's figures, and the pushes about them and the
//! emergency provider (fx-microprotocol's `docs/emergency-provider.md`,
//! "The accounts' figures" and "The push names"; design: the suite's design repo's
//! `docs/2026-11-28-accounts-and-limits-design.md`, 054843).
//!
//! - **The `claude-accounts` line:** one entry per account of
//!   `claude-accounts.json` (`default` alone with no file), each with its
//!   newest Claude-subscription figures from the state directory
//!   (`usage-limits.json`, `usage-limits-<name>.json`, whichever is newest
//!   and is that account's), and the active one's as the cores last
//!   reported them; and its newest extra-usage spend the same way
//!   (`usage-spend.json`, `usage-spend-<name>.json`, the active one's as
//!   reported); with the emergency providers the microspaces name. A
//!   last value, made again at each read of the record and each report,
//!   told to every client when it changes and replayed on attach; names and
//!   figures only
//! - **An account's reset** (`account-reset` collapse id): a non-active
//!   account's window that was limited and has reset is pushed once per
//!   window and reset, remembered in `account-resets.json` in the state
//!   directory; with no such file yet, the resets already past are only
//!   recorded
//! - **Claude has quota again** (`emergency-over` category): the active
//!   account's figures leave `rejected` while some agent is on the
//!   emergency provider; it never switches back by itself
//! - **`limited-emergency`** is the category of a limit's alert the
//!   emergency provider could lift (`limits.rs`)

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use microprotocol::emergency_provider::{
    AccountFigures, ClaudeAccounts, PUSH_ACCOUNT_RESET_COLLAPSE_ID, PUSH_EMERGENCY_OVER,
};
use microprotocol::ui_events::{
    UsageLimits, UsageSpend, UsageWindow, USAGE_SOURCE_CLAUDE_SUBSCRIPTION,
};
use microprotocol_util::claude_accounts::{self, DEFAULT_ACCOUNT};
use microprotocol_util::clock::LocalTime;
use serde_json::Value;

use super::accounts::{read_limits, read_spend, LIMITS_FILE, SPEND_FILE};
use super::{Hub, Outbound};
use macroharness_push::Message;
use macroharness_sessions::agent;
use macroharness_spaces::conversations;
use macroharness_spaces::starts::pins;
use macroharness_wire::wire::MicrospaceInfo;

/// the resets already pushed, in the state directory
pub(super) const RESETS_FILE: &str = "account-resets.json";

/// the status of a window, or of the figures, that stops the agents
const REJECTED: &str = "rejected";

/// each account's windows' resets already pushed: account, window, reset
type Resets = BTreeMap<String, BTreeMap<String, i64>>;

/// each microspace's emergency provider, by its folder, and the listing
/// they were read under
type ProviderCache = (Option<Vec<MicrospaceInfo>>, HashMap<PathBuf, Option<String>>);

/// the newest of `candidates` that `theirs` takes, by `supersedes`
fn newest<T>(
    candidates: impl IntoIterator<Item = T>,
    theirs: impl Fn(&T) -> bool,
    supersedes: impl Fn(&T, &T) -> bool,
) -> Option<T> {
    let mut newest: Option<T> = None;
    for candidate in candidates {
        if theirs(&candidate) && newest.as_ref().is_none_or(|held| supersedes(&candidate, held)) {
            newest = Some(candidate);
        }
    }
    newest
}

/// what the hub keeps of every account's figures
#[derive(Debug, Default)]
pub(super) struct Figures {
    /// the line as the clients last had it
    last: Option<ClaudeAccounts>,
    /// the resets already pushed; none before the file is first read
    resets: Option<Resets>,
    /// each microspace's emergency provider, by its folder, read once per
    /// listing (the listing they were read under first)
    provider_at: RefCell<ProviderCache>,
    /// whether the active account's figures were `rejected` when last seen
    claude_limited: bool,
}

impl Figures {
    /// the line, for a client that attaches
    pub(super) fn last(&self) -> Option<&ClaudeAccounts> {
        self.last.as_ref()
    }
}

/// whether `figures` stop the agents
fn rejected(figures: &UsageLimits) -> bool {
    figures.status.as_deref() == Some(REJECTED)
}

/// whether `window` of `figures` was the one that stopped them
fn window_limited(figures: &UsageLimits, window: &UsageWindow) -> bool {
    window.status.as_deref() == Some(REJECTED)
        || window.fraction().is_some_and(|used| used >= 1.0)
        || (rejected(figures) && figures.limiting_window.as_deref() == Some(&window.name))
}

/// a window as a person reads it
fn window_label(name: &str) -> String {
    match name {
        "five_hour" => "5-hour".to_owned(),
        "seven_day" => "weekly".to_owned(),
        other => other.replace('_', " "),
    }
}

/// the resets in `file`; none when it is missing or damaged, so a damaged
/// one is taken afresh as a baseline (recorded, not pushed)
fn read_resets(file: &Path) -> Option<Resets> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
}

/// `resets` written to `file`, through a temporary file beside it
fn write_resets(file: &Path, resets: &Resets) {
    let Ok(text) = serde_json::to_string_pretty(resets) else {
        return;
    };
    let temporary = file.with_extension("json.tmp");
    if std::fs::write(&temporary, text).is_ok() && std::fs::rename(&temporary, file).is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
}

impl Hub {
    /// the line, made again: told to every client when it changed, and the
    /// non-active accounts' resets pushed
    pub(super) fn figures_update(&mut self) {
        let line = self.claude_accounts_now();
        self.resets_push(&line);
        if self.figures.last.as_ref() != Some(&line) {
            self.clients
                .send_all(&Outbound::ClaudeAccounts(Box::new(line.clone())));
            self.figures.last = Some(line);
        }
    }

    /// every account's figures, as the state directory and the cores have them
    pub(super) fn claude_accounts_now(&mut self) -> ClaudeAccounts {
        let claude = USAGE_SOURCE_CLAUDE_SUBSCRIPTION;
        let state = self.settings.state_dir.clone();
        let record = match claude_accounts::try_read_from(&state.join(claude_accounts::FILE_NAME)) {
            Ok(Some(record)) => record,
            Ok(None) | Err(_) => claude_accounts::Accounts::default(),
        };
        let mut names: Vec<String> = record.accounts.keys().cloned().collect();
        if !names.contains(&record.active) {
            names.push(record.active.clone());
        }
        let shared = read_limits(&state.join(LIMITS_FILE));
        let shared_spend = read_spend(&state.join(SPEND_FILE));
        let accounts = names
            .into_iter()
            .map(|name| {
                let theirs = |account: Option<&str>| account.unwrap_or(DEFAULT_ACCOUNT) == name;
                let own = claude_accounts::usage_file_for(&state, &name)
                    .map(|file| read_limits(&file))
                    .unwrap_or_default();
                let reported = (name == record.active)
                    .then(|| self.usage.get(claude).cloned())
                    .flatten();
                let usage = newest(
                    shared.iter().chain(&own).cloned().chain(reported),
                    |figures| figures.source == claude && theirs(figures.account.as_deref()),
                    UsageLimits::supersedes,
                )
                .map(|mut figures| {
                    figures.account = Some(name.clone());
                    figures
                });
                let own_spend = claude_accounts::spend_file_for(&state, &name)
                    .filter(|_| name != DEFAULT_ACCOUNT)
                    .and_then(|file| read_spend(&file));
                let reported_spend = (name == record.active)
                    .then(|| self.spend.get(claude).cloned())
                    .flatten();
                let spend = newest(
                    shared_spend.iter().cloned().chain(own_spend).chain(reported_spend),
                    |spend| spend.source == claude && theirs(spend.account.as_deref()),
                    UsageSpend::supersedes,
                )
                .map(|mut spend| {
                    spend.account = Some(name.clone());
                    spend
                });
                AccountFigures {
                    active: name == record.active,
                    shown: Some(claude_accounts::shown(&name).to_owned()),
                    name,
                    usage,
                    spend,
                }
            })
            .collect();
        ClaudeAccounts {
            accounts,
            emergency_providers: self.emergency_providers(),
        }
    }

    /// the emergency providers the listed microspaces name, each once, from
    /// the cache (`provider_at`), so a request's fresh read shows at once
    /// (none before the first listing)
    fn emergency_providers(&self) -> Vec<String> {
        let Some(listed) = &self.listing.told else {
            return Vec::new();
        };
        let mut providers: Vec<String> = Vec::new();
        for space in listed.iter().filter(|space| !space.plain) {
            let Ok((_, dir)) = self.locate(&space.location) else {
                continue;
            };
            if let Some(provider) = self.provider_at(&dir) {
                if !providers.contains(&provider) {
                    providers.push(provider);
                }
            }
        }
        providers
    }

    /// whether `dir`'s microspace names an emergency provider
    pub(super) fn provided_at(&self, dir: &Path) -> bool {
        self.provider_at(dir).is_some()
    }

    /// whether `dir`'s microspace names an emergency provider, its config
    /// read now (a request's, which must not miss a provider just set); the
    /// cache takes the answer
    pub(super) fn provided_now(&self, dir: &Path) -> bool {
        let provider = self.starts.at(dir).emergency_provider;
        let provided = provider.is_some();
        self.provider_cache().1.insert(dir.to_owned(), provider);
        provided
    }

    /// the emergency provider `dir`'s microspace names: its config read
    /// once per listing, as the listing reads it
    fn provider_at(&self, dir: &Path) -> Option<String> {
        self.provider_cache()
            .1
            .entry(dir.to_owned())
            .or_insert_with(|| self.starts.at(dir).emergency_provider)
            .clone()
    }

    /// the providers' cache, emptied when the listing has changed
    fn provider_cache(&self) -> std::cell::RefMut<'_, ProviderCache> {
        let mut cache = self.figures.provider_at.borrow_mut();
        if cache.0 != self.listing.told {
            cache.0.clone_from(&self.listing.told);
            cache.1.clear();
        }
        cache
    }

    /// each non-active account's limited window that has reset since it was
    /// last pushed: pushed, and remembered
    fn resets_push(&mut self, line: &ClaudeAccounts) {
        let file = self.settings.state_dir.join(RESETS_FILE);
        let (mut resets, baseline) = match self.figures.resets.take() {
            Some(resets) => (resets, false),
            None => match read_resets(&file) {
                Some(resets) => (resets, false),
                None => (Resets::new(), true),
            },
        };
        let now = LocalTime::now().epoch;
        let mut changed = baseline;
        let mut news = Vec::new();
        for account in line.accounts.iter().filter(|account| !account.active) {
            let Some(figures) = &account.usage else {
                continue;
            };
            for window in &figures.windows {
                let Some(reset) = window.resets_at.filter(|at| *at <= now) else {
                    continue;
                };
                if !window_limited(figures, window) {
                    continue;
                }
                let known = resets.entry(account.name.clone()).or_default();
                if known.get(&window.name) == Some(&reset) {
                    continue;
                }
                known.insert(window.name.clone(), reset);
                changed = true;
                if !baseline {
                    news.push((account.name.clone(), window.name.clone()));
                }
            }
        }
        if changed {
            write_resets(&file, &resets);
        }
        self.figures.resets = Some(resets);
        for (account, window) in news {
            // the name as shown (`default` is `anthropic1`); `fx.account`
            // keeps the stored name
            let text = format!(
                "Claude account {}: its {} limit has reset",
                claude_accounts::shown(&account),
                window_label(&window)
            );
            let mut custom = self.harness_custom();
            custom["account"] = account.into();
            custom["window"] = window.into();
            let message = Message::Alert {
                text,
                collapse_id: PUSH_ACCOUNT_RESET_COLLAPSE_ID.to_owned(),
                category: None,
            };
            self.push_all(&message, &custom, None);
        }
    }

    /// the active account's figures as they now are: when they leave
    /// `rejected` while agents are on the emergency provider, the push that
    /// says Claude has quota again
    pub(super) fn quota_check(&mut self) {
        let limited = self
            .usage
            .get(USAGE_SOURCE_CLAUDE_SUBSCRIPTION)
            .is_some_and(rejected);
        let was = std::mem::replace(&mut self.figures.claude_limited, limited);
        if !was || limited {
            return;
        }
        let switched = self.switched_agents();
        if switched == 0 {
            return;
        }
        let text = match switched {
            1 => "Claude has quota again · 1 agent is on the emergency provider".to_owned(),
            many => format!("Claude has quota again · {many} agents are on the emergency provider"),
        };
        let mut custom = self.harness_custom();
        custom["switched"] = switched.into();
        let message = Message::Alert {
            text,
            collapse_id: PUSH_EMERGENCY_OVER.to_owned(),
            category: Some(PUSH_EMERGENCY_OVER.to_owned()),
        };
        self.push_all(&message, &custom, None);
    }

    /// how many agents are on the emergency provider: a running one by its
    /// summary, an inactive one by its meta, on a file, lost or not (in the
    /// microspaces of the last listing; one kind of agent, 084222)
    fn switched_agents(&self) -> usize {
        let mut count = self
            .sessions
            .values()
            .filter(|live| live.kind == agent::KIND)
            .filter(|live| {
                live.runtime
                    .summary()
                    .and_then(|summary| summary.get("emergency").and_then(Value::as_bool))
                    .unwrap_or(false)
            })
            .count();
        let Some(listed) = &self.listing.told else {
            return count;
        };
        for space in listed.iter().filter(|space| !space.plain) {
            let Ok((location, dir)) = self.locate(&space.location) else {
                continue;
            };
            let convos = self.convos(&location, &dir);
            for entry in conversations::list_in(&convos) {
                let inactive = !entry.copy
                    && self.session_on(&location, &entry.stamp).is_none();
                if inactive
                    && pins(Some(&entry.path)).is_some_and(|meta| meta.emergency().is_some())
                {
                    count += 1;
                }
            }
        }
        count
    }
}
