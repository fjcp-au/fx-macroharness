//! What is left of maha's own log files, now that its lines are the suite's
//! plain logs (mitp's `microprotocol-log`, in `$(user-state)/logs/fx-macroharness/`):
//! the old files ([`OLD`] under the state directory: `harness.log`,
//! `catch-up.log`, each with its `.1`, and the tmp sweeps' record), which
//! [`move_old`] moves into the logs' folder once
//!
//! - **Named** as that folder names a file (`YYYY-MM-DD-HHMMSS+ZZZZ.log`), by
//!   the time of the file's first line, else by when it was last written
//! - **A name already taken** leaves the file where it is, unless it is the
//!   same file (a move cut off between the link and the removal), which the
//!   removal finishes

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use microprotocol_log::{file_name, parse_file_name};
use microprotocol_util::clock::LocalTime;

/// the old files, under the state directory: each `.1` before the file it
/// was rotated from, so the older moves first
pub const OLD: &[&str] = &[
    "macroharness/harness.log.1",
    "macroharness/harness.log",
    "macroharness/catch-up.log.1",
    "macroharness/catch-up.log",
    "macroharness-tmp-sweep.log",
];

/// move the old files ([`OLD`]) from under `state_dir` into `logs`, each
/// named by its first line's time (else its last write); the names they now
/// have (a file whose name is taken, or that won't move, stays where it is)
pub fn move_old(state_dir: &Path, logs: &Path) -> Vec<PathBuf> {
    let mut moved = Vec::new();
    for old in OLD {
        let path = state_dir.join(old);
        let Some(name) = old_name(&path) else {
            continue;
        };
        let target = logs.join(name);
        // (a link is made only where the name is free; then the old name goes)
        if std::fs::create_dir_all(logs).is_err() {
            continue;
        }
        if std::fs::hard_link(&path, &target).is_ok() || same_file(&path, &target) {
            let _ = std::fs::remove_file(&path);
            moved.push(target);
        }
    }
    moved
}

/// whether `a` and `b` are one file (device and inode): an earlier move
/// linked it in but was cut off before the old name went
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// the name the logs' folder gives the old file at `path`: by its first
/// line's time, else by when it was last written; `None` when there is no
/// such file
fn old_name(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let first = File::open(path)
        .ok()
        .and_then(|file| BufReader::new(file).lines().next()?.ok());
    if let Some(name) = first.as_deref().and_then(stamped_name) {
        return Some(name);
    }
    Some(file_name(&LocalTime::at(meta.modified().ok()?)))
}

/// the file name a line of the old log gives by its time, the line's first
/// word (`2026-11-27T12:00:00.000+11:00`, or with a space for the `T`):
/// `2026-11-27-120000+1100.log`
pub fn stamped_name(line: &str) -> Option<String> {
    let date = line.get(..10)?;
    let rest = line.get(11..)?;
    let time = rest.get(..8)?;
    let zone = rest
        .split_once(' ')
        .map_or(rest, |(time, _)| time)
        .get(8..)?
        .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let name = format!(
        "{date}-{}{}.log",
        time.replace(':', ""),
        zone.replace(':', "")
    );
    parse_file_name(&name).is_some().then_some(name)
}

#[cfg(test)]
mod tests;
