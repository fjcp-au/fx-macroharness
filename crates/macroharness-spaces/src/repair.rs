//! The re-pairing ladders: finding again the file or folder a conversation
//! is about, after it moved (fx-microprotocol's docs/file-sessions.md,
//! "Re-pairing"; fx-macroscope's docs/agent-target-repairing-design.md).
//! These only look: the caller writes `about`, the index and the views
//!
//! - **A file conversation** (`ladder`), in order, the first rung that
//!   answers wins:
//!   1. its path is a file: `Here`
//!   2. its identity (`FileId`) names a file now: `Moved`; on macOS by the
//!      platform's own lookup (`ident::locate`), else by walking the root
//!      (and then only when the size, or the name, agrees: inodes are reused)
//!   3. its content (`FileHash`: sha256 and size) is a file's: `search`, which
//!      is bounded; one match is `Moved`, several are `Several` (or the one with
//!      the old name), none is `Gone`
//! - **A folder conversation** (`folder_ladder`): its `cwd` is a folder
//!   (`Here`); its `dir_id` names a folder of the microspace (`Paired`); the
//!   names in it (`CwdId.children`) match one folder far better than any
//!   other (`Proposed`: a guess, which only proposes); else `Nothing`
//! - **The bounds of a search:** the microspace's root only, no dot-folder,
//!   nothing excluded, no nested microspace, no symlink, nothing git ignores;
//!   only files of the recorded size are hashed, at most `MAX_HASHED` of
//!   them, and the whole search is over after `MAX_TIME`; a recorded size
//!   under `MIN_SIZE` is not searched for at all (too many files look alike)

use std::collections::BTreeSet;
use std::ffi::CString;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use microprotocol::file_session::{FileHash, FileId, MAX_CANDIDATES};
use microprotocol::repair::CwdId;

use crate::files;
use crate::ident;
use crate::microspaces;
use macroharness_wire::walked::{self, Kind};

/// the most files whose content a search reads
pub const MAX_HASHED: usize = 200;

/// the longest a search runs
pub const MAX_TIME: Duration = Duration::from_secs(2);

/// the smallest recorded size a search is run for
pub const MIN_SIZE: u64 = 64;

/// the most entries a walk looks at before it gives up
const WALK_LIMIT: usize = 200_000;

/// a folder's name match: the least share of the larger set of names the two
/// have in common, in percent, and the least names
const MIN_OVERLAP: usize = 80;
const MIN_COMMON: usize = 3;

/// how far in front, in percent, the best name match must be of the second
const MIN_LEAD: usize = 20;

/// what the same folder name is worth in a name match, in percent
const SAME_NAME: usize = 10;

/// what the file ladder found
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ladder {
    /// the file is where it was
    Here,
    /// the file is at this path (relative to the root)
    Moved(String),
    /// several files fit and none is the one: up to `MAX_CANDIDATES`, the
    /// likeliest first
    Several(Vec<String>),
    /// nothing fits; `limited` when the search for content stopped at its
    /// bounds before it had looked everywhere
    Gone { limited: bool },
}

/// run the file ladder for a conversation that was linked to `old` (relative
/// to `dir`, the root), with the identity and the hash it recorded. `taken`
/// says whether a path already has a conversation: such a file is not a
/// match for its content
pub fn ladder(
    dir: &Path,
    old: &str,
    id: Option<&FileId>,
    hash: Option<&FileHash>,
    exclude: &[CString],
    taken: &dyn Fn(&str) -> bool,
) -> Ladder {
    let near = near(dir, old, id, hash, exclude);
    if near != (Ladder::Gone { limited: false }) {
        return near;
    }
    let Some(hash) = hash.filter(|hash| hash.is_usable() && hash.size >= MIN_SIZE) else {
        return Ladder::Gone { limited: false };
    };
    let (found, limited) = search(dir, hash, exclude, taken);
    match choose(found, old) {
        Choice::None => Ladder::Gone { limited },
        Choice::One(path) => Ladder::Moved(path),
        Choice::Several(paths) => Ladder::Several(paths),
    }
}

/// the ladder's cheap rungs alone, its path and its identity, with no
/// search for its content: `Here`, `Moved`, or `Gone` (never limited)
pub fn near(
    dir: &Path,
    old: &str,
    id: Option<&FileId>,
    hash: Option<&FileHash>,
    exclude: &[CString],
) -> Ladder {
    if walked::is_file(&dir.join(old)) {
        return Ladder::Here;
    }
    match id.and_then(|id| by_identity(dir, old, id, hash, exclude)) {
        Some(moved) => Ladder::Moved(moved),
        None => Ladder::Gone { limited: false },
    }
}

/// the file `id` names now, as a path under `dir`
fn by_identity(
    dir: &Path,
    old: &str,
    id: &FileId,
    hash: Option<&FileHash>,
    exclude: &[CString],
) -> Option<String> {
    if cfg!(target_os = "macos") {
        let found = ident::locate(dir, id)?;
        return walked::is_file(&dir.join(&found)).then_some(found);
    }
    // where inodes are reused, a file that has the identity is the file only
    // when its size or its name agrees
    let found = files::search(dir, id, exclude)?;
    let relative = found.strip_prefix(dir).ok()?.to_str()?.to_owned();
    let size_agrees =
        hash.is_some_and(|hash| walked::metadata(&found).is_ok_and(|m| m.len() == hash.size));
    (size_agrees || name_of(&relative) == name_of(old)).then_some(relative)
}

/// the files under `dir` with the content `hash` records, as relative
/// paths; and whether the search stopped at its bounds. Never a path
/// `taken` says has a conversation
pub fn search(
    dir: &Path,
    hash: &FileHash,
    exclude: &[CString],
    taken: &dyn Fn(&str) -> bool,
) -> (Vec<String>, bool) {
    let started = Instant::now();
    let mut limited = false;
    // list first: the files of the size recorded, by name alone
    let mut sized: Vec<String> = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    let mut seen = 0;
    'walk: while let Some(folder) = folders.pop() {
        let Ok(opened) = walked::dir(&folder) else {
            continue;
        };
        let Ok(entries) = opened.entries() else {
            continue;
        };
        for (name, kind) in entries {
            seen += 1;
            if seen > WALK_LIMIT || started.elapsed() > MAX_TIME {
                limited = true;
                break 'walk;
            }
            let path = folder.join(&name);
            if kind == Kind::Dir {
                if enterable(&path, &name.to_string_lossy(), exclude) {
                    folders.push(path);
                }
            } else if kind == Kind::File
                && opened
                    .open_file(&name)
                    .and_then(|file| file.metadata())
                    .is_ok_and(|meta| meta.len() == hash.size)
            {
                if let Some(relative) = path
                    .strip_prefix(dir)
                    .ok()
                    .and_then(|path| path.to_str())
                {
                    if !taken(relative) {
                        sized.push(relative.to_owned());
                    }
                }
            }
        }
    }
    sized.sort();
    let ignored = git_ignored(dir, &sized);
    sized.retain(|path| !ignored.contains(path));
    // then read only those
    let mut found = Vec::new();
    // `hashed` is how many are read before this one
    for (hashed, path) in sized.into_iter().enumerate() {
        if hashed >= MAX_HASHED || started.elapsed() > MAX_TIME {
            limited = true;
            break;
        }
        if ident::sha256_of(&dir.join(&path)).as_deref() == Some(hash.value.as_str()) {
            found.push(path);
        }
    }
    (found, limited)
}

/// whether a search goes into the folder at `path`, called `name`: not a
/// dot-folder, not one excluded, not a microspace of its own
fn enterable(path: &Path, name: &str, exclude: &[CString]) -> bool {
    !name.starts_with('.')
        && !microspaces::excluded(name, exclude)
        && !walked::is_dir(&path.join(".microspace"))
}

/// which of `paths` (relative to `dir`) git ignores there: none when `dir`
/// is not in a repository, or git is not there, or `dir` is itself ignored
/// (then nothing under it is told apart from the rest)
fn git_ignored(dir: &Path, paths: &[String]) -> BTreeSet<String> {
    let mut ignored = BTreeSet::new();
    if paths.is_empty() {
        return ignored;
    }
    // a microspace that sits in an ignored folder would have everything
    // ignored: only what git ignores within it counts
    let inside = Command::new("git")
        .args(["check-ignore", "-q", "--", "."])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if inside {
        return ignored;
    }
    let Ok(mut child) = Command::new("git")
        .args(["check-ignore", "-z", "--stdin"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return ignored;
    };
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    // the answer is read on this thread while the paths are written on
    // another, so neither pipe fills and blocks the other
    let stdin = child.stdin.take();
    let writer = std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(&input);
        }
    });
    if let Ok(output) = child.wait_with_output() {
        for name in output.stdout.split(|byte| *byte == 0) {
            if let Ok(name) = std::str::from_utf8(name) {
                if !name.is_empty() {
                    ignored.insert(name.to_owned());
                }
            }
        }
    }
    let _ = writer.join();
    ignored
}

/// the choice among files that fit
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    None,
    One(String),
    /// the likeliest first, at most `MAX_CANDIDATES`
    Several(Vec<String>),
}

/// choose among `found` for the file that was at `old`: the only one, else
/// the only one that still has the old name, else none is chosen and they
/// are put in order: the old name first, then the nearest to the old folder
pub fn choose(mut found: Vec<String>, old: &str) -> Choice {
    found.sort();
    found.dedup();
    match found.len() {
        0 => return Choice::None,
        1 => return Choice::One(found.remove(0)),
        _ => {}
    }
    let same: Vec<&String> = found
        .iter()
        .filter(|path| name_of(path) == name_of(old))
        .collect();
    if let [only] = same.as_slice() {
        return Choice::One((*only).clone());
    }
    let old_folder: Vec<&str> = folder_of(old).split('/').collect();
    found.sort_by_key(|path| {
        let shared = folder_of(path)
            .split('/')
            .zip(&old_folder)
            .take_while(|(a, b)| a == *b)
            .count();
        (name_of(path) != name_of(old), std::cmp::Reverse(shared))
    });
    found.truncate(MAX_CANDIDATES);
    Choice::Several(found)
}

/// the last part of a path
fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// a path without its last part ("" for a name alone)
fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// what the folder ladder found
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Folder {
    /// the working directory is there
    Here,
    /// the folder's identity names this folder (relative to the root), which
    /// is sure enough to pair at once
    Paired(String),
    /// the folder's names fit this folder (relative to the root) far better
    /// than any other: a guess, which is only proposed
    Proposed(String),
    /// nothing fits
    Nothing,
}

/// run the folder ladder for a folder conversation whose working directory
/// was `cwd` (relative to `dir`, the root, and not the root), with the
/// record it kept of the folder
pub fn folder_ladder(dir: &Path, cwd: &str, record: &CwdId, exclude: &[CString]) -> Folder {
    if walked::is_dir(&dir.join(cwd)) {
        return Folder::Here;
    }
    if let Some(found) = folder_by_identity(dir, cwd, &record.dir_id, exclude) {
        return Folder::Paired(found);
    }
    match folder_by_names(dir, cwd, record, exclude) {
        Some(found) => Folder::Proposed(found),
        None => Folder::Nothing,
    }
}

/// the folder `id` names now (never the root, never a dot-folder)
fn folder_by_identity(dir: &Path, cwd: &str, id: &FileId, exclude: &[CString]) -> Option<String> {
    if cfg!(target_os = "macos") {
        let found = ident::locate(dir, id)?;
        return walked::is_dir(&dir.join(&found)).then_some(found);
    }
    // where inodes are reused, the name has to agree as well
    let on_volume = id.volume.is_none() || ident::volume_of(dir) == id.volume;
    if !on_volume {
        return None;
    }
    let started = Instant::now();
    let mut folders = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        let opened = walked::dir(&folder).ok()?;
        for (entry, kind) in opened.entries().ok()? {
            seen += 1;
            if seen > WALK_LIMIT || started.elapsed() > MAX_TIME {
                return None;
            }
            if kind != Kind::Dir {
                continue;
            }
            let path = folder.join(&entry);
            let name = entry.to_string_lossy().into_owned();
            if !enterable(&path, &name, exclude) {
                continue;
            }
            let same = opened
                .open_file(&entry)
                .and_then(|file| file.metadata())
                .is_ok_and(|meta| meta.ino() == id.inode && meta.dev() == id.device);
            if same && name == name_of(cwd) {
                return path.strip_prefix(dir).ok()?.to_str().map(str::to_owned);
            }
            folders.push(path);
        }
    }
    None
}

/// the folder whose names are those `record` kept, when one is far ahead
/// of every other: each folder of the root scores the share of the larger set
/// of names that the two have in common (at least `MIN_OVERLAP`, from at
/// least `MIN_COMMON` names), and the old folder's name is worth a little;
/// the best must be `MIN_LEAD` in front of the second
fn folder_by_names(dir: &Path, cwd: &str, record: &CwdId, exclude: &[CString]) -> Option<String> {
    if record.children.len() < MIN_COMMON {
        return None;
    }
    let started = Instant::now();
    let mut scored: Vec<(usize, String)> = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        let Ok(entries) = walked::entries(&folder) else {
            continue;
        };
        for (entry, kind) in entries {
            seen += 1;
            if seen > WALK_LIMIT || started.elapsed() > MAX_TIME {
                return best(scored);
            }
            if kind != Kind::Dir {
                continue;
            }
            let path = folder.join(&entry);
            let name = entry.to_string_lossy().into_owned();
            if !enterable(&path, &name, exclude) {
                continue;
            }
            let Some(relative) = path
                .strip_prefix(dir)
                .ok()
                .and_then(|relative| relative.to_str())
                .map(str::to_owned)
            else {
                continue;
            };
            if let Some(mut score) = overlap(&path, record) {
                if name == name_of(cwd) {
                    score += SAME_NAME;
                }
                scored.push((score, relative));
            }
            folders.push(path);
        }
    }
    best(scored)
}

/// the share, in percent, of the larger set of names that the folder at
/// `path` and the record have in common; none when it is below the least or
/// the names in common are too few
fn overlap(path: &Path, record: &CwdId) -> Option<usize> {
    let names = walked::entries(path)
        .ok()?
        .into_iter()
        .map(|(name, _)| name.to_string_lossy().into_owned());
    let here = CwdId::new(record.dir_id.clone(), names).children;
    let common = here
        .iter()
        .filter(|name| record.children.binary_search(name).is_ok())
        .count();
    let larger = here.len().max(record.children.len());
    let share = common * 100 / larger.max(1);
    (common >= MIN_COMMON && share >= MIN_OVERLAP).then_some(share)
}

/// the highest score, when it leads the second by `MIN_LEAD`
fn best(mut scored: Vec<(usize, String)>) -> Option<String> {
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    // a lone candidate leads by its own score, which is at least the overlap
    let lead = scored.first()?.0 - scored.get(1).map_or(0, |second| second.0);
    (lead >= MIN_LEAD).then(|| scored.remove(0).1)
}

#[cfg(test)]
mod tests;
