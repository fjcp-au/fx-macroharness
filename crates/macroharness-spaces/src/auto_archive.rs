//! Which ended agents the timer archives (the hub's `auto_archive` runs it):
//! the `ended` mark `end-agent` leaves in an agent's `meta.json`, read here.
//!
//! - **Due:** an `ended` mark whose `at` is at least `after` ago, no
//!   `archived` mark (one outside `z_archive/` means the human brought it back),
//!   no lock held, not starred, and not a copy (MICA archives by name, and
//!   a copy shares its stamp)
//! - **What this leaves to the hub:** a session of its own on the agent,
//!   mail waiting for it, its stop mark, and an agent being deleted,
//!   renamed or archived already
//! - **The marks are read typed** (`Meta::ended`); any `archived` mark holds
//!   an agent back, even one that doesn't parse

use std::path::Path;
use std::time::Duration;

use microharness_convos::meta::ARCHIVED_KEY;
use microharness_convos::{store, Entry, Meta};

/// how long after its end an agent is archived (`archive-after-minutes`)
pub const AFTER: Duration = Duration::from_secs(60 * 60);
/// how long an agent another agent started sits idle before the harness
/// ends it (`end-idle-after-minutes`)
pub const END_IDLE_AFTER: Duration = Duration::from_secs(60 * 60);
/// how often the timer looks
pub const EVERY: Duration = Duration::from_secs(10 * 60);
/// how many days an archived agent is kept before the sweep deletes it
/// (`archive-keep-days`)
pub const KEEP_DAYS: u64 = 30;
/// how often the sweep runs (and once at the start)
pub const SWEEP_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// when the agent at `conversation` ended, as UTC epoch seconds; none
/// with no `ended` mark, an unreadable one, or any `archived` mark (a
/// malformed one too: the timer never archives on a doubt)
pub fn ended_at(conversation: &Path) -> Option<i64> {
    let meta = Meta::read(conversation);
    if meta.other.contains_key(ARCHIVED_KEY) {
        return None;
    }
    meta.ended().and_then(|ended| store::iso_epoch(&ended.at))
}

/// the listed agents the timer may archive at `now` (UTC epoch seconds)
pub fn due(entries: Vec<Entry>, now: i64, after: Duration) -> Vec<Entry> {
    let after = i64::try_from(after.as_secs()).unwrap_or(i64::MAX);
    entries
        .into_iter()
        .filter(|entry| !entry.held && !entry.starred && !entry.copy)
        .filter(|entry| ended_at(&entry.path).is_some_and(|at| now.saturating_sub(at) >= after))
        .collect()
}

#[cfg(test)]
mod tests;
