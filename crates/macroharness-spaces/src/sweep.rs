//! Sweeping the microspaces' `tmp/` folders (the store's `sweep_tmp` and
//! `sweep_loose_tmp`, fx-microharness's `microharness-convos`): the harness
//! is the sweeper because it knows the live sessions.
//!
//! - **What goes:** a conversation's `tmp/<stamp>/` that nothing has touched
//!   for [`MAX_AGE`] and that no session holds, and a loose top-level `tmp/`
//!   entry that old (only `.gitkeep` and `.gitignore` are spared: `KEEP_IN_TMP`); the store
//!   takes the conversation's lock while it removes, so a held one is kept
//! - **When:** at the start, then every [`INTERVAL`], on a thread of its own
//!   (a sweep walks folders and must not stall the hub)
//! - **The mode** ([`Mode`], `[macroharness] tmp-sweep`): a dry run unless
//!   told to delete; either way each path and its size are logged
//! - **Where:** every microspace the window serves that has a `.microspace/`;
//!   a plain folder's `tmp/` is never touched
//! - **The record** ([`run_recorded`]): each sweep's result, whatever it
//!   removed or not: every path removed or that would be, a summary per
//!   microspace with the kept count, and the errors, with one warning per
//!   microspace counting its paths that can't be removed; the hub logs it
//!   with the target `tmp-sweep`, each line at its [`level`] (each path
//!   removed or failed at debug; a dry run's at info); the lines of [`run`] are those without the summaries where
//!   nothing was old
//! - **No path into `tmp/` is followed** (agents can write it): the removals
//!   are the store's, through miha's confined handles, and the sizes are read
//!   here the same way ([`sizes`]: the microspace's realpath, then `tmp` and
//!   everything below it opened with `O_NOFOLLOW`); a `tmp/` that is a link,
//!   even to a folder inside the microspace, is refused (a failure, saying
//!   where it leads), and a link inside it is unlinked, its target left alone,
//!   and said with where it led (escaped: an agent chose it), in the log and
//!   the record

use std::ffi::OsStr;
use std::fs;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use microharness_convos::confined::MAX_DEPTH;
use microharness_convos::store::Swept;
use rustix::fs::{self as rfs, AtFlags, FileType, Mode as Perms, OFlags};

use crate::conversations;

/// how long a conversation's tmp folder, or a loose entry, must be untouched
pub const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// the time between two sweeps
pub const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// what a sweep does
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// no sweeps at all
    Off,
    /// log what would go, delete nothing
    #[default]
    DryRun,
    /// delete, and log what went
    Delete,
}

impl Mode {
    /// the config's and the flag's spelling
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "off" => Some(Self::Off),
            "dry-run" => Some(Self::DryRun),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }

    /// the spellings, for a message
    pub const NAMES: &'static str = "off, dry-run, delete";

    /// the config's and the flag's spelling of this mode
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::DryRun => "dry-run",
            Self::Delete => "delete",
        }
    }
}

/// what one sweep over the microspaces did
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sweep {
    /// the lines for the log: one per path, and a summary of each microspace
    /// where something went or failed
    pub lines: Vec<String>,
    /// the lines for the record: those, but a summary of every microspace swept
    pub record: Vec<String>,
}

/// the level a line of the record is logged at
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
}

/// the start of a microspace's warning: the paths that can't be removed, counted
const FAILED_IN: &str = "tmp sweep failed in ";

/// the starts of the lines of one path each, logged at debug (a dry run's `would remove` is not among them:
/// showing what would go is a dry run's point)
const PER_PATH: [&str; 2] = ["tmp sweep: removed ", "tmp sweep: can't remove "];

/// the level `line` of the record is logged at: a microspace's paths that can't be removed, counted, at warning;
/// each path removed, or that can't be, at debug; the rest (the start, the end, each path a dry run would remove,
/// the summaries, a link unlinked) at info. Each start is the sweep's own text, before any path an agent chose
pub fn level(line: &str) -> Level {
    if line.starts_with(FAILED_IN) {
        Level::Warn
    } else if PER_PATH.iter().any(|start| line.starts_with(start)) {
        Level::Debug
    } else {
        Level::Info
    }
}

/// sweep the tmp folders of the microspaces at `dirs`, as `mode` says; the
/// lines to log, one per path and one summary per microspace
pub fn run(dirs: &[PathBuf], mode: Mode, max_age: Duration, now: SystemTime) -> Vec<String> {
    run_recorded(dirs, mode, max_age, now).lines
}

/// as [`run`], with the lines of the record too
pub fn run_recorded(dirs: &[PathBuf], mode: Mode, max_age: Duration, now: SystemTime) -> Sweep {
    let mut sweep = Sweep::default();
    if mode == Mode::Off {
        return sweep;
    }
    for dir in dirs {
        // the root is a start folder (a link to it is followed); its dot-folder must be a real folder
        let dot = OsStr::new(microprotocol_util::locations::DEFAULT_DOTDIR);
        let walked = macroharness_wire::walked::root(dir).and_then(|root| root.kind(dot));
        if !walked.is_ok_and(|kind| kind == macroharness_wire::walked::Kind::Dir) {
            continue;
        }
        let one = one(dir, mode, max_age, now);
        sweep.lines.extend(one.lines);
        sweep.record.extend(one.record);
    }
    sweep
}

/// one microspace's sweeps
fn one(dir: &Path, mode: Mode, max_age: Duration, now: SystemTime) -> Sweep {
    let store = conversations::store(dir);
    // the sizes come from a dry run first: a path is gone once it is swept
    let would = merged(store.sweep_tmp(max_age, now, true), store.sweep_loose_tmp(max_age, now, true));
    let sizes = sizes(&dir.join(microprotocol_util::locations::TMP_DIR), &would.removed);
    #[cfg(test)]
    BETWEEN.with(|hook| {
        if let Some(f) = hook.borrow().as_ref() {
            f(dir);
        }
    });
    let swept = if mode == Mode::Delete {
        merged(store.sweep_tmp(max_age, now, false), store.sweep_loose_tmp(max_age, now, false))
    } else {
        would
    };
    report(dir, mode, &swept, &sizes)
}

#[cfg(test)]
type Hook = Box<dyn Fn(&Path)>;

#[cfg(test)]
thread_local! {
    /// called between the dry run that sizes and the sweep that deletes: where a test swaps a link in
    static BETWEEN: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}

/// the two sweeps' results as one; a failure both say (a refused `tmp/`) once
fn merged(mut swept: Swept, loose: Swept) -> Swept {
    swept.removed.extend(loose.removed);
    swept.kept += loose.kept;
    for failed in loose.failed {
        if !swept.failed.contains(&failed) {
            swept.failed.push(failed);
        }
    }
    swept.links.extend(loose.links);
    swept
}

/// `path` for a log line, escaped: an agent chose its names
fn escaped(path: &Path) -> String {
    path.display().to_string().escape_debug().to_string()
}

/// `text` with every character `escape_debug` would escape escaped, but for the backslash and the quotes (a
/// reason may hold a name an agent chose; one already escaped stays as it is): the controls, the line and
/// paragraph separators and the bidi and other format characters
fn controls_escaped(text: &str) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, '\\' | '\'' | '"') || c.escape_debug().nth(1).is_none() {
                c.to_string()
            } else {
                c.escape_debug().to_string()
            }
        })
        .collect()
}

fn report(dir: &Path, mode: Mode, swept: &Swept, sizes: &[Sized]) -> Sweep {
    let verb = if mode == Mode::Delete {
        "removed"
    } else {
        "would remove"
    };
    let mut lines = Vec::new();
    let mut total = 0;
    for path in &swept.removed {
        let sized = sizes.iter().find(|sized| &sized.path == path);
        let bytes = sized.map_or(0, |sized| sized.bytes);
        total += bytes;
        match sized.and_then(|sized| sized.link.as_ref()) {
            Some(target) => lines.push(format!(
                "tmp sweep: {verb} {} (a link to {}: unlinked, not followed)",
                escaped(path),
                escaped(target)
            )),
            None => lines.push(format!("tmp sweep: {verb} {} ({})", escaped(path), human(bytes))),
        }
    }
    for (path, why) in &swept.failed {
        lines.push(format!("tmp sweep: can't remove {}: {}", escaped(path), controls_escaped(why)));
    }
    for (path, target) in &swept.links {
        lines.push(format!(
            "tmp sweep: a link was unlinked, its target left alone: {} led to {}",
            escaped(path),
            escaped(target)
        ));
    }
    if let Some((path, why)) = swept.failed.first() {
        let count = swept.failed.len();
        lines.push(format!(
            "{FAILED_IN}{}: can't remove {count} {}, the first {}: {} (each path at debug)",
            escaped(dir),
            if count == 1 { "path" } else { "paths" },
            escaped(path),
            controls_escaped(why)
        ));
    }
    let summary = format!(
        "tmp sweep of {}{}: {verb} {} ({}), kept {}, failed {}{}",
        escaped(dir),
        if mode == Mode::Delete {
            ""
        } else {
            " (dry run)"
        },
        swept.removed.len(),
        human(total),
        swept.kept,
        swept.failed.len(),
        if swept.links.is_empty() {
            String::new()
        } else {
            format!(", links unlinked {}", swept.links.len())
        }
    );
    let mut record = lines.clone();
    record.push(summary.clone());
    if !swept.removed.is_empty() || !swept.failed.is_empty() {
        lines.push(summary);
    }
    Sweep { lines, record }
}

/// a top-level entry of `tmp/`, sized: its bytes, and where it leads when it is a link
#[derive(Debug, PartialEq, Eq)]
pub struct Sized {
    pub path: PathBuf,
    pub bytes: u64,
    pub link: Option<PathBuf>,
}

/// the sizes of `paths`, top-level entries of the `tmp/` at `tmp`, read through no-follow handles: the folder
/// holding `tmp` by its realpath (it may be reached through a link, and agents cannot write it), then `tmp` and
/// everything below it opened with `O_NOFOLLOW`, never by a path; a link counts as itself and is not followed. A
/// `tmp` that is a link, or can't be opened, sizes all at 0 (the sweep says why)
pub fn sizes(tmp: &Path, paths: &[PathBuf]) -> Vec<Sized> {
    let root = open_tmp(tmp);
    paths
        .iter()
        .map(|path| {
            // only an entry directly in `tmp/` is sized: anything else would be sized as its top-level namesake
            let (bytes, link) = match (&root, path.file_name(), path.parent() == Some(tmp)) {
                (Some(root), Some(name), true) => (size_at(root, name, 0), link_target(root, name)),
                _ => (0, None),
            };
            Sized { path: path.clone(), bytes, link }
        })
        .collect()
}

/// `tmp`, opened from its parent's realpath (the microspace's root: a start folder, resolved once, as the walk's
/// `root` does) with no link followed at `tmp` itself
fn open_tmp(tmp: &Path) -> Option<OwnedFd> {
    let parent = fs::canonicalize(tmp.parent()?).ok()?;
    let parent = rfs::open(&parent, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Perms::empty()).ok()?;
    open_dir_at(&parent, tmp.file_name()?)
}

/// the folder `name` of `dir`, opened with `O_NOFOLLOW`: None for a link or anything else not a folder
fn open_dir_at(dir: &impl AsFd, name: &OsStr) -> Option<OwnedFd> {
    rfs::openat(dir, name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Perms::empty()).ok()
}

/// where the entry `name` of `dir` leads, when it is a link
fn link_target(dir: &impl AsFd, name: &OsStr) -> Option<PathBuf> {
    let st = rfs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    (FileType::from_raw_mode(st.st_mode as _) == FileType::Symlink)
        .then(|| rfs::readlinkat(dir, name, Vec::new()).ok())
        .flatten()
        .map(|target| PathBuf::from(std::ffi::OsString::from_vec(target.into_bytes())))
}

/// the bytes of the entry `name` of `dir`, by `lstat` and handles: a file's or a link's own size, a folder's
/// entries' summed (one handle per level, none deeper than [`MAX_DEPTH`])
fn size_at(dir: &impl AsFd, name: &OsStr, depth: usize) -> u64 {
    let Ok(st) = rfs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) else {
        return 0;
    };
    if FileType::from_raw_mode(st.st_mode as _) != FileType::Directory {
        return u64::try_from(st.st_size).unwrap_or(0);
    }
    if depth >= MAX_DEPTH {
        return 0;
    }
    // swapped for a link since the `lstat`: the open refuses it, and it counts as nothing
    let Some(sub) = open_dir_at(dir, name) else {
        return 0;
    };
    let Ok(entries) = rfs::Dir::read_from(&sub) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| !matches!(entry.file_name().to_bytes(), b"." | b".."))
        .map(|entry| size_at(&sub, OsStr::from_bytes(entry.file_name().to_bytes()), depth + 1))
        .sum()
}

/// a size for a log: `512 B`, `3.4 KB`, `12.0 MB`
pub fn human(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if unit == "B" {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {unit}")
    }
}

#[cfg(test)]
mod tests;
