//! File conversations on disk (fx-microprotocol's docs/file-sessions.md):
//! what each conversation is about (its meta's `about`, read through the
//! conversation store), and the microspace's index of them, `files.toml`
//! (a file's path to its conversation's stamp), which the harness keeps.
//!
//! - **The `about`s are the truth:** an index that is missing, won't read,
//!   or names a conversation that's gone is made again from them
//!   (`Store::rebuild_files_index`) and written
//! - **Writing `about`:** the harness has the store (`Meta`) rewrite
//!   meta, which keeps every other field, and only while no MICA
//!   holds the conversation (a MICA in file mode writes its own)
//! - **Finding a file again** (`search`): by its identity (`FileId`, device
//!   and inode), walking the microspace as the walk of the root does: real
//!   folders only, no dot-folder, nothing excluded; `repair` has the whole
//!   ladder (path, identity, content)
//! - **What the harness records** (when it is the writer): `about`'s `hash`
//!   and the identity's `volume` (`refresh`, `record_hash`), and a folder
//!   conversation's `cwd_id` (`record_cwd`), so a moved file or folder can be
//!   found again; `note` adds a line to the transcript when one is re-paired
//! - **One writer at a time:** every read-modify-write of the index
//!   (`load_index`'s rebuild, `save_index`'s `kinds`, and a caller's whole
//!   change by `update_index`, its kinds' moves with it) holds an
//!   exclusive `flock` on the conversations directory itself (`locked`), so
//!   threads and harnesses at once never lose each other's entries; inside
//!   it only the unlocked forms are called (a second flock in one thread
//!   would wait on its own); a plain read takes it too (holds are short),
//!   and it waits with no timeout, so a holder wedged mid-write would stall
//!   the hub: in theory only, as each hold is one small file's read and write;
//!   a nested call is caught by a `debug_assert!` (a flag per thread), and a
//!   file system where it can't lock is said once per process
//! - **The rule for every writer of `files.toml`,** in any program (MICA's
//!   `microharness-convos` included, should it ever write the index): take
//!   this same exclusive `flock` on the agent store's directory for the whole
//!   read-modify-write, and replace the file whole (a temp file of its own,
//!   renamed in); a check that decides a write (is this path taken?) is made
//!   inside the same hold, as `update_index`'s callers do

use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use microharness_convos::files::{FilesIndex, INDEX_FILE};
use microharness_convos::meta::{FILE_ID_KEY, KIND_KEY};
use microharness_convos::placement;
use microharness_convos::store::{read_agent_json, write_agent_json};
use microharness_convos::{Meta, Store};
use microprotocol_util::locations;
use microprotocol::entry::{Body, Entry};
use microprotocol::file_session::{About, FileHash, FileId, View};
use microprotocol::repair::{CwdId, CwdProposal};
use microprotocol::segment;
use microprotocol_util::clock::LocalTime;
use macroharness_wire::walked;
use microprotocol_util::workdir;
use rustix::fs::{self as rfs, AtFlags, Mode as Perms, OFlags};
use toml::{Table, Value};

use crate::conversations;
use crate::ident;
use crate::microspaces;

/// the most entries a search looks at before it gives up
const SEARCH_LIMIT: usize = 200_000;

/// a package's `meta.json` key for its file's last content hash
/// (fx-microprotocol's `ConversationMeta::file_hash`, a `FileHash`)
pub const FILE_HASH_KEY: &str = "file_hash";

/// the index's file in a conversations directory
pub fn index_file(convos: &Path) -> PathBuf {
    convos.join(INDEX_FILE)
}

/// the directory name of the conversation with `stamp` in `convos`, if it
/// is there (not archived)
pub fn named(convos: &Path, stamp: &str) -> Option<String> {
    ids(convos)
        .into_iter()
        .find(|id| conversations::stamp(id) == stamp)
        .or_else(|| {
            // a package's id: its path from the root (never a copy)
            conversations::known_where(convos, |entry| {
                entry.package.is_some() && entry.stamp == stamp && !entry.copy
            })
            .into_iter()
            .next()
            .map(|entry| entry.id)
        })
}

/// the packages of `convos` that are live file agents (not lost, not a
/// copy), each with its file's path from the microspace root
fn package_files(convos: &Path) -> Vec<(microharness_convos::Entry, String)> {
    if conversations::root_of(convos).is_none() {
        return Vec::new();
    }
    conversations::list_in(convos)
        .into_iter()
        .filter(|entry| entry.package.is_some() && !entry.lost && !entry.copy)
        .filter_map(|entry| {
            let path = conversations::about_entry(&entry).live_file()?.to_owned();
            Some((entry, path))
        })
        .collect()
}

/// an attached agent's package, as the follow sees it (lost or not)
#[derive(Debug, Clone)]
pub struct Attached {
    /// its conversation's stamp
    pub stamp: String,
    /// its id in the listing (for `about`, `write_about` and `note`)
    pub id: String,
    /// its file's path from the microspace root
    pub path: String,
    /// a live session holds it
    pub held: bool,
    /// its file's identity, as `meta.json` records it
    pub file_id: Option<FileId>,
    /// its file's last content hash, as `meta.json` records it
    pub hash: Option<FileHash>,
}

/// every attached agent's package in `convos` (lost ones too; never a copy)
pub fn attached(convos: &Path) -> Vec<Attached> {
    if conversations::root_of(convos).is_none() {
        return Vec::new();
    }
    conversations::list_in(convos)
        .into_iter()
        .filter(|entry| entry.package.is_some() && !entry.copy)
        .filter_map(|entry| {
            let About::File { path, .. } = conversations::about_entry(&entry) else {
                return None;
            };
            let (file_id, hash) = recorded(&entry.path);
            Some(Attached {
                stamp: entry.stamp,
                id: entry.id,
                path,
                held: entry.held,
                file_id,
                hash,
            })
        })
        .collect()
}

/// a package's record of its file, from its conversation's `meta.json`:
/// its identity and its last content hash (a bad value reads as none)
fn recorded(conversation: &Path) -> (Option<FileId>, Option<FileHash>) {
    let meta = Meta::read(conversation);
    let read = |key: &str| meta.other.get(key).cloned();
    (
        read(FILE_ID_KEY).and_then(|value| serde_json::from_value(value).ok()),
        read(FILE_HASH_KEY).and_then(|value| serde_json::from_value(value).ok()),
    )
}

/// the old store's index alone (`files.toml`), without the packages'
/// file agents `load_index` adds
pub fn load_old_index(convos: &Path) -> FilesIndex {
    locked(convos, || load_unlocked(convos))
}

/// the directory names of the conversations in `convos`
fn ids(convos: &Path) -> Vec<String> {
    Store::new(convos)
        .paths()
        .into_iter()
        .filter_map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .collect()
}

/// the index of the conversations in `convos`: as it is on disk, or made
/// again from the `about`s (and written, unless there is nothing to write
/// and no index was there)
pub fn load_index(convos: &Path) -> FilesIndex {
    let mut index = locked(convos, || load_unlocked(convos));
    // the packages' file agents, which `files.toml` (the old store's, retired
    // with the move) never lists: read here, never written to it
    for (entry, path) in package_files(convos) {
        index.files.entry(path).or_insert(entry.stamp);
    }
    index
}

/// `load_index`, under a lock its caller holds
fn load_unlocked(convos: &Path) -> FilesIndex {
    let text = walked::read_to_string(&index_file(convos)).ok();
    if let Some(index) = text
        .as_deref()
        .and_then(|text| FilesIndex::parse(text).ok())
    {
        let ids = ids(convos);
        let all_there = index
            .files
            .values()
            .all(|stamp| ids.iter().any(|id| conversations::stamp(id) == stamp));
        if all_there {
            return index;
        }
    }
    let index = Store::new(convos).rebuild_files_index();
    if text.is_some() || !index.files.is_empty() {
        if let Err(err) = save_unlocked(convos, &index, &[]) {
            tracing::error!(
                "can't write {}: {err}",
                index_file(convos).display()
            );
        }
    }
    index
}

/// keep the index, replacing its file whole; the file's `kinds` table (which
/// `FilesIndex` doesn't know) is kept for the paths still in `files`. The
/// packages' file agents, which `load_index` merges into what it reads, are
/// left out, so a merged view saved back never puts them in `files.toml`
/// (`update_index` reads the file alone, unmerged)
pub fn save_index(convos: &Path, index: &FilesIndex) -> io::Result<()> {
    let packages = package_files(convos);
    let mut own = index.clone();
    own.files.retain(|path, stamp| {
        !packages
            .iter()
            .any(|(entry, file)| file == path && entry.stamp == *stamp)
    });
    locked(convos, || save_unlocked(convos, &own, &[]))
}

/// a change to the index, made by `update_index`'s caller while it holds the
/// lock: `index` as it is on disk, to change in place
pub struct IndexEdit {
    /// the index, as read (or made again) under the lock
    pub index: FilesIndex,
    /// the kinds to move, from one path to another, as the edit is saved
    moves: Vec<(String, String)>,
    /// whether the edit is written at the end
    save: bool,
}

impl IndexEdit {
    /// the kind recorded for `from` is recorded for `to` instead (a rename,
    /// a relink, a `file-moved`), once the edit is saved
    pub fn move_kind(&mut self, from: &str, to: &str) {
        self.moves.push((from.into(), to.into()));
    }

    /// leave the file as it is: nothing of this edit is written
    pub fn discard(&mut self) {
        self.save = false;
    }
}

/// change the index as one step: read it, let `change` edit it, and write it
/// back, all under the lock, so no other writer's change is lost between;
/// `change`'s answer is returned (a write that fails is reported, as
/// `load_index` does, and the answer stands)
pub fn update_index<R>(convos: &Path, change: impl FnOnce(&mut IndexEdit) -> R) -> R {
    locked(convos, || {
        let mut edit = IndexEdit {
            index: load_unlocked(convos),
            moves: Vec::new(),
            save: true,
        };
        let answer = change(&mut edit);
        if edit.save {
            if let Err(err) = save_unlocked(convos, &edit.index, &edit.moves) {
                tracing::error!(
                    "can't write {}: {err}",
                    index_file(convos).display()
                );
            }
        }
        answer
    })
}

/// `save_index`, under a lock its caller holds, the `kinds` of `moves` moved
/// first
fn save_unlocked(convos: &Path, index: &FilesIndex, moves: &[(String, String)]) -> io::Result<()> {
    let mut table: Table = index
        .render()
        .parse()
        .map_err(|err| io::Error::other(format!("the index won't render: {err}")))?;
    let mut kinds = kinds_on_disk(convos);
    for (from, to) in moves {
        if let Some(kind) = kinds.remove(from) {
            kinds.insert(to.clone(), kind);
        }
    }
    let kept: Table = kinds
        .into_iter()
        .filter(|(path, _)| index.files.contains_key(path))
        .collect();
    if !kept.is_empty() {
        table.insert(KINDS.into(), Value::Table(kept));
    }
    write_table(convos, &table)
}

/// link the conversation `id` (stamp `stamp`) to the file `path` of the
/// microspace `dir`, as one step under the index's lock: unless a
/// conversation other than this one and `may_hold` (one a replace orphans)
/// has `path` by then, its `about` is written and the index has it on `path`
/// alone (its kind moved from its old path); `Ok(false)` when `path` was
/// taken, and nothing is written; an `about` that can't be written is the
/// error, and nothing else is written either
pub fn link_file(
    convos: &Path,
    dir: &Path,
    id: &str,
    path: &str,
    may_hold: Option<&str>,
) -> io::Result<bool> {
    let stamp = conversations::stamp(id);
    update_index(convos, |edit| {
        let taken = edit
            .index
            .files
            .get(path)
            .is_some_and(|held| held != stamp && Some(held.as_str()) != may_hold);
        if taken {
            edit.discard();
            return Ok(false);
        }
        if let Err(err) = write_about(convos, id, &linked(dir, path)) {
            edit.discard();
            return Err(err);
        }
        if let Some(old) = edit
            .index
            .files
            .iter()
            .find(|(_, held)| *held == stamp)
            .map(|(old, _)| old.clone())
        {
            edit.move_kind(&old, path);
        }
        edit.index.files.retain(|_, held| held != stamp);
        edit.index.files.insert(path.into(), stamp.into());
        Ok(true)
    })
}

/// the index file's table of each file's session kind
const KINDS: &str = "kinds";

/// the index file's `kinds` table as it is on disk (empty when there is none
/// or the file won't read)
fn kinds_on_disk(convos: &Path) -> Table {
    walked::read_to_string(&index_file(convos))
        .ok()
        .and_then(|text| text.parse::<Table>().ok())
        .and_then(|mut table| match table.remove(KINDS) {
            Some(Value::Table(kinds)) => Some(kinds),
            _ => None,
        })
        .unwrap_or_default()
}

/// the kind of session for a file with none recorded: an editor for a text
/// file (no NUL byte and valid UTF-8 in its first bytes), a viewer for
/// anything else, and for a file that won't read
pub fn default_kind(file: &Path) -> View {
    use std::io::Read;
    let mut head = Vec::new();
    let read = walked::open(file).and_then(|opened| opened.take(8192).read_to_end(&mut head));
    let text = read.is_ok()
        && !head.contains(&0)
        // a cut inside a character at the end of the head is no fault
        && std::str::from_utf8(&head).map_or_else(|err| err.error_len().is_none(), |_| true);
    if text {
        View::Editor
    } else {
        View::Viewer
    }
}

/// run `work` holding an exclusive `flock` on the conversations directory
/// `convos` (released as it ends, by closing the descriptor); one that can't
/// be opened or locked runs `work` unlocked: no such directory yet (`work`
/// then meets the same fault itself), or a file system with no `flock` on a
/// directory (NFS), said once per process
fn locked<T>(convos: &Path, work: impl FnOnce() -> T) -> T {
    use std::cell::Cell;
    use std::os::fd::AsRawFd;
    use std::sync::atomic::AtomicBool;
    thread_local! {
        /// whether this thread holds the lock (a second would wait on it)
        static HOLDING: Cell<bool> = const { Cell::new(false) };
    }
    /// clears `HOLDING` as the work ends, a panic's unwinding too
    struct Held;
    impl Drop for Held {
        fn drop(&mut self) {
            HOLDING.set(false);
        }
    }
    static SAID: AtomicBool = AtomicBool::new(false);
    debug_assert!(
        !HOLDING.get(),
        "files::locked inside itself would wait on its own flock: call the unlocked form"
    );
    // none yet: `work` meets the same fault itself, so nothing is said
    let dir = walked::open(convos).ok().and_then(|dir| {
        let flocked = loop {
            // SAFETY: flock on a descriptor this function owns
            if unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX) } == 0 {
                break Ok(());
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                break Err(err);
            }
        };
        match flocked {
            Ok(()) => Some(dir),
            Err(err) => {
                if !SAID.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        "can't lock {} ({err}): files.toml is written unlocked",
                        convos.display()
                    );
                }
                None
            }
        }
    });
    HOLDING.set(true);
    let held = Held;
    let answer = work();
    drop(held);
    drop(dir);
    answer
}

/// write the index file from `table`
fn write_table(convos: &Path, table: &Table) -> io::Result<()> {
    let text = toml::to_string(table).map_err(io::Error::other)?;
    write_whole(&index_file(convos), &text)
}

/// what the conversation `id` in `convos` is about: a folder when its
/// its meta says nothing or won't read; a package's from its listing (its
/// `agent.json`'s file, from the microspace root)
pub fn about(convos: &Path, id: &str) -> About {
    let path = conversations::path_in(convos, id);
    let about = Meta::read(&path).about;
    if about.is_some() || path.starts_with(convos) {
        return conversations::about_of(about.as_ref());
    }
    let mut about = conversations::known_where(convos, |entry| entry.path == path)
        .into_iter()
        .next()
        .map(|entry| conversations::about_entry(&entry))
        .unwrap_or_default();
    // a package's record of its file is in its meta
    if let About::File { file_id, hash, .. } = &mut about {
        (*file_id, *hash) = recorded(&path);
    }
    about
}

/// the folder of the conversation `id` whose meta the harness writes: its
/// folder in the old store, or a package's `conversation/` (phase 2: a
/// package's meta is written as the old store's is)
fn writable_in(convos: &Path, id: &str) -> io::Result<std::path::PathBuf> {
    Ok(conversations::path_in(convos, id))
}

/// the package and its microspace's root, when `conversation` (as `path_in`
/// gives it) is an agent package's `conversation/` rather than the old
/// store's
fn package_of<'a>(convos: &'a Path, conversation: &Path) -> Option<(PathBuf, &'a Path)> {
    if conversation.starts_with(convos) {
        return None;
    }
    let root = conversations::root_of(convos)?;
    Some((conversation.parent()?.to_path_buf(), root))
}

/// write `about` into the conversation's meta, keeping every other field;
/// refused when there is no such conversation, when its meta exists but
/// won't read (it may be mid-write, and a fresh one would drop its provider
/// pin and name), or when the write fails. A package's is split as
/// fx-microprotocol's `docs/agent-packages.md` keeps it (`package_about`)
pub fn write_about(convos: &Path, id: &str, about: &About) -> io::Result<()> {
    let dir = writable_in(convos, id)?;
    if !walked::is_dir(&dir) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no conversation {id}"),
        ));
    }
    if let Some((package, root)) = package_of(convos, &dir) {
        return package_about(convos, root, &package, about);
    }
    let mut meta = match Meta::load(&dir) {
        Ok(meta) => meta.unwrap_or_default(),
        Err(err) => return Err(io::Error::other(format!("{id}'s meta won't read: {err}"))),
    };
    meta.about = Some(serde_json::to_value(about)?);
    meta.write(&dir)
}

/// a package's `about`: a file agent's file is `agent.json`'s `about` (its
/// name beside the package), and the meta's `file_id` and `file_hash`;
/// `orphaned` and `candidates` are never written (a lost file agent is the
/// listing's `lost`). A file elsewhere than the package's moves the package
/// beside it (`attach_package`); a folder's drops the file's keys
fn package_about(convos: &Path, root: &Path, package: &Path, about: &About) -> io::Result<()> {
    let store = conversations::store_in(convos);
    let conversation = locations::package_conversation(package);
    let About::File {
        path,
        file_id,
        hash,
        ..
    } = about
    else {
        store.update_agent_json(&conversation, |agent| agent.about = None)?;
        return Meta::update(&conversation, |meta| {
            meta.about = None;
            meta.other.remove(KIND_KEY);
            meta.other.remove(FILE_ID_KEY);
            meta.other.remove(FILE_HASH_KEY);
        });
    };
    let file = root.join(path);
    let named = read_agent_json(package).and_then(|agent| agent.about);
    let beside = file.parent() == package.parent()
        && file.file_name().map(|n| n.to_string_lossy().into_owned()) == named;
    let conversation = if beside {
        conversation
    } else {
        locations::package_conversation(&attach_package(convos, root, package, path)?)
    };
    let file_id = file_id.as_ref().and_then(|id| serde_json::to_value(id).ok());
    let hash = hash.as_ref().and_then(|hash| serde_json::to_value(hash).ok());
    Meta::update(&conversation, |meta| {
        meta.about = None;
        for (key, value) in [(FILE_ID_KEY, file_id), (FILE_HASH_KEY, hash)] {
            match value {
                Some(value) => {
                    meta.other.insert(key.into(), value);
                }
                None => {
                    meta.other.remove(key);
                }
            }
        }
    })
}

/// move the package at `package` beside the file `path` (from the microspace
/// root `root`), as that file's agent: renamed `<file>.agent`, its
/// `agent.json`'s `about` the file's name; its stamp, name and conversation
/// kept. Refused when a live session holds it, when the file already has an
/// agent there (a `<file>.agent`), or when no package may live beside the
/// file (a folder the scan skips). The store is scanned again; the new
/// package's folder is the answer
pub fn attach_package(convos: &Path, root: &Path, package: &Path, path: &str) -> io::Result<PathBuf> {
    let store = conversations::store_in(convos);
    let file = root.join(path);
    let (Some(folder), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{path} is not a file")));
    };
    let name = name.to_string_lossy().into_owned();
    if store.is_held(&locations::package_conversation(package)) {
        return Err(io::Error::new(
            io::ErrorKind::ResourceBusy,
            "a live session holds the agent",
        ));
    }
    if let Some(why) = placement::refuse_file_agent(root, &file) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    let to = folder.join(format!("{name}{}", locations::package_suffix()));
    if to != package {
        if walked::kind(&to).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{path} already has an agent"),
            ));
        }
        walked::rename(package, &to)?;
    }
    let mut agent = read_agent_json(&to)
        .ok_or_else(|| io::Error::other(format!("{} has no agent.json", to.display())))?;
    agent.about = Some(name);
    write_agent_json(&to, &agent)?;
    conversations::rescan_in(convos);
    Ok(to)
}

/// why no file agent may live beside `file` (a folder the scan skips, such
/// as `.git/`, a package's or `z_archive/`, or a nested microspace); none
/// when one may
pub fn file_agent_refused(root: &Path, file: &Path) -> Option<String> {
    placement::refuse_file_agent(root, file)
}

/// the stamp of the agent the file `path` (from the root `root`) has,
/// other than `stamp`: a package beside it (`<file>.agent`), or an old
/// store's conversation the index links to it
pub fn file_agent_of(convos: &Path, root: &Path, path: &str, stamp: &str) -> Option<String> {
    let file = root.join(path);
    let beside = file.parent().zip(file.file_name()).map(|(folder, name)| {
        folder.join(format!("{}{}", name.to_string_lossy(), locations::package_suffix()))
    });
    let packaged = beside
        .filter(|package| walked::kind(package).is_ok())
        .map(|package| read_agent_json(&package).map_or_else(String::new, |agent| agent.stamp));
    let indexed = || {
        load_index(convos)
            .files
            .get(path)
            .map(|id| conversations::stamp(id).to_owned())
    };
    packaged.or_else(indexed).filter(|held| held != stamp)
}

/// attach the agent package at `package` to the file `path` (from the
/// root `root`), as fx-microprotocol's `docs/agent-packages.md` has it:
/// renamed `<file>.agent` beside the file (`attach_package`, with its
/// refusals), its meta's `file_id` and `file_hash` the file's, and its
/// `kind` the default view for the file (`default_kind`). An agent that had
/// another file leaves that one with none. The new package's folder is the
/// answer
pub fn attach_agent(convos: &Path, root: &Path, package: &Path, path: &str) -> io::Result<PathBuf> {
    let to = attach_package(convos, root, package, path)?;
    package_about(convos, root, &to, &linked(root, path))?;
    let kind = match default_kind(&root.join(path)) {
        View::Editor => "editor",
        View::Viewer => "viewer",
    };
    Meta::update(&locations::package_conversation(&to), |meta| {
        meta.set_extra(KIND_KEY, kind);
    })?;
    Ok(to)
}

/// detach the file agent's package at `package` from its file: renamed to
/// the first free `untitled` name in its folder (`locations::untitled_name`:
/// no package of that name there, and no other agent of the microspace
/// answering to its address), named for it (`agent.json`'s and the meta's
/// `name`, so the agent answers to it), and its `about`, `kind`, `file_id`
/// and `file_hash` cleared; its stamp and conversation kept. Refused while
/// a live session holds it. The store is scanned again; the new package's
/// folder is the answer
pub fn detach_agent(convos: &Path, root: &Path, package: &Path) -> io::Result<PathBuf> {
    let conversation = locations::package_conversation(package);
    if conversations::store_in(convos).is_held(&conversation) {
        return Err(io::Error::new(
            io::ErrorKind::ResourceBusy,
            "a live session holds the agent",
        ));
    }
    let Some(folder) = package.parent() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a package has a folder"));
    };
    let entries = conversations::rescan_in(convos);
    let taken = |address: &str| {
        entries.iter().any(|entry| {
            entry.path != conversation
                && conversations::answers_to(entry).as_deref() == Some(address)
        })
    };
    let name = locations::untitled_name(folder, taken);
    let to = folder.join(locations::package_name(&name));
    walked::rename(package, &to)?;
    package_about(convos, root, &to, &About::Folder)?;
    let moved = locations::package_conversation(&to);
    conversations::store_in(convos)
        .update_agent_json(&moved, |agent| agent.name = Some(name.clone()))?;
    Meta::update(&moved, |meta| meta.name = Some(name.clone()))?;
    conversations::rescan_in(convos);
    Ok(to)
}

/// the conversation `id` is orphaned: its file is gone, and nothing
/// matched it (its path, identity and hash kept, to show where it was)
pub fn orphan(convos: &Path, id: &str) -> io::Result<()> {
    orphan_with(convos, id, Vec::new())
}

/// as `orphan`, with the paths a search found that look like the file
/// (`candidates`, at most as many as `about` allows)
pub fn orphan_with(convos: &Path, id: &str, mut candidates: Vec<String>) -> io::Result<()> {
    candidates.truncate(microprotocol::file_session::MAX_CANDIDATES);
    match about(convos, id) {
        About::File {
            path,
            file_id,
            hash,
            ..
        } => write_about(
            convos,
            id,
            &About::File {
                path,
                file_id,
                orphaned: true,
                hash,
                candidates,
            },
        ),
        About::Folder => Ok(()),
    }
}

/// a file's `about`, linked to the file at `path` (relative to `dir`, its
/// microspace's root), its identity (with its volume) and its content's hash
/// read now
pub fn linked(dir: &Path, path: &str) -> About {
    let file = dir.join(path);
    About::File {
        path: path.into(),
        file_id: ident::id_of(&file),
        orphaned: false,
        hash: ident::hash_of(&file),
        candidates: Vec::new(),
    }
}

/// the `about` of a linked file conversation made current: its volume and
/// its hash read again from the file at its path. Written only when it
/// changed, and only for a live link whose file is there; whether the
/// conversation is held is the caller's to know. True when it wrote
pub fn refresh(dir: &Path, convos: &Path, id: &str) -> bool {
    let About::File {
        path,
        orphaned: false,
        ..
    } = about(convos, id)
    else {
        return false;
    };
    if !walked::is_file(&dir.join(&path)) {
        return false;
    }
    let mut fresh = linked(dir, &path);
    let old = about(convos, id);
    // the same content with another time on it (a touch) is no change
    if let (
        About::File {
            hash: Some(then), ..
        },
        About::File {
            hash: Some(now), ..
        },
    ) = (&old, &mut fresh)
    {
        if same_content(then, now) {
            now.at.clone_from(&then.at);
        }
    }
    if old == fresh {
        return false;
    }
    match write_about(convos, id, &fresh) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!("can't record {path}'s identity for {id}: {err}");
            false
        }
    }
}

/// whether two hashes are of the same bytes (the time they carry is the
/// file's, which a touch moves without a change)
fn same_content(a: &FileHash, b: &FileHash) -> bool {
    a.algorithm == b.algorithm && a.value == b.value && a.size == b.size
}

/// record the content hash an editor reported on a save (`editor-saved`'s
/// `sha256`, with the file's size) in a live file conversation's `about`;
/// a hash a search can't match on is not recorded. True when it wrote
pub fn record_hash(convos: &Path, id: &str, hash: FileHash) -> bool {
    if !hash.is_usable() {
        return false;
    }
    let About::File {
        path,
        file_id,
        orphaned: false,
        hash: old,
        ..
    } = about(convos, id)
    else {
        return false;
    };
    if old.as_ref().is_some_and(|old| same_content(old, &hash)) {
        return false;
    }
    let about = About::File {
        path,
        file_id,
        orphaned: false,
        hash: Some(hash),
        candidates: Vec::new(),
    };
    write_about(convos, id, &about).is_ok()
}

/// a folder conversation's working directory, in the form (the root as
/// `.`)
pub fn cwd(convos: &Path, id: &str) -> String {
    workdir::or_root(Meta::read(&conversations::path_in(convos, id)).cwd.as_deref())
}

/// the folder a folder conversation's `cwd_id` records, if it has one
pub fn cwd_id(convos: &Path, id: &str) -> Option<CwdId> {
    let meta = Meta::read(&conversations::path_in(convos, id));
    meta.other
        .get(microprotocol::repair::META_KEY)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

/// the folder the harness proposed for a folder conversation whose `cwd` is
/// gone, if any
pub fn cwd_proposal(convos: &Path, id: &str) -> Option<CwdProposal> {
    let meta = Meta::read(&conversations::path_in(convos, id));
    meta.other
        .get(microprotocol::repair::META_PROPOSAL_KEY)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

/// record the folder of a folder conversation (its identity, with the
/// volume, and the names in it) as `cwd_id`, when its `cwd` is a folder
/// below the root; a `cwd_id` the root's conversation has is removed, and a
/// proposal is dropped, since the folder is there. True when it wrote
pub fn record_cwd(dir: &Path, convos: &Path, id: &str) -> bool {
    let Ok(conversation) = writable_in(convos, id) else {
        return false;
    };
    let mut meta = match Meta::load(&conversation) {
        Ok(Some(meta)) => meta,
        _ => return false,
    };
    let cwd = workdir::or_root(meta.cwd.as_deref());
    let record = if cwd == workdir::ROOT {
        None
    } else {
        let folder = dir.join(&cwd);
        if !walked::is_dir(&folder) {
            return false;
        }
        let Some(mut record) = CwdId::of(&folder) else {
            return false;
        };
        if let Some(found) = ident::id_of(&folder) {
            record.dir_id = found;
        }
        Some(record)
    };
    let key = microprotocol::repair::META_KEY;
    let proposal = microprotocol::repair::META_PROPOSAL_KEY;
    let fresh = record.and_then(|record| serde_json::to_value(record).ok());
    if meta.other.get(key) == fresh.as_ref() && !meta.other.contains_key(proposal) {
        return false;
    }
    match fresh {
        Some(value) => {
            meta.other.insert(key.into(), value);
        }
        None => {
            meta.other.remove(key);
        }
    }
    meta.other.remove(proposal);
    meta.write(&conversation).is_ok()
}

/// the folder conversation `id` now has working directory `cwd` (in the
/// form, `.` for the root), the folder recorded as `cwd_id`, and any
/// proposal dropped. Refused when its meta won't read
pub fn move_cwd(dir: &Path, convos: &Path, id: &str, cwd: &str) -> io::Result<()> {
    let conversation = writable_in(convos, id)?;
    let mut meta = match Meta::load(&conversation) {
        Ok(meta) => meta.unwrap_or_default(),
        Err(err) => return Err(io::Error::other(format!("{id}'s meta won't read: {err}"))),
    };
    meta.cwd = (cwd != workdir::ROOT).then(|| cwd.to_owned());
    meta.other.remove(microprotocol::repair::META_PROPOSAL_KEY);
    meta.other.remove(microprotocol::repair::META_KEY);
    meta.write(&conversation)?;
    record_cwd(dir, convos, id);
    Ok(())
}

/// propose `path` (relative to the root) for the folder conversation `id`
/// whose `cwd` is gone: `cwd_proposal` is written, and nothing else changes
pub fn propose_cwd(convos: &Path, id: &str, path: &str) -> io::Result<()> {
    let conversation = writable_in(convos, id)?;
    let mut meta = match Meta::load(&conversation) {
        Ok(meta) => meta.unwrap_or_default(),
        Err(err) => return Err(io::Error::other(format!("{id}'s meta won't read: {err}"))),
    };
    let proposal = CwdProposal {
        path: path.into(),
        at: LocalTime::at(std::time::SystemTime::now()).iso_seconds(),
    };
    meta.other.insert(
        microprotocol::repair::META_PROPOSAL_KEY.into(),
        serde_json::to_value(proposal)?,
    );
    meta.write(&conversation)
}

/// add one line, in the harness's voice, to the conversation's transcript
/// (a `notice` entry: it is not in the model's context); the conversation
/// must not be held by a session, which owns its transcript. An error when
/// the transcript won't load or write: the caller carries on without it
pub fn note(convos: &Path, id: &str, text: &str) -> io::Result<()> {
    let conversation = conversations::path_in(convos, id);
    let mut loaded =
        segment::load(&conversation).map_err(|err| io::Error::other(err.to_string()))?;
    if loaded.torn_notice().is_some() {
        loaded.repair()?;
    }
    let mut writer = segment::Writer::resume(&loaded)?;
    let entry = Entry::now(&Body::Notice {
        text: text.into(),
        voice: "harness".into(),
        net: None,
    });
    writer.append(&entry)?;
    writer.sync()
}

/// the file under `dir` (a microspace's root) whose identity is `id`:
/// never through a symlink (each folder walked), never into a dot-folder or
/// one `exclude` names; none past `SEARCH_LIMIT` entries
pub fn search(dir: &Path, id: &FileId, exclude: &[CString]) -> Option<PathBuf> {
    // on the volume it names, the identity is the inode: the device number
    // is a hint, and changes when the volume is mounted again
    let on_volume = id.volume.is_some() && ident::volume_of(dir) == id.volume;
    if id.volume.is_some() && !on_volume {
        return None;
    }
    let mut folders = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        let Ok(opened) = walked::dir(&folder) else {
            continue;
        };
        let Ok(entries) = opened.entries() else {
            continue;
        };
        for (name, kind) in entries {
            seen += 1;
            if seen > SEARCH_LIMIT {
                return None;
            }
            match kind {
                walked::Kind::Dir => {
                    let shown = name.to_string_lossy();
                    if !shown.starts_with('.') && !microspaces::excluded(&shown, exclude) {
                        folders.push(folder.join(&name));
                    }
                }
                walked::Kind::File => {
                    let found = opened
                        .open_file(&name)
                        .and_then(|file| file.metadata())
                        .is_ok_and(|meta| {
                            meta.ino() == id.inode && (on_volume || meta.dev() == id.device)
                        });
                    if found {
                        return Some(folder.join(&name));
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// write `text` to `file` whole, never through a link an agent planted:
/// staged beside it under a name nobody can predict, opened
/// `O_CREAT|O_EXCL|O_NOFOLLOW` in a handle on the folder (itself walked, no
/// link followed), then `renameat` in that handle, which replaces a link at
/// `file` rather than following it
fn write_whole(file: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    let (Some(parent), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a file's path",
        ));
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let dir = walked::folder_fd(parent)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut attempts = 0;
    let (stage, staged) = loop {
        let stage = stage_name(name);
        match rfs::openat(&dir, &stage, flags, Perms::from_raw_mode(0o644)) {
            Ok(fd) => break (stage, fd),
            Err(rustix::io::Errno::EXIST) if attempts < 8 => attempts += 1,
            Err(err) => return Err(err.into()),
        }
    };
    let written = (|| -> io::Result<()> {
        fs::File::from(staged).write_all(text.as_bytes())?;
        rfs::renameat(&dir, &stage, &dir, name)?;
        Ok(())
    })();
    match written {
        Ok(()) => sweep_stale_temps(parent, name),
        Err(_) => {
            let _ = rfs::unlinkat(&dir, &stage, AtFlags::empty());
        }
    }
    written
}

/// a stage's name for `name`: hidden, with 64 bits nobody can predict
fn stage_name(name: &OsStr) -> OsString {
    let mut stage = OsString::from(".");
    stage.push(name);
    stage.push(format!(".{:016x}.tmp", unpredictable()));
    stage
}

/// 64 random bits, for a stage's name
fn unpredictable() -> u64 {
    #[cfg(target_vendor = "apple")]
    {
        // SAFETY: arc4random takes no arguments and cannot fail
        unsafe { (u64::from(libc::arc4random()) << 32) | u64::from(libc::arc4random()) }
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        use std::hash::{BuildHasher, RandomState};
        RandomState::new().hash_one(std::time::SystemTime::now())
    }
}

/// how long a temp file of `write_whole` may sit before it counts as left by
/// a crash (a live writer's lasts moments)
const STALE_TEMP: Duration = Duration::from_secs(60);

/// remove the stages of `write_whole` for `name` in `parent` (`dir`, its
/// handle) that a crash left behind: `.<name>.<random>.tmp`, and an older
/// harness's `<name>.<pid>-<n>.tmp`; the folder walked, each removed in its
/// handle, never followed
fn sweep_stale_temps(parent: &Path, name: &OsStr) {
    let name = name.to_string_lossy();
    let prefixes = [format!(".{name}."), format!("{name}.")];
    let Ok(dir) = walked::dir(parent) else {
        return;
    };
    let Ok(entries) = dir.entries() else {
        return;
    };
    for (entry_name, kind) in entries {
        let shown = entry_name.to_string_lossy();
        let ours = prefixes.iter().any(|prefix| shown.starts_with(prefix));
        if !(ours && shown.ends_with(".tmp") && kind == walked::Kind::File) {
            continue;
        }
        let stale = dir
            .open_file(&entry_name)
            .and_then(|file| file.metadata())
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > STALE_TEMP);
        if stale {
            let _ = dir.remove_entry(&entry_name);
        }
    }
}

#[cfg(test)]
mod tests;
