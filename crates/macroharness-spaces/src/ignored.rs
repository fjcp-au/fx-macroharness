//! git-ignored paths, per repository (the suite's design repo's
//! `docs/2026-12-04-tree-on-expand-design.md`, "maha"): what a `nav-level`
//! marks `hidden` beside the dot names.
//!
//! - **One read per repository:** `git ls-files -z --others --ignored
//!   --exclude-standard --directory`, as macs runs it: an ignored folder is
//!   named once, with a trailing `/`, never what is in it
//! - **The repository's own config runs nothing:** `core.fsmonitor` off,
//!   hooks to `/dev/null`, no system config, and none of the variables that
//!   point git at another repository or config
//! - **[`IgnoredCache`]** keeps each repository's answer until a change in
//!   it (the watcher's); the read runs off the caller's thread, and until it
//!   answers nothing there is hidden; an answer to a read asked before the
//!   last [`IgnoredCache::clear`] is dropped
//! - **Keyed as the rows are:** [`keyed`] turns a repository's answer into
//!   paths from the macrospace root (absolute in an anonymous harness)

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// the repository's own ignore patterns, the one file in `.git` a read
/// depends on (a worktree's are its main repository's, outside it)
const EXCLUDE: &str = ".git/info/exclude";

/// the variables that would point git at another repository, index or
/// config (and every `GIT_CONFIG*`), left out of git's environment
const POINTERS: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_EXEC_PATH",
];

/// the repository `dir` is in: the nearest folder at or above it holding a
/// `.git` (a folder, or a worktree's file); `dir` is absolute
pub fn repo_of(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|folder| folder.join(".git").symlink_metadata().is_ok())
        .map(Path::to_path_buf)
}

/// the `git` that lists the repository at `repo`'s ignored paths
pub fn command(repo: &Path) -> Command {
    let mut git = Command::new("git");
    git.args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-C"])
        .arg(repo)
        .args(["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(|name| name.starts_with("GIT_CONFIG")) {
            git.env_remove(name);
        }
    }
    for name in POINTERS {
        git.env_remove(name);
    }
    git.env("GIT_CONFIG_NOSYSTEM", "1");
    git
}

/// the repository at `repo`'s ignored paths, relative to it, a folder with a
/// trailing `/`; empty when git fails or is not there (blocking: run it off
/// the hub's thread)
pub fn read(repo: &Path) -> BTreeSet<String> {
    let Ok(output) = command(repo).output() else {
        return BTreeSet::new();
    };
    if !output.status.success() {
        return BTreeSet::new();
    }
    output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .filter_map(|name| std::str::from_utf8(name).ok())
        .map(str::to_owned)
        .collect()
}

/// `repo`'s ignored paths keyed as the rows are, by `key` (a path from the
/// macrospace root, or an absolute one): the trailing `/` dropped; a path
/// with no key (outside the macrospace) and the root (`.`) left out
pub fn keyed(
    repo: &Path,
    ignored: &BTreeSet<String>,
    key: impl Fn(&Path) -> Option<String>,
) -> BTreeSet<String> {
    ignored
        .iter()
        .filter_map(|path| key(&repo.join(path.trim_end_matches('/'))))
        .filter(|key| key != microprotocol_util::workdir::ROOT)
        .collect()
}

/// one repository's answer, and whether one is being read
#[derive(Debug, Default)]
struct Repo {
    /// the last answer: `None` until the first comes
    ignored: Option<BTreeSet<String>>,
    /// a read is running
    reading: bool,
    /// a change came while it ran: read again when it answers
    again: bool,
}

/// each repository's ignored paths, kept until a change in it
#[derive(Debug, Default)]
pub struct IgnoredCache {
    repos: HashMap<PathBuf, Repo>,
    /// how many times it was cleared: a read carries the count it was
    /// asked under, so an answer from before a clear is known
    generation: u64,
}

/// what a read's answer did
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    /// the paths differ from the last answer (or it is the first): the
    /// levels in that repository are built again
    pub changed: bool,
    /// a change came while it ran: start another read of it
    pub again: bool,
}

impl IgnoredCache {
    /// the repository at `repo`'s last answer, if one has come
    pub fn ignored(&self, repo: &Path) -> Option<&BTreeSet<String>> {
        self.repos.get(repo).and_then(|known| known.ignored.as_ref())
    }

    /// whether the caller is to start a read of `repo` now: it has no answer
    /// and none is being read; the read is then taken as running
    pub fn wanted(&mut self, repo: &Path) -> bool {
        let known = self.repos.entry(repo.to_path_buf()).or_default();
        if known.ignored.is_some() || known.reading {
            return false;
        }
        known.reading = true;
        true
    }

    /// what a read asked now carries, for [`found`](Self::found)
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// every repository asked about, for a watcher that lost track of what
    /// changed (each then goes to [`changed`](Self::changed) as a whole)
    pub fn repos(&self) -> Vec<PathBuf> {
        self.repos.keys().cloned().collect()
    }

    /// a read of `repo`, asked under `generation`, answered `ignored`; an
    /// answer asked before a `clear` is dropped, as no watcher followed the
    /// repository then
    pub fn found(&mut self, repo: &Path, generation: u64, ignored: BTreeSet<String>) -> Found {
        let known = self.repos.get_mut(repo).filter(|_| generation == self.generation);
        let Some(known) = known else {
            return Found {
                changed: false,
                again: false,
            };
        };
        let changed = known.ignored.as_ref() != Some(&ignored);
        known.ignored = Some(ignored);
        let again = known.again;
        known.again = false;
        known.reading = again;
        Found { changed, again }
    }

    /// the watcher saw a change at `path` (absolute): the repository to read
    /// again now, if any. None for a repository not asked about, or a change
    /// inside its `.git` (but its `info/exclude`) or strictly below one of
    /// its ignored folders; one being read is read again when it answers.
    /// The last answer stands until the new one comes, so nothing flickers
    pub fn changed(&mut self, path: &Path) -> Option<PathBuf> {
        let repo = repo_of(path.parent()?)?;
        let known = self.repos.get_mut(&repo)?;
        let rel = path.strip_prefix(&repo).ok()?.to_str()?;
        if rel == ".git" || (rel.starts_with(".git/") && rel != EXCLUDE) {
            return None;
        }
        if let Some(ignored) = &known.ignored {
            if under_ignored(rel, ignored) {
                return None;
            }
        }
        if known.reading {
            known.again = true;
            return None;
        }
        known.reading = true;
        Some(repo)
    }

    /// forget every answer: the watcher stopped (no client has a level
    /// open), so none is known to be current
    pub fn clear(&mut self) {
        self.repos.clear();
        self.generation += 1;
    }
}

/// `rel` is strictly below a folder in `ignored`
fn under_ignored(rel: &str, ignored: &BTreeSet<String>) -> bool {
    let mut prefix = String::new();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            return false;
        }
        prefix.push_str(part);
        prefix.push('/');
        if ignored.contains(&prefix) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
