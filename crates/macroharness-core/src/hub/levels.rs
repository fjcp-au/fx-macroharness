//! The tree's levels, sent (the suite's design repo's
//! `docs/2026-12-04-tree-on-expand-design.md`; protocol.md's "Levels"): each
//! client's open rows, and one `nav-level` per open row, built by
//! `macroharness_nav::level` from the outline last sent and the disk.
//!
//! - **The open sets:** one per client, with its `nav-hidden` choice; gone
//!   with the client (a new `hello` is a new client), kept over a resumed
//!   stream
//! - **On `nav-open`:** each key's level, to that client, whether or not it
//!   changed; on `nav-hidden` that changes the choice, each of its levels
//! - **On a change:** after each look at the tree ([`Hub::nav_tick`], at most
//!   every 250 ms), and after a change on disk the watcher kept
//!   (`hub::watch`, at most every 300 ms), every open level is built again,
//!   and sent to its client only if it differs from the one that client
//!   last got
//! - **A key** is placed by the outline last sent: `.` the root; a
//!   microspace's location; a path inside a microspace a `directory`; any
//!   other path a `folder`; it must be a folder on disk (no link followed),
//!   unless the outline has it. Anything else is `missing`
//! - **A root that is a microspace itself:** its row, `microspace:.`, opens
//!   to its rows alone, with no disk entries (the root's own level has
//!   those); a path outside every other microspace is a folder, unless only
//!   the root's rows have it, as a directory on the way to its agents and
//!   terminals; when both have it, the folder, with the directory's rows
//!   added, so none of them is lost
//! - **Git-ignored paths** come from the repository holding the folder
//!   (`macroharness_spaces::ignored`), read off the hub's thread; until git
//!   answers, nothing there is hidden, and its answer is a change. The
//!   answers are forgotten once no client has a level open
//! - **After a silent drop** ([`Hub::levels_resume`]): every level the client
//!   has open, again

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use macroharness_nav::{At, Entry, LevelInput};
use macroharness_spaces::browse;
use macroharness_spaces::ignored::{self, IgnoredCache};
use macroharness_spaces::leads::Leads;
use macroharness_wire::kind::ClientId;
use macroharness_wire::nav::{NavKind, NavNode, ROOT_MICROSPACE_KEY};
use macroharness_wire::wire::Outbound;
use microprotocol_util::workdir::{self, ROOT};

use super::link_rows::Marker;
use super::nav::leaves;
use super::{Hub, HubMsg};

/// every client's open rows, and the repositories' ignored paths
#[derive(Default)]
pub(super) struct Levels {
    open: HashMap<ClientId, Open>,
    pub(super) ignored: IgnoredCache,
}

/// one client's open rows
#[derive(Default)]
struct Open {
    /// it shows hidden files (`nav-hidden`)
    show_hidden: bool,
    /// each open row's level, as last sent to it
    sent: BTreeMap<String, Answer>,
}

/// one level as sent
#[derive(Debug, Clone, Default, PartialEq)]
struct Answer {
    nodes: Vec<NavNode>,
    missing: bool,
    denied: Option<String>,
    more: u32,
}

impl Answer {
    fn missing() -> Self {
        Self {
            missing: true,
            ..Self::default()
        }
    }

    fn line(&self, key: &str) -> Outbound {
        Outbound::NavLevel {
            key: key.to_owned(),
            nodes: self.nodes.clone(),
            missing: self.missing,
            denied: self.denied.clone(),
            more: self.more,
        }
    }
}

/// where an open row is: what `level` is given, and the folder on disk
struct Place {
    at: PlaceAt,
    /// the outline's rows there
    outline: Vec<NavNode>,
    /// the outline has the row: it stands even with no folder on disk
    known: bool,
    /// the folder on disk, as a start folder and a path below it (`None`:
    /// an anonymous harness's root, which has none)
    disk: Option<(PathBuf, String)>,
}

/// [`At`], owned
enum PlaceAt {
    Folder(String),
    Microspace {
        location: String,
        path: Option<String>,
    },
}

/// one pass's folder reads, so two clients with one row open read it once
type Reads = HashMap<PathBuf, Result<Vec<Entry>, io::Error>>;

impl Hub {
    /// `nav-open`: the keys join the client's open set, and each one's level
    /// goes to it
    pub(super) fn level_open(&mut self, client: ClientId, keys: Vec<String>) {
        let show_hidden = self.levels.open.get(&client).is_some_and(|open| open.show_hidden);
        let mut reads = Reads::new();
        for key in keys {
            let answer = self.level_answer(&key, show_hidden, &mut reads);
            self.clients.send(client, answer.line(&key));
            self.levels.open.entry(client).or_default().sent.insert(key, answer);
        }
        self.levels_watch();
    }

    /// `nav-close`: the keys leave the client's open set
    pub(super) fn level_close(&mut self, client: ClientId, keys: &[String]) {
        if let Some(open) = self.levels.open.get_mut(&client) {
            for key in keys {
                open.sent.remove(key);
            }
        }
        self.levels_forget_unless_open();
        self.levels_watch();
    }

    /// `nav-hidden`: a change re-sends each of the client's open levels
    pub(super) fn level_hidden(&mut self, client: ClientId, show: bool) {
        let open = self.levels.open.entry(client).or_default();
        if open.show_hidden == show {
            return;
        }
        open.show_hidden = show;
        let keys: Vec<String> = open.sent.keys().cloned().collect();
        self.level_open(client, keys);
    }

    /// a client back after a drop: each of its open levels, again
    pub(super) fn levels_resume(&mut self, client: ClientId) {
        let keys: Vec<String> = self
            .levels
            .open
            .get(&client)
            .map(|open| open.sent.keys().cloned().collect())
            .unwrap_or_default();
        self.level_open(client, keys);
    }

    /// a client gone: its open set with it
    pub(super) fn levels_drop(&mut self, client: ClientId) {
        self.levels.open.remove(&client);
        self.levels_forget_unless_open();
        self.levels_watch();
    }

    /// every open level built again, and sent where it differs from the
    /// one its client last got
    pub(super) fn levels_refresh(&mut self) {
        let wanted: Vec<(ClientId, bool, Vec<String>)> = self
            .levels
            .open
            .iter()
            .filter(|(_, open)| !open.sent.is_empty())
            .map(|(client, open)| (*client, open.show_hidden, open.sent.keys().cloned().collect()))
            .collect();
        let mut reads = Reads::new();
        for (client, show_hidden, keys) in wanted {
            self.counts.levels += u64::try_from(keys.len()).unwrap_or(u64::MAX);
            for key in keys {
                let answer = self.level_answer(&key, show_hidden, &mut reads);
                let Some(open) = self.levels.open.get_mut(&client) else {
                    continue;
                };
                if open.sent.get(&key) != Some(&answer) {
                    self.clients.send(client, answer.line(&key));
                    open.sent.insert(key, answer);
                }
            }
        }
        // the outline may have moved a key's folder
        self.levels_watch();
    }

    /// every open level's folder on disk, as the hub names it (an anonymous
    /// harness's root has none)
    pub(super) fn levels_folders(&self) -> BTreeSet<PathBuf> {
        let keys: BTreeSet<&String> =
            self.levels.open.values().flat_map(|open| open.sent.keys()).collect();
        keys.into_iter()
            .filter_map(|key| self.level_place(key)?.disk)
            .map(|(base, rel)| if rel == ROOT { base } else { base.join(rel) })
            .collect()
    }

    /// a repository's ignored paths are in: a change is a change to the
    /// levels there; one made while git ran asks it again
    pub(super) fn ignored_found(&mut self, repo: PathBuf, generation: u64, found: BTreeSet<String>) {
        let outcome = self.levels.ignored.found(&repo, generation, found);
        if outcome.again {
            self.ignored_read(repo);
        }
        if outcome.changed {
            self.nav_changed(Instant::now());
        }
    }

    /// with no level open anywhere, no answer git gave is known to be
    /// current: they are forgotten
    fn levels_forget_unless_open(&mut self) {
        if self.levels.open.values().all(|open| open.sent.is_empty()) {
            self.levels.ignored.clear();
        }
    }

    /// git asked, off the hub's thread, for `repo`'s ignored paths
    pub(super) fn ignored_read(&self, repo: PathBuf) {
        let tx = self.tx.clone();
        let generation = self.levels.ignored.generation();
        std::thread::spawn(move || {
            let found = ignored::read(&repo);
            let _ = tx.send(HubMsg::Ignored {
                repo,
                generation,
                found,
            });
        });
    }

    /// one key's level, as it stands
    fn level_answer(&mut self, key: &str, show_hidden: bool, reads: &mut Reads) -> Answer {
        let Some(place) = self.level_place(key) else {
            return Answer::missing();
        };
        let (entries, denied) = match &place.disk {
            None => (Vec::new(), None),
            Some((base, rel)) => {
                let dir = base.join(rel);
                let read = reads.entry(dir).or_insert_with(|| {
                    browse::names(base, rel).map(|names| {
                        names
                            .into_iter()
                            .map(|(name, dir)| Entry { name, dir })
                            .collect()
                    })
                });
                match read {
                    Ok(entries) => (entries.clone(), None),
                    Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                        (Vec::new(), Some(os_reason(err)))
                    }
                    Err(_) if place.known => (Vec::new(), None),
                    Err(_) => return Answer::missing(),
                }
            }
        };
        let ignored = match &place.disk {
            Some((base, rel)) if denied.is_none() => self.level_ignored(&base.join(rel)),
            _ => BTreeSet::new(),
        };
        let microspaces: HashSet<String> = self.nav_locations().into_iter().collect();
        let at = match &place.at {
            PlaceAt::Folder(path) => At::Folder(path),
            PlaceAt::Microspace { location, path } => At::Microspace {
                location,
                path: path.as_deref(),
            },
        };
        let built = macroharness_nav::level(&LevelInput {
            at,
            outline: &place.outline,
            entries: &entries,
            microspaces: &microspaces,
            ignored: &ignored,
            show_hidden,
        });
        let mut nodes = built.nodes;
        if let (Some((base, _)), None) = (&place.disk, &denied) {
            if let Ok(leads) = Leads::new(base) {
                let anonymous = self.settings.anonymous.then_some(base.as_path());
                Marker::new(&leads, anonymous).mark(&mut nodes);
            }
        }
        Answer {
            nodes,
            missing: false,
            denied,
            more: built.more,
        }
    }

    /// the ignored paths of the repository holding `dir`, keyed as the rows
    /// are; none until git has answered (asked now, if no one has)
    fn level_ignored(&mut self, dir: &Path) -> BTreeSet<String> {
        let Some(repo) = ignored::repo_of(dir) else {
            return BTreeSet::new();
        };
        if let Some(found) = self.levels.ignored.ignored(&repo) {
            let root = self.settings.root.clone();
            let anonymous = self.settings.anonymous;
            return ignored::keyed(&repo, found, |path| {
                if anonymous {
                    path.to_str().map(str::to_owned)
                } else {
                    workdir::relative(&root, path)
                }
            });
        }
        if self.levels.ignored.wanted(&repo) {
            self.ignored_read(repo);
        }
        BTreeSet::new()
    }

    /// the microspaces' locations in the root last sent
    pub(super) fn nav_locations(&self) -> Vec<String> {
        self.nav.root.as_deref().map(leaves).unwrap_or_default()
    }

    /// where `key` is, by the outline last sent; `None`: nothing that can
    /// be opened
    fn level_place(&self, key: &str) -> Option<Place> {
        let root = self.nav.root.as_deref().unwrap_or_default();
        if key == ROOT {
            return Some(Place {
                at: PlaceAt::Folder(ROOT.to_owned()),
                outline: root.to_vec(),
                known: true,
                disk: (!self.settings.anonymous).then(|| (self.settings.root.clone(), ROOT.to_owned())),
            });
        }
        let locations = self.nav_locations();
        let root_microspace = locations.iter().any(|location| location == ROOT);
        if key == ROOT_MICROSPACE_KEY {
            // its rows alone: the root's folders are at the root's level
            return root_microspace.then(|| self.microspace_place(ROOT, ROOT, key, None));
        }
        // a path as the rows key it: from the macrospace root, or (in an
        // anonymous harness) absolute, inside one of its folders
        let held = macroharness_nav::holder(&locations, key);
        if self.settings.anonymous {
            let (location, inner) = held?;
            let normal = workdir::normalise(&inner);
            if !Path::new(key).is_absolute() || normal.as_deref() != Some(inner.as_str()) {
                return None;
            }
            let disk = (PathBuf::from(location), inner.clone());
            return Some(self.microspace_place(location, &inner, key, Some(disk)));
        }
        if workdir::normalise(key).as_deref() != Some(key) {
            return None;
        }
        let disk = (self.settings.root.clone(), key.to_owned());
        match held {
            Some((location, inner)) => {
                Some(self.microspace_place(location, &inner, key, Some(disk)))
            }
            // a path outside every other microspace is a folder, unless only
            // a root microspace's rows have it: a directory on the way to
            // its agents and terminals
            None => {
                let folder = find(root, key, NavKind::Folder);
                let directory = if root_microspace { self.root_directory(key) } else { None };
                if folder.is_none() && directory.is_some() {
                    return Some(self.microspace_place(ROOT, key, key, Some(disk)));
                }
                let mut outline = folder.map(|node| node.children.clone()).unwrap_or_default();
                if let (Some(_), Some(directory)) = (folder, directory) {
                    // both: the directory's rows join the folder's, so none
                    // of the root microspace's agents is lost
                    let keys: HashSet<String> = outline.iter().map(|n| n.key.clone()).collect();
                    let more = directory.children.iter().filter(|n| !keys.contains(&n.key));
                    outline.extend(more.cloned());
                }
                Some(Place {
                    at: PlaceAt::Folder(key.to_owned()),
                    outline,
                    known: folder.is_some(),
                    disk: Some(disk),
                })
            }
        }
    }

    /// a root microspace's directory keyed `key`, in its rows
    fn root_directory(&self, key: &str) -> Option<&NavNode> {
        let rows = self.nav.rows.get(ROOT).map(Vec::as_slice).unwrap_or_default();
        find(rows, key, NavKind::Directory)
    }

    /// `key`, at `inner` in the microspace at `location`: the microspace
    /// itself (`inner` `.`) or a directory in it; `disk` its folder, as a
    /// start folder and a path below it (`None`: its rows alone)
    fn microspace_place(
        &self,
        location: &str,
        inner: &str,
        key: &str,
        disk: Option<(PathBuf, String)>,
    ) -> Place {
        let rows = self.nav.rows.get(location).map(Vec::as_slice).unwrap_or_default();
        if inner == ROOT {
            return Place {
                at: PlaceAt::Microspace {
                    location: location.to_owned(),
                    path: None,
                },
                outline: rows.to_vec(),
                known: true,
                disk,
            };
        }
        let node = find(rows, key, NavKind::Directory);
        Place {
            at: PlaceAt::Microspace {
                location: location.to_owned(),
                path: Some(inner.to_owned()),
            },
            outline: node.map(|node| node.children.clone()).unwrap_or_default(),
            known: node.is_some(),
            disk,
        }
    }
}

/// the node of `kind` keyed `key` in `nodes` or below
fn find<'a>(nodes: &'a [NavNode], key: &str, kind: NavKind) -> Option<&'a NavNode> {
    nodes.iter().find_map(|node| {
        if node.key == key && node.kind == kind {
            Some(node)
        } else {
            find(&node.children, key, kind)
        }
    })
}

/// what the system says of `err`, without its number
fn os_reason(err: &io::Error) -> String {
    let text = err.to_string();
    match text.find(" (os error") {
        Some(at) => text[..at].to_owned(),
        None => text,
    }
}
