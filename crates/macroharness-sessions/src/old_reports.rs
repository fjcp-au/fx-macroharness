//! The old Reports folder, `$(user-state)/reports/`: nothing writes it now
//! (the audit trail took over its records, item 140451), so it is left to
//! age out. Once a day, beside the audit trim, the harness deletes the whole
//! folder when its newest record is more than [`MAX_AGE`] old, which is when
//! the old trim would have emptied it; a younger one is kept. Nothing else
//! touches it, but `first_mail` still reads `runs.jsonl` once to seed its
//! store.
//!
//! Plain filesystem calls and plain JSON only, so the shared crates can drop
//! their `reports` modules: a record's time is its `id`'s leading UTC stamp
//! (`20261117013502-1a2b`); with no line that has one, the newest change to
//! any file of the folder stands for it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// the age past which the folder goes: the old trim's 14 days
pub const MAX_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// the folder under the user's state dir
pub fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("reports")
}

/// its run log, `runs.jsonl`
pub fn runs(state_dir: &Path) -> PathBuf {
    dir(state_dir).join("runs.jsonl")
}

/// what a check found
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// no folder
    Absent,
    /// kept: its newest record, this old
    Kept(Duration),
    /// deleted: its newest record was this old
    Removed(Duration),
}

/// delete `dir` whole when its newest record is more than [`MAX_AGE`] older
/// than `now`
pub fn age_out(dir: &Path, now: SystemTime) -> io::Result<Outcome> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Outcome::Absent),
        Err(err) => return Err(err),
    };
    if !meta.is_dir() {
        return Err(io::Error::other("not a folder"));
    }
    let newest = match newest_record(&dir.join("runs.jsonl"))? {
        Some(newest) => newest,
        None => newest_change(dir, meta.modified()?)?,
    };
    let age = now.duration_since(newest).unwrap_or_default();
    if age <= MAX_AGE {
        return Ok(Outcome::Kept(age));
    }
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(Outcome::Removed(age)),
        // another harness's keeper removed it first
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Outcome::Absent),
        Err(err) => Err(err),
    }
}

/// [`age_out`], told in the harness's log: a removal or a kept folder (one
/// line a day), and a failure; nothing when there is no folder. Returns
/// whether it went well, and one line for its `report-age` worker's outcome
pub fn check(dir: &Path, now: SystemTime) -> (bool, String) {
    let days = |age: Duration| age.as_secs() / (24 * 60 * 60);
    match age_out(dir, now) {
        Ok(Outcome::Absent) => (true, "no old Reports folder".into()),
        Ok(Outcome::Kept(age)) => {
            tracing::info!(
                "the old Reports folder {} is kept: its newest record is {} days old",
                dir.display(),
                days(age)
            );
            (true, format!("kept: its newest record is {} days old", days(age)))
        }
        Ok(Outcome::Removed(age)) => {
            tracing::info!(
                "removed the old Reports folder {}: its newest record was {} days old",
                dir.display(),
                days(age)
            );
            (true, "removed the old Reports folder".into())
        }
        Err(err) => {
            tracing::warn!(
                "can't age out the old Reports folder {}: {err}",
                dir.display()
            );
            (false, "can't age out the old Reports folder".into())
        }
    }
}

/// the time of the log's newest record, by the stamps of the `id`s; none
/// when there is no log or no line has one
fn newest_record(log: &Path) -> io::Result<Option<SystemTime>> {
    let bytes = match fs::read(log) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    Ok(String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|record| record.get("id").and_then(Value::as_str).and_then(id_time))
        .max())
}

/// the newest change to the folder or a file directly in it
fn newest_change(dir: &Path, own: SystemTime) -> io::Result<SystemTime> {
    let mut newest = own;
    for entry in fs::read_dir(dir)? {
        if let Ok(modified) = entry?.metadata().and_then(|meta| meta.modified()) {
            newest = newest.max(modified);
        }
    }
    Ok(newest)
}

/// a record id's time: its leading `YYYYMMDDHHMMSS`, in UTC
pub(crate) fn id_time(id: &str) -> Option<SystemTime> {
    let stamp = id.get(..14)?;
    if !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let part = |range: std::ops::Range<usize>| stamp[range].parse::<i64>().ok();
    let (y, mo, d) = (part(0..4)?, part(4..6)?, part(6..8)?);
    let (h, mi, s) = (part(8..10)?, part(10..12)?, part(12..14)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s;
    Some(UNIX_EPOCH + Duration::from_secs(u64::try_from(secs).ok()?))
}

/// days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's)
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests;
