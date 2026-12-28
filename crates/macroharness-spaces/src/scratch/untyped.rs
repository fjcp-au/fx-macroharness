//! Scratch agents never typed in (the suite's design repo's
//! `docs/2026-12-02-one-scratch-place-design.md`): an agent of the one
//! scratch microspace that no human ever spoke to is archived, as an empty
//! note is deleted. The hub (`hub::scratch_agents`) archives them through
//! MICA; this says which.
//!
//! - **Never typed in:** its `meta.json` has no `last-human`
//! - **Kept all the same:** a file agent, a named or starred one, a copy,
//!   one the human brought back from the archive (an `archived` mark), and one
//!   started before MICA kept `last-human` (`LAST_HUMAN_SINCE`)
//! - **At the start** (`stale`): only one quiet for [`NOTE_GRACE`], by both
//!   its `last-active` and its folder's modification time, and no lock held

use std::time::{SystemTime, UNIX_EPOCH};

use microharness_convos::meta::ARCHIVED_KEY;
use microharness_convos::{store, Entry, Meta};
use macroharness_wire::walked;

use super::NOTE_GRACE;

/// the first day MICA kept `last-human` (fx-microharness, 2026-11-23): an
/// agent started earlier may have been typed in with none, so it is kept
pub const LAST_HUMAN_SINCE: &str = "2026-11-24";

/// whether the agent is one no human ever typed in, to be archived: a
/// folder agent with no `last-human`, unnamed, unstarred, not a copy, never
/// brought back from the archive, and started since `LAST_HUMAN_SINCE`
pub fn never_typed(entry: &Entry) -> bool {
    entry.last_human.is_none()
        && entry.about.is_none()
        && entry.name.is_none()
        && !entry.starred
        && !entry.copy
        && entry
            .stamp
            .get(..10)
            .is_some_and(|day| day >= LAST_HUMAN_SINCE)
        && !Meta::read(&entry.path).other.contains_key(ARCHIVED_KEY)
}

/// the start's pick: the listed agents never typed in, no lock held, and
/// quiet for [`NOTE_GRACE`] at `now` (one younger may be about to be typed
/// in, in another harness)
pub fn stale(entries: Vec<Entry>, now: SystemTime) -> Vec<Entry> {
    entries
        .into_iter()
        .filter(|entry| !entry.held && never_typed(entry) && quiet(entry, now))
        .collect()
}

/// whether nothing touched the agent within [`NOTE_GRACE`] of `now`: its
/// `last-active` (else its stamp) and its folder's modification time
fn quiet(entry: &Entry, now: SystemTime) -> bool {
    let grace = i64::try_from(NOTE_GRACE.as_secs()).unwrap_or(i64::MAX);
    let now_secs = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX));
    let active_old = store::iso_epoch(&entry.last_active)
        .is_some_and(|at| now_secs.saturating_sub(at) >= grace);
    let changed_old = walked::metadata(&entry.path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| now.duration_since(at).unwrap_or_default() >= NOTE_GRACE);
    active_old && changed_old
}

#[cfg(test)]
mod tests;
