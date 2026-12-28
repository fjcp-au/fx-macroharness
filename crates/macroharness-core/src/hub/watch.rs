//! The tree's watcher (the suite's design repo's
//! `docs/2026-12-04-tree-on-expand-design.md`, the watcher "as built"): one
//! FSEvents stream, with file events, while any client has a level open, so
//! a change on disk alone reaches the open levels.
//!
//! - **The stream:** on the macrospace root (in an anonymous harness, on each
//!   folder it lists), started with the first open level and stopped with
//!   the last, when the git-ignored paths' answers are forgotten too;
//!   started again when its roots change
//! - **The filter, in the stream's callback** ([`keep`]): a change is kept
//!   only at an open level's folder, a direct child of one, an ancestor of
//!   one (a move or a removal), a `.gitignore` in one or in an ancestor of
//!   one, or a repository's `.git/info/exclude`; the rest of the tree is
//!   dropped before it reaches the hub
//! - **What changed** ([`shown`]): a write to a file's contents or its
//!   metadata, or a read, is dropped too, as a level shows neither, unless
//!   it is to a `.gitignore` or an `exclude`; a make, a removal, a rename
//!   and FSEvents' merged changes are kept
//! - **In the hub:** a kept change goes to the ignored paths' cache, which
//!   may ask git again, and marks the open levels due, built at most every
//!   [`COALESCE`]; a lost track (FSEvents' "must scan subdirs") asks every
//!   repository again and marks them due
//! - **Paths:** FSEvents names a path with its links resolved (`/private/var`
//!   for `/var`); the callback names it again under the root as the hub
//!   does
//! - **No stream** (FSEvents refused it): the levels follow the looks at the
//!   tree alone, as they did before the watcher; the refusal is logged once
//!   per start

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use notify::event::{EventKind, ModifyKind};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use super::{Hub, HubMsg};

/// the least time between two builds of the open levels for changes on disk
pub(super) const COALESCE: Duration = Duration::from_millis(300);

/// the stream, what its callback keeps, and when the levels are next due
#[derive(Default)]
pub(super) struct Watch {
    /// the running stream (dropping it stops it)
    stream: Option<RecommendedWatcher>,
    /// the roots a stream was last started on, as the hub names them, even
    /// if FSEvents refused it (`None`: none, as no level is open)
    started: Option<Vec<PathBuf>>,
    /// what the callback keeps, shared with it
    folders: Arc<Mutex<Folders>>,
    /// when the levels were last built for a change on disk
    at: Option<Instant>,
    /// when the next build is due (a change waits for it)
    pub(super) due: Option<Instant>,
}

/// what the stream's callback keeps
#[derive(Debug, Default)]
pub(super) struct Folders {
    /// each stream root, as FSEvents names it (links resolved) and as the
    /// hub does
    pub(super) roots: Vec<(PathBuf, PathBuf)>,
    /// every open level's folder, as the hub names it
    pub(super) open: BTreeSet<PathBuf>,
}

impl Folders {
    /// `path`, as FSEvents names it, named as the hub does, if an open level
    /// may show a change there
    pub(super) fn kept(&self, path: &Path) -> Option<PathBuf> {
        let path = self.roots.iter().find_map(|(real, named)| {
            let rel = path.strip_prefix(real).ok()?;
            Some(if rel.as_os_str().is_empty() {
                named.clone()
            } else {
                named.join(rel)
            })
        })?;
        keep(&self.open, &path).then_some(path)
    }
}

/// whether an open level may show a change at `path`: an open folder, a
/// direct child of one, an ancestor of one, a `.gitignore` in one or in an
/// ancestor of one, or a `.git/info/exclude` (all as the hub names them)
pub(super) fn keep(open: &BTreeSet<PathBuf>, path: &Path) -> bool {
    if open.contains(path) || path.parent().is_some_and(|parent| open.contains(parent)) {
        return true;
    }
    if open.iter().any(|folder| folder.starts_with(path)) {
        return true;
    }
    if path.file_name().is_some_and(|name| name == ".gitignore") {
        if let Some(parent) = path.parent() {
            return open.iter().any(|folder| folder.starts_with(parent));
        }
    }
    path.ends_with(".git/info/exclude")
}

/// whether a change of `kind` at `path` may change what a level shows: not
/// a read, nor a write to contents or metadata alone, unless to a
/// `.gitignore` or a `.git/info/exclude`
pub(super) fn shown(kind: &EventKind, path: &Path) -> bool {
    let content = matches!(
        kind,
        EventKind::Access(_)
            | EventKind::Modify(ModifyKind::Data(_))
            | EventKind::Modify(ModifyKind::Metadata(_))
    );
    !content
        || path.file_name().is_some_and(|name| name == ".gitignore")
        || path.ends_with(".git/info/exclude")
}

impl Hub {
    /// the stream made to match the open levels: started with the first,
    /// its folders kept current, stopped with the last
    pub(super) fn levels_watch(&mut self) {
        let open = self.levels_folders();
        if open.is_empty() {
            self.watch_stop();
            return;
        }
        let roots = self.watch_roots();
        if self.watch.started.as_ref() != Some(&roots) {
            self.watch_stop();
            self.watch_start(roots, open);
            return;
        }
        lock(&self.watch.folders).open = open;
    }

    /// the watcher saw changes at `paths` (or lost track): each to the
    /// ignored paths' cache, and the open levels due
    pub(super) fn disk_changed(&mut self, paths: Vec<PathBuf>, rescan: bool, now: Instant) {
        if self.watch.started.is_none() {
            // from a stream since stopped
            return;
        }
        let paths = if rescan {
            let repos = self.levels.ignored.repos();
            repos.into_iter().map(|repo| repo.join(".gitignore")).collect()
        } else {
            paths
        };
        for path in paths {
            if let Some(repo) = self.levels.ignored.changed(&path) {
                self.ignored_read(repo);
            }
        }
        if self.watch.due.is_none() {
            let at = self.watch.at.map_or(now, |at| (at + COALESCE).max(now));
            self.watch.due = Some(at);
        }
    }

    /// a due build: every open level built again, and sent where it differs
    pub(super) fn watch_tick(&mut self, now: Instant) {
        if self.watch.due.is_none_or(|due| due > now) {
            return;
        }
        self.watch.due = None;
        self.watch.at = Some(now);
        self.levels_refresh();
    }

    /// where the stream runs, as the hub names it: the macrospace root, or
    /// each folder an anonymous harness lists
    fn watch_roots(&self) -> Vec<PathBuf> {
        if self.settings.anonymous {
            self.nav_locations().into_iter().map(PathBuf::from).collect()
        } else {
            vec![self.settings.root.clone()]
        }
    }

    /// a stream on `roots`, keeping changes at `open`
    fn watch_start(&mut self, roots: Vec<PathBuf>, open: BTreeSet<PathBuf>) {
        let real: Vec<(PathBuf, PathBuf)> = roots
            .iter()
            .filter_map(|named| Some((fs::canonicalize(named).ok()?, named.clone())))
            .collect();
        *lock(&self.watch.folders) = Folders {
            roots: real.clone(),
            open,
        };
        self.watch.started = Some(roots);
        if !self.settings.nav_watch || real.is_empty() {
            return;
        }
        match stream(&real, Arc::clone(&self.watch.folders), self.tx.clone()) {
            Ok(stream) => self.watch.stream = Some(stream),
            Err(err) => tracing::error!("no watcher on the tree's open levels: {err}"),
        }
    }

    /// the stream stopped, and nothing kept; never under the folders' lock,
    /// as stopping waits for the callback
    fn watch_stop(&mut self) {
        if self.watch.started.is_none() {
            return;
        }
        self.watch.stream = None;
        self.watch.started = None;
        self.watch.due = None;
        *lock(&self.watch.folders) = Folders::default();
    }
}

/// an FSEvents stream on each root, its kept changes sent to the hub
fn stream(
    roots: &[(PathBuf, PathBuf)],
    folders: Arc<Mutex<Folders>>,
    tx: Sender<HubMsg>,
) -> notify::Result<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let Ok(event) = event else {
            return;
        };
        let msg = if event.need_rescan() {
            HubMsg::Disk {
                paths: Vec::new(),
                rescan: true,
            }
        } else {
            let paths: Vec<PathBuf> = {
                let folders = lock(&folders);
                let shown = event.paths.iter().filter(|path| shown(&event.kind, path));
                shown.filter_map(|path| folders.kept(path)).collect()
            };
            if paths.is_empty() {
                return;
            }
            HubMsg::Disk {
                paths,
                rescan: false,
            }
        };
        let _ = tx.send(msg);
    })?;
    for (real, _) in roots {
        watcher.watch(real, RecursiveMode::Recursive)?;
    }
    Ok(watcher)
}

/// the folders, past a panic elsewhere
fn lock(folders: &Mutex<Folders>) -> MutexGuard<'_, Folders> {
    folders.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
