//! maha's side of workers (fx-microprotocol's docs/workers.md): new ids for
//! the shells, and the times maha writes (a `place`'s `at`, and its age).
//!
//! - **Only shells are workers** (mitp v7.15.0): maha keeps no workers'
//!   index, and removes the one an older maha left (`$(user-state)/workers/`)

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use microprotocol::worker;
use microprotocol_util::clock::LocalTime;

/// a new worker id (`worker::new_id`): now, and entropy from the clock's
/// nanoseconds, the process and a counter, so two ids in one second differ
pub fn new_id() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let entropy = now.subsec_nanos() ^ std::process::id().rotate_left(7) ^ count.wrapping_mul(0x9e37_79b9);
    worker::new_id(now.as_secs() as i64, entropy)
}

/// a time maha writes: offset-aware, the Mac's local offset, to the second
pub fn stamp(at: SystemTime) -> String {
    LocalTime::at(at).iso_seconds()
}

/// the local date of `at` (`2026-11-27`)
pub fn date_of(at: SystemTime) -> String {
    LocalTime::at(at).ymd_hms()[..10].to_owned()
}

/// how long before `now` a time (`2026-11-27T18:00:00+11:00`, as `stamp`
/// writes it) was; none when it doesn't read
pub fn age_of(at: &str, now: SystemTime) -> Option<std::time::Duration> {
    let b = at.as_bytes();
    if b.len() != 25 || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[22] != b':' {
        return None;
    }
    let compact = format!("{}-{}{}{}{}{}{}", &at[..10], &at[11..13], &at[14..16], &at[17..19], &at[19..20], &at[20..22], &at[23..25]);
    let then = microprotocol_util::clock::parse_stamp(&compact)?;
    let now = now.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    Some(std::time::Duration::from_secs(now.saturating_sub(then).max(0) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_made_in_one_second_differ_and_have_the_ids_form() {
        let (a, b) = (new_id(), new_id());
        assert_ne!(a, b);
        assert!(worker::is_valid_id(&a), "{a}");
    }

    #[test]
    fn a_time_reads_back_as_its_age() {
        let now = SystemTime::now();
        let then = now - std::time::Duration::from_secs(90 * 60);
        let age = age_of(&stamp(then), now).unwrap().as_secs();
        assert!((90 * 60 - 1..=90 * 60).contains(&age), "{age}");
        assert_eq!(age_of("yesterday", now), None);
        assert_eq!(date_of(now), stamp(now)[..10]);
    }
}
