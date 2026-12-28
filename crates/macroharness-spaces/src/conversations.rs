//! A microspace's agents (their conversations), kept in its agent store
//! (`agents/`, else the old name `convos/`), as MICA leaves them on disk, read through
//! fx-microharness's conversation store (`microharness-convos`): the one
//! reader and writer of the conversation directories, their meta and their
//! lock; only the two path builders here name where they are. A plain
//! folder's (MICA `--anonymous`) are the same, in its anonymous state dir
//! (`anonymous_directory`). Mail routes by them: which exist, which is
//! newest, and which a MICA outside this harness holds.
//!
//! - **Identity** is the stamp (`2026-11-07-213458+1100`): a rename keeps it,
//!   so names match on their stamps
//! - **Newest** is the store's: `last-active`, else the stamp
//! - **Held** is the store's: a flock probe, so a MICA's lock counts
//!   whether the MICA is ours or not (a conversation of this harness's own
//!   is told apart by its session)
//!
//! - **Packages** (fx-microprotocol `docs/agent-packages.md`, phase 1): a
//!   microspace's store also holds the `<slug>.agent/` packages a scan of
//!   the microspace finds (`store_in` gives it the root); a package's `id` is
//!   its path from the root and its folder is its `conversation/`, so a
//!   conversation is found by `path_in`, never by joining its `id` to the
//!   store. One store per agent store, shared by the process (`store_in`),
//!   keeps the last scan (mitp's spec): the first listing (the
//!   microspace's open) and a `rescan` scan (`rescan_in`); every other
//!   listing (`list_in`) is the last scan's agents with their meta read and
//!   locks probed afresh (a scan again only when the old store's folders
//!   changed or a package's folder is gone), and the lookups (`known_where`,
//!   `path_in`, an address, a summary's fields) use it, scanning again only
//!   on a miss
//!
//! - **Migration** (phase 2): `migrate_in` moves a microspace's old store
//!   into packages through the store's `migrate`, before any agent there is
//!   resumed; a package that could not go where it was asked (a skipped
//!   folder, a nested microspace) keeps its note (`placed_in`), shown as a
//!   notice like phase 1's
//!
//! What this module adds to the store is only the places a window's
//! conversations live, and the wire's view of them.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use microharness_convos::meta::RESUME_NOTE_KEY;
use microharness_convos::packages::Package;
use microharness_convos::store::{Migrated, Migration};
use microharness_convos::{lock, names, store, Entry, Meta, Store};
use microprotocol_util::locations;
use serde_json::Value;

use macroharness_wire::walked;
use macroharness_wire::wire::{ConversationAbout, ConversationInfo, SessionId};
use microprotocol::file_session::About;

use crate::starts::{pins, StartsIn};

/// the stamp of a conversation's name (the name itself when it has none)
pub fn stamp(id: &str) -> &str {
    names::stamp_of(Path::new(id)).map_or(id, |stamp| &id[..stamp.len()])
}

/// an id is a package's (its path from the microspace root, `….agent`), not
/// an old agent folder's name (a slug never holds a dot); a debug build's
/// tests use the test suffix (`locations::package_suffix`)
pub fn is_package(id: &str) -> bool {
    id.ends_with(&locations::package_suffix())
}

/// the stamp of the conversation `id` names in `convos`: an old agent's
/// from its name (`stamp`), a package's from its files (its id holds none)
pub fn stamp_in(convos: &Path, id: &str) -> String {
    if !is_package(id) {
        return stamp(id).to_owned();
    }
    known_where(convos, |entry| entry.id == id)
        .into_iter()
        .next()
        .map_or_else(|| id.to_owned(), |entry| entry.stamp)
}

/// an agent's display name, never empty (mitp 7.0.0; st-maha-1): its name,
/// else a file agent's file (from the microspace root), else its package's
/// folder name without its `.agent`, else its short name
pub fn display_name(found: &Entry) -> String {
    if let Some(name) = found.name.clone().filter(|name| !name.is_empty()) {
        return name;
    }
    if let microprotocol::file_session::About::File { path, .. } = about_entry(found) {
        return path;
    }
    found
        .package
        .as_deref()
        .map(package_name)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| found.short.clone())
}

/// a package's folder name, its suffix dropped: `ms/tabs.agent` is `tabs`
pub fn package_name(package: &str) -> String {
    let folder = package.rsplit('/').find(|part| !part.is_empty()).unwrap_or(package);
    let suffix = locations::package_suffix();
    folder.strip_suffix(suffix.as_str()).unwrap_or(folder).to_owned()
}

/// the entry of the agent whose stamp is `stamp` in the store at `convos`:
/// the one a copy is not, else any
pub fn entry_by_stamp(convos: &Path, stamp: &str) -> Option<Entry> {
    if stamp.is_empty() {
        return None;
    }
    known_where(convos, |entry| entry.stamp == stamp)
        .into_iter()
        .min_by_key(|entry| entry.copy)
}

/// the package of the agent whose stamp is `stamp` in the microspace at
/// `microspace`: its path from the root (`docs/engineer.agent`), the one a
/// copy is not (else the held one); none for an agent of the old store
pub fn package_of(microspace: &Path, stamp: &str) -> Option<String> {
    if stamp.is_empty() {
        return None;
    }
    let found = known_where(&directory(microspace), |entry| {
        entry.stamp == stamp && entry.package.as_deref().is_some_and(|p| !p.is_empty())
    });
    let pick = found
        .iter()
        .find(|entry| !entry.copy)
        .or_else(|| found.iter().find(|entry| entry.held))?;
    pick.package.clone()
}

/// whether the package `id` is a copy: it shares its stamp with another
/// package or an old agent (since mitp 7.0.0 two packages of one stamp are
/// both copies), and has no session, lock or name
pub fn is_copy(convos: &Path, id: &str) -> bool {
    is_package(id)
        && known_where(convos, |entry| entry.id == id)
            .iter()
            .any(|entry| entry.copy)
}

/// two names of the same conversation: the same stamp
pub fn same(a: &str, b: &str) -> bool {
    stamp(a) == stamp(b)
}

/// the directory's name from what MICA announces (`conversation-changed`'s
/// `stamp` and `id`, the short ID: the slug, the stamp's time, or the stamp)
pub fn name(stamp: &str, short: &str) -> String {
    let unnamed =
        short.is_empty() || short == stamp || short == names::conversation_time(Path::new(stamp));
    if unnamed {
        stamp.into()
    } else {
        format!("{stamp}-{short}")
    }
}

/// the agent store of a microspace: `.microspace/agents/` when it is a
/// directory, else `.microspace/convos/` (the agents rename: mitp's
/// `agent_store_in` is the one lookup, so a store in either layout reads the
/// same; nothing here writes the new name or moves the old)
pub fn directory(microspace: &Path) -> PathBuf {
    locations::agent_store_in(&microspace.join(locations::DEFAULT_DOTDIR))
}

/// the store of a microspace, with the microspace's `tmp/` as its tmp root
/// and its packages (the store's `for_microspace`, but at `directory`)
pub fn store(microspace: &Path) -> Store {
    Store::new(directory(microspace))
        .with_tmp(microspace.join(locations::TMP_DIR))
        .with_root(microspace)
}

/// the microspace an agent store belongs to: the folder holding the
/// `.microspace/` it is in; none for a plain folder's (anonymous) store
pub fn root_of(convos: &Path) -> Option<&Path> {
    let dot = convos.parent()?;
    (dot.file_name()? == locations::DEFAULT_DOTDIR).then(|| dot.parent())?
}

/// the packages each scan found, by store (065150): `list_in` reads them here, never
/// from the store, whose lock the rescanner holds for the whole of a scan, so the hub's
/// thread waited on it (a sample of the hub showed that wait as most of `reap`)
static KEPT_PACKAGES: Mutex<Option<HashMap<PathBuf, Arc<Vec<Package>>>>> = Mutex::new(None);

/// the packages of the last scan of `convos`, when it has had one
fn kept_packages(convos: &Path) -> Option<Arc<Vec<Package>>> {
    KEPT_PACKAGES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|map| map.get(convos).cloned())
}

/// the stores the rescanner is scanning now (it holds each one's lock meanwhile)
static SCANNING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn scanning(convos: &Path) -> bool {
    SCANNING.lock().unwrap_or_else(PoisonError::into_inner).contains(convos)
}

/// the packages of `convos`: the store's own (so a scan by anyone, `Store::rescan` or a
/// lookup that misses, shows at once), except while the rescanner is scanning, when the
/// copy kept from the last scan stands, so the hub's thread never waits on the store's
/// lock (065150). Each read of the store refreshes the kept copy
pub fn scanned_packages(convos: &Path) -> Arc<Vec<Package>> {
    if scanning(convos) {
        if let Some(kept) = kept_packages(convos) {
            return kept;
        }
    }
    let packages = Arc::new(store_in(convos).packages(false));
    set_packages(convos, packages.clone());
    packages
}

/// keeps the packages a scan of `store` just found (its lock is free again, and the
/// store's own cache holds them)
fn keep_packages(store: &Store) -> Arc<Vec<Package>> {
    Arc::new(store.packages(false))
}

/// the packages `list_in` reads for `convos` from now on
fn set_packages(convos: &Path, packages: Arc<Vec<Package>>) {
    KEPT_PACKAGES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(convos.to_path_buf(), packages);
}

/// each agent store's one `Store` (its scan of the packages shared by every
/// clone), and the last listing made of it
static STORES: Mutex<Option<HashMap<PathBuf, Slot>>> = Mutex::new(None);

/// an agent store's `Store`, its last listing, how many scans it has had
/// (so a listing built from an older scan never replaces a newer one), and
/// when the last scan ended (214230)
type Slot = (Store, Option<Vec<Entry>>, u64, Option<Instant>);

/// run `with` on the shared slot of the store at `convos`, made on first use
fn shared<T>(convos: &Path, with: impl FnOnce(&mut Slot) -> T) -> T {
    claim(convos);
    let mut stores = STORES.lock().unwrap_or_else(PoisonError::into_inner);
    let slot = stores
        .get_or_insert_with(HashMap::new)
        .entry(convos.to_path_buf())
        .or_insert_with(|| {
            let store = Store::new(convos);
            let store = match root_of(convos) {
                Some(root) => store.with_root(root),
                None => store,
            };
            (store, None, 0, None)
        });
    with(slot)
}

/// the store at `convos`, with the packages of its microspace when it is a
/// microspace's (`root_of`): the process's one store for it, so its scan of
/// the packages is kept (`resolve` and `packages(false)` use it, and
/// `resolve` scans again on a miss)
pub fn store_in(convos: &Path) -> Store {
    shared(convos, |(store, _, _, _)| store.clone())
}

/// the folder of the conversation `id` names in the store at `convos`: its
/// folder in the old store, else what the store resolves it to (a package's
/// `conversation/`); the old store's path when nothing answers
pub fn path_in(convos: &Path, id: &str) -> PathBuf {
    let old = convos.join(id);
    if walked::is_dir(&old) || id.is_empty() {
        return old;
    }
    store_in(convos).resolve(id).unwrap_or(old)
}

/// the agent store of a plain folder (at its canonical path), as MICA
/// `--anonymous` keeps it: `<state>/anonymous/<slug>/agents/`, else `convos/`
/// (`directory`'s rule), the slug fx-microprotocol's (`anonymous_slug`),
/// `state` MICA's state dir (`microprotocol_util::locations::state_dir()`,
/// unless a test gives its own)
pub fn anonymous_directory(state: &Path, folder: &str) -> PathBuf {
    locations::agent_store_in(
        &state
            .join("anonymous")
            .join(locations::anonymous_slug(folder)),
    )
}

/// every conversation of the microspace but the archived, newest first
pub fn list(microspace: &Path) -> Vec<Entry> {
    list_in(&directory(microspace))
}

/// the files' conversations that can be started (no orphans), newest first,
/// each with the file it is about (relative to the microspace): the ones
/// mail can reach besides a folder's
pub fn files_list(microspace: &Path) -> Vec<(Entry, String)> {
    list(microspace)
        .into_iter()
        .filter(|found| !found.lost && !found.copy)
        .filter_map(|found| {
            let path = about_entry(&found).live_file()?.to_owned();
            Some((found, path))
        })
        .collect()
}

/// a lookup that acts on its answer (`known_fresh`) scans again on a miss, but
/// not when the last scan is younger than this, so a burst of misses costs one
/// scan (214230)
pub const MISS_RESCAN_GAP: Duration = Duration::from_secs(2);

/// whether the store at `convos` was scanned within `MISS_RESCAN_GAP`
fn scanned_lately(convos: &Path) -> bool {
    shared(convos, |(_, _, _, at)| {
        at.is_some_and(|at| at.elapsed() < MISS_RESCAN_GAP)
    })
}

/// the rescanner's wake-up: set by a lookup that found a package's folder
/// gone, so the next scan comes soon (214230)
static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// the rescanners alive (their ids), and the rescanner that owns each store:
/// the one running on the thread that first used the store (the hub's), so a
/// store no rescanner renews is scanned on a miss, as before 214230
static OWNERS: Mutex<(Vec<u64>, Option<HashMap<PathBuf, u64>>)> = Mutex::new((Vec::new(), None));

thread_local! {
    /// the id of the rescanner started on this thread, or 0
    static MINE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// whether a running rescanner renews the kept scan of the store at `convos`
pub fn watched(convos: &Path) -> bool {
    let owners = OWNERS.lock().unwrap_or_else(PoisonError::into_inner);
    owners
        .1
        .as_ref()
        .and_then(|map| map.get(convos))
        .is_some_and(|id| owners.0.contains(id))
}

/// a store first used on a thread with a rescanner belongs to it
fn claim(convos: &Path) {
    let id = MINE.with(std::cell::Cell::get);
    if id != 0 {
        OWNERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1
            .get_or_insert_with(HashMap::new)
            .entry(convos.to_path_buf())
            .or_insert(id);
    }
}

/// the start path calls this once an agent is made, so the worker scans at
/// once and the new agent's starter and address show within about a second
/// (214230); not on every miss: an archived agent never matches, so the
/// worker would never rest
pub fn wake_rescanner() {
    *WAKE.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    WAKE.1.notify_all();
}

/// start a thread that scans again each `every` (and when a lookup wakes it)
/// every kept agent store first used on this thread, swapping each scan in
/// under one short lock, so no lookup of those stores scans on the caller's
/// thread (214230); it catches another harness's changes. None when `every`
/// is zero. The thread ends when the returned guard is dropped (the hub's
/// end), and until then those stores' lookups never scan on a miss
#[must_use = "the rescanner ends when the guard is dropped"]
pub fn start_rescanner(every: Duration) -> Rescanner {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    if every.is_zero() {
        return Rescanner(0);
    }
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    OWNERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .0
        .push(id);
    MINE.with(|mine| mine.set(id));
    let spawned = std::thread::Builder::new()
        .name("conversations-rescan".into())
        .spawn(move || {
            loop {
                {
                    let woken = WAKE.0.lock().unwrap_or_else(PoisonError::into_inner);
                    let (mut woken, _) = WAKE
                        .1
                        .wait_timeout_while(woken, every, |woken| !*woken)
                        .unwrap_or_else(PoisonError::into_inner);
                    *woken = false;
                }
                if !OWNERS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
                    .contains(&id)
                {
                    break;
                }
                rescan_kept(id);
            }
        });
    if spawned.is_err() {
        stop(id);
        return Rescanner(0);
    }
    Rescanner(id)
}

/// forget a rescanner and the stores it owned
fn stop(id: u64) {
    let mut owners = OWNERS.lock().unwrap_or_else(PoisonError::into_inner);
    owners.0.retain(|alive| *alive != id);
    if let Some(map) = owners.1.as_mut() {
        map.retain(|_, owner| *owner != id);
    }
}

/// the running rescanner's guard: dropping it ends the thread
pub struct Rescanner(u64);

impl Drop for Rescanner {
    fn drop(&mut self) {
        if self.0 != 0 {
            // lookups scan on a miss again at once
            stop(self.0);
            MINE.with(|mine| {
                if mine.get() == self.0 {
                    mine.set(0);
                }
            });
            wake_rescanner();
        }
    }
}

/// scan again every store this process keeps one for, off the hub's thread;
/// each scan replaces the kept one only when no other scan came meanwhile
fn rescan_kept(id: u64) {
    let stores: Vec<PathBuf> = OWNERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .1
        .as_ref()
        .map(|map| {
            map.iter()
                .filter(|(_, owner)| **owner == id)
                .map(|(path, _)| path.clone())
                .collect()
        })
        .unwrap_or_default();
    for convos in stores {
        let (store, scan) = shared(&convos, |(store, _, scans, _)| (store.clone(), *scans));
        SCANNING.lock().unwrap_or_else(PoisonError::into_inner).insert(convos.clone());
        let entries = store.list(true);
        let packages = keep_packages(&store);
        SCANNING.lock().unwrap_or_else(PoisonError::into_inner).remove(&convos);
        let replaced = shared(&convos, |(_, kept, scans, at)| {
            let replaces = *scans == scan;
            if replaces {
                *kept = Some(entries);
                *scans += 1;
                *at = Some(Instant::now());
            }
            replaces
        });
        if replaced {
            set_packages(&convos, packages);
        }
    }
}

/// how many scans callers made of each store (`rescan_in`), not the
/// rescanner's: a test's way to see that a path makes none (214230)
static CALLER_SCANS: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// the scans callers have made of the store at `convos` (`rescan_in`)
pub fn caller_scans(convos: &Path) -> u64 {
    CALLER_SCANS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(convos)
        .copied()
        .unwrap_or(0)
}

/// every conversation in a conversations directory, newest first, scanned
/// afresh for packages (the store's `list`): kept for `list_in` and the
/// lookups (`known_where`)
pub fn rescan_in(convos: &Path) -> Vec<Entry> {
    *CALLER_SCANS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(convos.to_path_buf())
        .or_insert(0) += 1;
    let store = store_in(convos);
    let entries = store.list(true);
    set_packages(convos, keep_packages(&store));
    shared(convos, |(_, kept, scans, at)| {
        *kept = Some(entries.clone());
        *scans += 1;
        *at = Some(Instant::now());
    });
    entries
}

/// every conversation in a conversations directory, newest first, from the
/// last scan: each one's meta read and lock probed afresh, as the store's
/// `list` does, but no scan for packages; `rescan_in` when there is no scan
/// yet, the old store's folders changed (a new, renamed or archived agent),
/// or a package's folder is gone. A file agent's `lost` is checked afresh
pub fn list_in(convos: &Path) -> Vec<Entry> {
    let (Some(kept), scan) = shared(convos, |(_, kept, scans, _)| (kept.clone(), *scans)) else {
        return rescan_in(convos);
    };
    let old: BTreeSet<PathBuf> = Store::new(convos).old_paths().into_iter().collect();
    let kept_old: BTreeSet<PathBuf> = kept
        .iter()
        .filter(|entry| entry.package.is_none())
        .map(|entry| entry.path.clone())
        .collect();
    if old != kept_old
        || kept
            .iter()
            .any(|entry| entry.package.is_some() && !folder_present(entry))
    {
        return rescan_in(convos);
    }
    let store = store_in(convos);
    let packages = scanned_packages(convos);
    let mut entries: Vec<Entry> = kept
        .into_iter()
        .map(|mut entry| {
            let meta = Meta::read(&entry.path);
            let package = entry
                .package
                .as_ref()
                .and_then(|id| packages.iter().find(|p| &p.id == id));
            let timed = |time: Option<String>| time.filter(|t| store::iso_epoch(t).is_some());
            entry.held = store.is_held(&entry.path);
            entry.holder = entry.held.then(|| lock::holder_summary(&entry.path));
            entry.starred = meta.starred();
            entry.name = package
                .and_then(|p| p.agent.name.clone())
                .or_else(|| meta.name.clone());
            entry.about = meta.about.clone().or_else(|| {
                package
                    .and_then(|p| p.agent.about.clone())
                    .map(Value::String)
            });
            entry.last_active = timed(meta.last_active.clone())
                .or_else(|| names::stamp_iso(&entry.stamp))
                .unwrap_or_default();
            entry.last_human = timed(meta.last_human.clone());
            if let Some(package) = package {
                entry.lost =
                    locations::package_is_lost(&package.path, package.agent.about.as_deref());
            }
            entry
        })
        .collect();
    // the store's order: the later active first, then the later stamp, then the id
    entries.sort_by_cached_key(|entry| {
        let stamped = microprotocol_util::clock::parse_stamp(&entry.stamp).unwrap_or(i64::MIN);
        let active = store::iso_epoch(&entry.last_active).unwrap_or(stamped);
        std::cmp::Reverse((active, stamped, entry.id.clone()))
    });
    // kept only while no scan has come since the one it started from
    shared(convos, |(_, kept, scans, _)| {
        if *scans == scan {
            *kept = Some(entries.clone());
        }
    });
    entries
}

/// the conversations of the last listing of `convos` that `wanted` picks,
/// in its order; a fresh scan (`rescan_in`) only when there is none yet. A
/// miss is answered from the kept scan, never by a scan on the caller's
/// thread (214230); an entry whose folder is gone (moved or deleted since)
/// drops out of the answer and wakes the rescanner (`start_rescanner`). For
/// lookups by what a scan doesn't change (an id, a stamp, a name, a
/// package): its `held` and times may be stale, and an agent started since
/// the last scan is missing until the next (`known_fresh` is for a caller
/// that acts on a miss)
pub fn known_where(convos: &Path, wanted: impl Fn(&Entry) -> bool) -> Vec<Entry> {
    let found = kept_where(convos, &wanted);
    // with no rescanner running (`relist` zero) nothing renews the kept
    // scan, so a miss scans again, as before 214230
    if found.is_empty() && !watched(convos) {
        return rescan_in(convos)
            .into_iter()
            .filter(|entry| wanted(entry))
            .collect();
    }
    found
}

/// `known_where`'s answer from the kept scan alone
fn kept_where(convos: &Path, wanted: impl Fn(&Entry) -> bool) -> Vec<Entry> {
    let kept = shared(convos, |(_, kept, _, _)| {
        kept.as_ref().map(|entries| {
            entries
                .iter()
                .filter(|entry| wanted(entry))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let Some(found) = kept else {
        return rescan_in(convos)
            .into_iter()
            .filter(|entry| wanted(entry))
            .collect();
    };
    let before = found.len();
    let found: Vec<Entry> = found
        .into_iter()
        .filter(folder_present)
        .collect();
    if found.len() != before {
        wake_rescanner();
    }
    found
}

/// `known_where` for a caller that acts on a miss (a stamp it has just been
/// told of, a reminder's mark): on a miss it scans again, unless the last scan
/// is under `MISS_RESCAN_GAP` old, so a burst of misses costs one scan and a
/// mark is never lost for longer than that
pub fn known_fresh(convos: &Path, wanted: impl Fn(&Entry) -> bool) -> Vec<Entry> {
    let found = kept_where(convos, &wanted);
    if !found.is_empty() || (watched(convos) && scanned_lately(convos)) {
        return found;
    }
    rescan_in(convos)
        .into_iter()
        .filter(|entry| wanted(entry))
        .collect()
}

/// the notes of the packages a migration by this process placed elsewhere
/// than asked: agent store, then stamp, to the note and the package's place,
/// or none once it was moved on purpose (kept while the process runs: the
/// migration report)
static PLACED: Mutex<Option<HashMap<PathBuf, HashMap<String, Placed>>>> = Mutex::new(None);

/// a placed package's note and its place, or none once moved on purpose
type Placed = Option<(String, PathBuf)>;

/// a package's folder, from its folder or its `conversation/`
fn package_dir(path: &Path) -> &Path {
    names::package_of(path).unwrap_or(path)
}

/// whether the entry's own folder is there: a package's, not its `conversation/` (a package
/// that never had one is no reason to scan again, 134333: it made every `list_in` a rescan)
fn folder_present(entry: &Entry) -> bool {
    walked::is_dir(package_dir(&entry.path))
}

/// move the old store at `convos` into packages, when it is a microspace's
/// and holds any agent to move (the store's `needs_migration`); `release`
/// names the release in the old store's `MOVED` note, and `on_moved` is told
/// each agent as it moves (its audit entry). Each fallback placement's note
/// is kept (`placed_in`), and the listing scanned afresh. None when there was
/// nothing to move
pub fn migrate_in(
    convos: &Path,
    release: &str,
    on_moved: impl FnMut(&Migrated),
) -> Option<Migration> {
    let store = store_in(convos);
    if root_of(convos).is_none() || !store.needs_migration() {
        return None;
    }
    let done = store.migrate(release, on_moved);
    let notes: Vec<(String, Option<(String, PathBuf)>)> = done
        .moved
        .iter()
        .filter_map(|moved| {
            let place = package_dir(&moved.to).to_path_buf();
            Some((moved.stamp.clone(), Some((moved.note.clone()?, place))))
        })
        .collect();
    if !notes.is_empty() {
        let mut placed = PLACED.lock().unwrap_or_else(PoisonError::into_inner);
        placed
            .get_or_insert_with(HashMap::new)
            .entry(convos.to_path_buf())
            .or_default()
            .extend(notes);
    }
    rescan_in(convos);
    Some(done)
}

/// the note of an agent of `convos` whose package went elsewhere than asked
/// (a migration's fallback placement), as mitp's agent-packages.md has it:
/// it stays while the fallback is the agent's place (a resume leaves it),
/// and goes when the package is moved on purpose (a relink, or a move by
/// hand a rescan sees: it is no longer where the migration put it). This
/// process's migration report, else the note the package's meta keeps for
/// its next resume (after a restart, when there is no report)
pub fn placed_in(convos: &Path, entry: &Entry) -> Option<String> {
    entry.package.as_ref()?;
    let mut placed = PLACED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(notes) = placed.as_mut().and_then(|placed| placed.get_mut(convos)) {
        if let Some(kept) = notes.get_mut(&entry.stamp) {
            match kept {
                Some((note, place)) if package_dir(&entry.path) == place => {
                    return Some(note.clone());
                }
                // moved on purpose: the fallback is no longer its place, and
                // the meta's note (which moved with it) is stale too
                _ => {
                    *kept = None;
                    return None;
                }
            }
        }
    }
    Meta::read(&entry.path)
        .extra(RESUME_NOTE_KEY)
        .filter(|note| !note.is_empty())
        .map(str::to_string)
}

/// `placed_in`, of the agent `stamp` names (never a copy)
pub fn placed_of(convos: &Path, stamp: &str) -> Option<String> {
    let entry = known_where(convos, |entry| entry.stamp == stamp && !entry.copy)
        .into_iter()
        .next()?;
    placed_in(convos, &entry)
}

/// a listing's counts, as `rescanned` gives them: the agents (unarchived),
/// and how many carry a notice (lost, copy, name clash, placed elsewhere)
pub fn counts(convos: &Path, entries: &[Entry]) -> (u32, u32) {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let notices = entries
        .iter()
        .filter(|entry| {
            entry.lost || entry.copy || entry.clash || placed_in(convos, entry).is_some()
        })
        .count();
    (count(entries.len()), count(notices))
}

/// what a conversation is about, from its meta's `about`: a folder when it
/// says nothing or won't read; a bare path is a package's file agent's (its
/// `agent.json`'s `about`, as the store's listing gives it)
pub fn about_of(about: Option<&Value>) -> microprotocol::file_session::About {
    match about {
        Some(Value::String(path)) if !path.is_empty() => microprotocol::file_session::About::File {
            path: path.clone(),
            file_id: None,
            orphaned: false,
            hash: None,
            candidates: Vec::new(),
        },
        _ => about
            .and_then(|about| serde_json::from_value(about.clone()).ok())
            .unwrap_or_default(),
    }
}

/// what a listed agent is about (`about_of`), a package's file given from
/// the microspace root (its `agent.json` names the file beside the package),
/// and orphaned when the agent is lost
pub fn about_entry(entry: &Entry) -> microprotocol::file_session::About {
    let mut about = about_of(entry.about.as_ref());
    if let (Some(package), Some(Value::String(_))) = (&entry.package, &entry.about) {
        if let microprotocol::file_session::About::File { path, orphaned, .. } = &mut about {
            // a lost file agent's file is gone
            *orphaned = entry.lost;
            if let Some(folder) = Path::new(package)
                .parent()
                .filter(|f| !f.as_os_str().is_empty())
            {
                *path = folder.join(&*path).to_string_lossy().into_owned();
            }
        }
    }
    about
}

/// the conversations in `convos` (a microspace's, or a plain folder's) as
/// `conversations` lists them, newest first: `running` names this
/// harness's session for a conversation (by its stamp), `ending` says one
/// of its agents is still exiting on it (stopped, the lock not yet let
/// go), and only a lock held with neither is `active_elsewhere`
pub fn infos(
    convos: &Path,
    location: &str,
    running: impl Fn(&str) -> Option<SessionId>,
    ending: impl Fn(&str) -> bool,
) -> Vec<ConversationInfo> {
    infos_of(
        convos,
        list_in(convos),
        location,
        running,
        ending,
        &StartsIn::none(),
    )
}

/// `infos`, of a listing already made (`list_in`) of `convos`
pub fn infos_of(
    convos: &Path,
    entries: Vec<Entry>,
    location: &str,
    running: impl Fn(&str) -> Option<SessionId>,
    ending: impl Fn(&str) -> bool,
    starts: &StartsIn,
) -> Vec<ConversationInfo> {
    entries
        .into_iter()
        .map(|found| {
            // a copy shares its stamp with another, never a session or lock
            let session = if found.copy {
                None
            } else {
                running(&found.stamp)
            };
            // a package's file is its name beside it, a plain string; the
            // old store's is its object (084222)
            let about = match (&found.package, &found.about) {
                (Some(_), Some(Value::String(name))) => Some(ConversationAbout::Package(name.clone())),
                (Some(_), _) => None,
                (None, _) => Some(about_entry(&found))
                    .filter(|about| *about != microprotocol::file_session::About::Folder)
                    .map(ConversationAbout::Old),
            };
            let placed = placed_in(convos, &found);
            // what it will start with, while no session has it: never an
            // old store's orphan's, which starts on nothing; a lost package
            // starts on its folder, as any agent does (maha-13)
            let orphaned = matches!(about, Some(ConversationAbout::Old(About::File { orphaned: true, .. })));
            let startable = !orphaned;
            let meta = (session.is_none() && startable)
                .then(|| pins(Some(&found.path)))
                .flatten();
            let starts_with = meta.as_ref().and_then(|meta| starts.of(meta));
            // an inactive agent's override, from its meta (a running one's
            // is its summary's); the provider its microspace names, on any
            // agent that can run (microprotocol's `docs/emergency-provider.md`)
            let emergency = meta.as_ref().is_some_and(|meta| meta.emergency().is_some());
            let emergency_provider = starts.emergency_provider.clone().filter(|_| startable);
            // kept awake (`/stay-awake`), from its meta, active or not (013528)
            let stay_awake = meta
                .as_ref()
                .map_or_else(|| Meta::read(&found.path).stay_awake(), Meta::stay_awake);
            // the display name, never the stamp's time (st-maha-1)
            let short = display_name(&found);
            ConversationInfo {
                location: location.into(),
                short,
                slug: found.slug,
                last_active: store::iso_epoch(&found.last_active),
                last_human: found.last_human.as_deref().and_then(store::iso_epoch),
                active_elsewhere: !found.copy
                    && session.is_none()
                    && found.held
                    && !ending(&found.stamp),
                session,
                about,
                stamp: found.stamp,
                id: found.id,
                starred: found.starred,
                stay_awake,
                package: found.package,
                lost: found.lost,
                copy: found.copy,
                clash: found.clash,
                placed,
                starts_with,
                emergency,
                emergency_provider,
                // the hub's marks, which it adds (`Hub::infos_at`)
                stop: None,
                status: None,
                mail: None,
            }
        })
        .collect()
}

/// a live session holds the conversation (its flock; the lock is probed
/// for a moment, never kept)
pub fn held(microspace: &Path, id: &str) -> bool {
    held_in(&directory(microspace), id)
}

/// `held`, for a conversation in a conversations directory
pub fn held_in(convos: &Path, id: &str) -> bool {
    Store::new(convos).is_held(&path_in(convos, id))
}

/// the pid its lock names, when a live session holds the conversation
pub fn holder(microspace: &Path, id: &str) -> Option<u32> {
    let convos = directory(microspace);
    u32::try_from(Store::new(&convos).holder_pid(&path_in(&convos, id))?).ok()
}

/// when the live session holding the conversation took its lock (the lock
/// file's last write: a MICA writes its record as it takes the lock);
/// none when it is not held
pub fn held_since(microspace: &Path, id: &str) -> Option<std::time::SystemTime> {
    let convos = directory(microspace);
    let path = path_in(&convos, id);
    if !Store::new(&convos).is_held(&path) {
        return None;
    }
    walked::metadata(&path.join(microharness_convos::LOCK_FILE))
        .and_then(|meta| meta.modified())
        .ok()
}

/// the name a folder agent moved into a microspace takes when its own is
/// taken there (the design's D13: the newcomer yields): its name, as typed
/// (else its slug), with `-2`, or the next free number; none when no other
/// folder agent of `entries` (that microspace's listing) answers to its slug
pub fn yielded_name(entries: &[Entry], stamp: &str) -> Option<String> {
    let key = answers_to;
    let ours = entries
        .iter()
        .filter(|entry| entry.stamp == stamp && entry.about.is_none())
        .min_by_key(|entry| entry.copy)?;
    let slug = key(ours)?;
    let taken: BTreeSet<String> = entries
        .iter()
        .filter(|entry| entry.stamp != stamp && entry.about.is_none())
        .filter_map(key)
        .collect();
    if !taken.contains(&slug) {
        return None;
    }
    let name = ours.name.clone().filter(|name| !name.is_empty()).unwrap_or(slug);
    (2..)
        .map(|n| format!("{name}-{n}"))
        .find(|candidate| !taken.contains(&names::slug(candidate)))
}

/// the address an agent of a listing answers to: its slug, else its name's;
/// none for an unnamed one
pub fn answers_to(entry: &Entry) -> Option<String> {
    entry
        .slug
        .clone()
        .or_else(|| entry.name.as_deref().map(names::slug))
        .filter(|slug| !slug.is_empty())
}

#[cfg(test)]
mod tests;
