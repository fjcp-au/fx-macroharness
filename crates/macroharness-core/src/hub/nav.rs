//! The sidebar's tree, sent (the suite's design repo's
//! `docs/2026-12-03-maha-builds-the-tree-design.md`; protocol.md's
//! "Navigation tree"): the hub fills `macroharness_nav`'s input from what it
//! holds, and sends `nav-root` and each microspace's `nav-microspace`.
//!
//! - **On connect:** a new client gets the tree after the
//!   `scheduled-prompts`: the one last sent, so every client holds the same,
//!   or a fresh one when no other client is attached
//! - **On a change:** [`Hub::nav_changed`] marks the tree due; [`Hub::nav_tick`]
//!   builds it, at most every `Settings::nav_throttle` ([`THROTTLE`]), and sends only what differs from
//!   the last one sent
//! - **The agents read from disk only when needed** (115119): a change the
//!   hub holds alone ([`Hub::nav_shown`]: a terminal's `cwd`, mail, a shell) builds the
//!   tree from each microspace's listing as last read, with the hub's own
//!   state laid over it; any other change, a new client, or a read older
//!   than [`REREAD`] reads every agent's meta and lock again
//! - **What counts as a change** ([`Hub::nav_follow`]): a session started or
//!   ended, a viewer opened or closed, a summary whose tree fields differ
//!   ([`nav_change`]: a star, mail, a shell, a move; an agent's `cwd` is
//!   none, since it places no row: 153920), mail marked or
//!   cleared, a rename, a rescan, an archive, a delete, a scheduled prompt
//!   added or gone, and a list of microspaces that differs; a turn starting
//!   is none
//! - **The listing first:** a microspace's `conversations` listing that
//!   differs from the last one sent goes out, with no `req`, before the tree
//!   that follows from it, so a client has every row's agent
//! - **A microspace gone from the walk** is dropped from `nav-root`; no empty
//!   `nav-microspace` is sent for it; one the walk lists but the hub can't
//!   find gets `[]`, and no listing
//! - **A terminal** sits at its shell's `cwd` (OSC 7) while that is inside
//!   the macrospace (an anonymous harness's: inside one of its folders),
//!   else at the folder it was started in; in its microspace's rows, or in
//!   `nav-root` when no microspace holds it ([`macroharness_nav::split`])
//! - **A client back after a drop** ([`Hub::nav_resume`]): the listings and
//!   the tree last sent, again, since the tree goes as diffs and one it
//!   missed would stay wrong
//! - **An agent's node moved** to another folder: a debug line names it,
//!   with its old and new folders ([`moved_lines`])
//! - **A look that sends no tree change** (135106): a debug line says the tree
//!   was built and had not changed, with its microspaces and rows
//! - **A root that is a microspace itself** ([`Hub::nav_root_microspace`]):
//!   the walk never lists the root, so the tree adds it, a microspace row
//!   like any other, keyed `microspace:.`, so its agents never vanish
//!   (133156)

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use macroharness_nav::{Harness, Live, Microspace, OpenFile, Terminal};
use macroharness_sessions::agent;
use macroharness_spaces::leads::Leads;
use macroharness_spaces::{conversations, microspaces};
use macroharness_terminal::terminal;
use macroharness_wire::kind::ClientId;
use macroharness_wire::nav::{NavKind, NavNode};
use macroharness_wire::wire::{ConversationInfo, MicrospaceInfo, Outbound};
use microprotocol_util::workdir::{self, ROOT};
use serde_json::Value;

use super::link_rows::Marker;
use super::{Hub, Session};

/// the shortest time between two sends of the tree, by default
/// (`Settings::nav_throttle`)
pub(super) const THROTTLE: Duration = Duration::from_secs(1);

/// the longest a listing read from disk is built on, while only what the
/// hub holds changed: what changes behind its back (a turn's `last_active`,
/// another harness's lock) shows within this
pub(super) const REREAD: Duration = Duration::from_secs(10);

/// the gap after a build is its time times this, so the build takes at most
/// one part in `NAV_SHARE + 1` of the hub's thread (065150, as the pass's gap)
pub(super) const NAV_SHARE: u32 = 4;

/// the most the earned gap after a build grows to
pub(super) const NAV_GAP_MAX: Duration = Duration::from_secs(5);

/// the gap a build of `took` earns: `took` times [`NAV_SHARE`], at most [`NAV_GAP_MAX`]
pub(super) fn earned_gap(took: Duration) -> Duration {
    took.saturating_mul(NAV_SHARE).min(NAV_GAP_MAX)
}

/// when the next look is due: after the last build (`at`) plus its earned gap, never
/// under `throttle`; at once for the first, and never in the past
pub(super) fn due_after(at: Option<Instant>, gap: Duration, throttle: Duration, now: Instant) -> Instant {
    at.map_or(now, |at| (at + gap.max(throttle)).max(now))
}

/// the tree as last sent, and when the next look is due
#[derive(Default)]
pub(super) struct Nav {
    /// the gap the last build earned: its time times [`NAV_SHARE`], at most
    /// [`NAV_GAP_MAX`]; never under `Settings::nav_throttle`
    pub(super) gap: Duration,
    /// `nav-root`'s nodes as last sent (`None`: none sent since the last
    /// client went)
    pub(super) root: Option<Vec<NavNode>>,
    /// each microspace's rows as last sent, by location
    pub(super) rows: BTreeMap<String, Vec<NavNode>>,
    /// each microspace's `conversations` listing as last sent (or as the
    /// tree a new client got was built from), by location
    listed: BTreeMap<String, Vec<ConversationInfo>>,
    /// when the tree was last built and sent
    at: Option<Instant>,
    /// when the next look is due (a change waits for it)
    pub(super) due: Option<Instant>,
    /// each microspace's listing as last read from disk, before the hub's
    /// own state is laid over it, by location
    read: BTreeMap<String, Vec<ConversationInfo>>,
    /// when the listings were last read from disk
    read_at: Option<Instant>,
    /// the next build reads the listings from disk again
    reread: bool,
}

/// the tree as built: `nav-root`'s nodes, and each microspace's location,
/// rows and the listing they were built from, in the walk's order
type Tree = (Vec<NavNode>, Vec<Built>);

/// one microspace's part of the tree: its location, its rows, its listing
/// (`None`: the hub can't find it, so it has no listing and no rows)
type Built = (String, Vec<NavNode>, Option<Vec<ConversationInfo>>);

/// the summary's fields the listing reads from disk: a change to one is a
/// change to the tree, with the agents read again
const READ_FIELDS: &[&str] = &[
    "conversation",
    "slug",
    "package",
    "home",
    "starred",
    // the listing's `stay_awake` (013528)
    "stay_awake",
];

/// an agent summary's fields the tree shows from what the hub holds: a
/// change to one is a change to the tree, built from the listings as last
/// read; the rest (a turn starting, its output, its `cwd`) is no change
const SHOWN_FIELDS: &[&str] = &["mail", "shells"];

/// the same for any other session: a terminal sits at its `cwd`
const SHOWN_FIELDS_ELSE: &[&str] = &["cwd", "mail", "shells"];

/// how a summary's change touches the tree
#[derive(Debug, PartialEq, Eq)]
pub(super) enum NavChange {
    /// a field the listing reads from disk
    Read,
    /// only fields the hub holds
    Shown,
    /// none the tree shows
    None,
}

/// how the change from summary `old` to `new` touches the tree (`agent`: an
/// agent session's, whose `cwd` places nothing)
pub(super) fn nav_change(agent: bool, old: Option<&Value>, new: Option<&Value>) -> NavChange {
    let differs = |keys: &[&str]| {
        keys.iter().any(|key| {
            old.and_then(|summary| summary.get(key)) != new.and_then(|summary| summary.get(key))
        })
    };
    if differs(READ_FIELDS) {
        NavChange::Read
    } else if differs(if agent { SHOWN_FIELDS } else { SHOWN_FIELDS_ELSE }) {
        NavChange::Shown
    } else {
        NavChange::None
    }
}

impl Hub {
    /// what a new client gets after the `scheduled-prompts`: the tree last
    /// sent, or (`alone`: no other client attached, or none sent) a fresh one
    pub(super) fn nav_replay(&mut self, now: Instant, alone: bool) -> Vec<Outbound> {
        if alone || self.nav.root.is_none() {
            self.nav.reread = true;
            let (root, rows) = self.nav_build(now);
            self.nav.root = Some(root);
            self.nav.listed = BTreeMap::new();
            self.nav.rows = BTreeMap::new();
            for (location, nodes, items) in rows {
                if let Some(items) = items {
                    self.nav.listed.insert(location.clone(), items);
                }
                self.nav.rows.insert(location, nodes);
            }
            self.nav.at = Some(now);
            self.nav.due = None;
        } else {
            // the others hold this one too; a change since is sent to all
            self.nav_changed(now);
        }
        let root = self.nav.root.clone().unwrap_or_default();
        let mut outs = Vec::with_capacity(self.nav.rows.len() + 1);
        // in the walk's order, as `nav-root` lists them
        for location in leaves(&root) {
            if let Some(nodes) = self.nav.rows.get(&location) {
                outs.push(Outbound::NavMicrospace {
                    location,
                    nodes: nodes.clone(),
                });
            }
        }
        outs.insert(0, Outbound::NavRoot { nodes: root });
        outs
    }

    /// a client back after a drop, given its catch-up: the listings and the
    /// tree last sent, again (a diff it missed would stay wrong)
    pub(super) fn nav_resume(&mut self, client: ClientId) {
        if self.settings.nav_follow {
            for items in self.nav.listed.values() {
                self.clients.send(
                    client,
                    Outbound::Conversations {
                        req: None,
                        items: items.clone(),
                    },
                );
            }
        }
        for out in self.nav_replay(Instant::now(), false) {
            self.clients.send(client, out);
        }
    }

    /// something the tree shows may have changed: it is looked at once the
    /// throttle allows, the agents read from disk again
    pub(super) fn nav_changed(&mut self, now: Instant) {
        self.nav.reread = true;
        self.nav_due(now);
    }

    /// a change the tree shows from what the hub holds alone (a `cwd`, mail,
    /// a shell): looked at once the throttle allows, built on the listings
    /// as last read
    pub(super) fn nav_shown(&mut self) {
        if self.settings.nav_follow {
            self.nav_due(Instant::now());
        }
    }

    /// the tree due once the throttle allows
    fn nav_due(&mut self, now: Instant) {
        if self.nav.due.is_none() {
            self.nav.due = Some(due_after(self.nav.at, self.nav.gap, self.settings.nav_throttle, now));
        }
    }

    /// a change an agent's row shows: the tree looked at again (off, where a
    /// test reads the listings: `Settings::nav_follow`)
    pub(super) fn nav_follow(&mut self) {
        if self.settings.nav_follow {
            self.nav_changed(Instant::now());
        }
    }

    /// a due look: the tree built again, and what differs from the last one
    /// sent sent to every client, each changed listing first
    pub(super) fn nav_tick(&mut self, now: Instant) {
        if self.nav.due.is_none_or(|due| due > now) {
            return;
        }
        self.nav.due = None;
        if self.clients.0.is_empty() {
            // the next client gets a fresh one
            self.nav = Nav::default();
            return;
        }
        let began = Instant::now();
        let (root, rows) = self.nav_build(now);
        self.nav.at = Some(now);
        // the listings before the tree: a row's agent is in its listing
        let mut sent = false;
        let microspaces = rows.len();
        let shown: usize = rows.iter().map(|(_, nodes, _)| node_count(nodes)).sum();
        let mut listed = BTreeMap::new();
        for (location, _, items) in &rows {
            let Some(items) = items else {
                continue;
            };
            if self.settings.nav_follow && self.nav.listed.get(location) != Some(items) {
                sent = true;
                self.clients.send_all(&Outbound::Conversations {
                    req: None,
                    items: items.clone(),
                });
            }
            listed.insert(location.clone(), items.clone());
        }
        self.nav.listed = listed;
        if self.nav.root.as_ref() != Some(&root) {
            sent = true;
            self.clients.send_all(&Outbound::NavRoot {
                nodes: root.clone(),
            });
        }
        let mut kept = BTreeMap::new();
        for (location, nodes, _) in rows {
            if let Some(old) = self.nav.rows.get(&location).filter(|&old| *old != nodes) {
                for line in moved_lines(&location, old, &nodes) {
                    tracing::debug!("{line}");
                }
            }
            if self.nav.rows.get(&location) != Some(&nodes) {
                sent = true;
                self.clients.send_all(&Outbound::NavMicrospace {
                    location: location.clone(),
                    nodes: nodes.clone(),
                });
            }
            kept.insert(location, nodes);
        }
        // a microspace gone from the walk is forgotten, unsent
        self.nav.root = Some(root);
        self.nav.rows = kept;
        if !sent {
            tracing::debug!(
                "nav tick built the tree and sent no tree change: {microspaces} microspaces, {shown} rows, unchanged"
            );
        }
        // the open levels, from the outline just sent and the disk
        self.levels_refresh();
        // the next look waits for what this one earned (065150)
        self.nav.gap = earned_gap(began.elapsed());
    }

    /// the tree, built from what the hub holds now, on each microspace's
    /// listing as last read, or read again (a change marked it, or the last
    /// read is older than [`REREAD`])
    fn nav_build(&mut self, now: Instant) -> Tree {
        self.counts.builds += 1;
        let fresh = !self.nav.reread && self.nav.read_at.is_some_and(|at| now < at + REREAD);
        self.nav.reread = false;
        if !fresh {
            self.nav.read = BTreeMap::new();
            self.nav.read_at = Some(now);
            self.counts.reads += 1;
        }
        let harness = if self.settings.anonymous {
            Harness::Anonymous
        } else if self.scratch_is_root() {
            Harness::Scratch
        } else {
            Harness::Macrospace
        };
        let mut listed: Vec<MicrospaceInfo> = self
            .listing
            .told
            .clone()
            .unwrap_or_else(|| self.microspaces());
        listed.extend(self.nav_root_microspace());
        let bare = macroharness_nav::root(harness, &listed, &[]);
        let locations = leaves(&bare);
        let terminals = self.nav_terminals(&locations);
        let (outside, mut inside) = macroharness_nav::split(&terminals, &locations);
        let root = match outside.as_slice() {
            [] => bare,
            outside => macroharness_nav::root(harness, &listed, outside),
        };
        let live = self.nav_live();
        // a normal harness's keys are paths from its root; an anonymous one's
        // are absolute, each under its one folder
        let root_leads = (!self.settings.anonymous)
            .then(|| Leads::new(&self.settings.root).ok())
            .flatten();
        let mut rows = Vec::new();
        for location in leaves(&root) {
            let Ok((_, dir)) = self.locate(&location) else {
                // gone since the walk: listed in `nav-root`, so its rows are `[]`
                rows.push((location, Vec::new(), None));
                continue;
            };
            let read = match self.nav.read.get(&location) {
                Some(read) => read.clone(),
                None => {
                    self.migrate_once(&location, &dir);
                    let entries = conversations::list_in(&self.convos(&location, &dir));
                    let read = self.infos_read(&location, entries);
                    self.nav.read.insert(location.clone(), read.clone());
                    read
                }
            };
            let convos = self.infos_laid(&location, read);
            let open = self.nav_open(&location);
            let terminals = inside.remove(&location).unwrap_or_default();
            let mut nodes = macroharness_nav::microspace(&Microspace {
                location: &location,
                conversations: &convos,
                live: &live,
                prompts: self.schedules_in(&location),
                open: &open,
                terminals: &terminals,
            });
            if let Some(leads) = &root_leads {
                Marker::new(leads, None).mark(&mut nodes);
            } else if let (true, Ok(leads)) = (self.settings.anonymous, Leads::new(&dir)) {
                Marker::new(&leads, Some(Path::new(&location))).mark(&mut nodes);
            }
            rows.push((location, nodes, Some(convos)));
        }
        (root, rows)
    }

    /// the macrospace root as a microspace of its own, when it is one
    /// (never in an anonymous harness): named for the root folder
    fn nav_root_microspace(&self) -> Option<MicrospaceInfo> {
        let root = &self.settings.root;
        if self.settings.anonymous || !microspaces::is_real_dir(&root.join(".microspace")) {
            return None;
        }
        let name = root.file_name().map(|name| name.to_string_lossy().into_owned());
        Some(MicrospaceInfo {
            location: ROOT.to_owned(),
            name: name.unwrap_or_default(),
            ..MicrospaceInfo::default()
        })
    }

    /// the agent sessions and their shells (neither home nor working
    /// directory: they place no row, 153920)
    fn nav_live(&self) -> Vec<Live> {
        self.sessions
            .iter()
            .filter(|(_, live)| live.kind == agent::KIND)
            .map(|(id, live)| Live {
                session: id.clone(),
                shells: live
                    .shells
                    .as_ref()
                    .map(|shells| shells.summary())
                    .unwrap_or_default(),
            })
            .collect()
    }

    /// the terminal sessions and where each sits: its shell's `cwd` while
    /// that is inside the macrospace (an anonymous harness's: inside one of
    /// `locations`), else the folder it was started in
    fn nav_terminals(&self, locations: &[String]) -> Vec<Terminal> {
        self.sessions
            .iter()
            .filter(|(_, live)| live.kind == terminal::KIND)
            .map(|(id, live)| {
                let summary = self.summary_of(id, live);
                let cwd = summary.as_ref().and_then(|summary| summary.get("cwd"));
                let at = cwd
                    .and_then(Value::as_str)
                    .and_then(|cwd| self.nav_inside(cwd, locations));
                Terminal {
                    session: id.clone(),
                    at: at.unwrap_or_else(|| started_in(live)),
                }
            })
            .collect()
    }

    /// a shell's absolute `cwd` as a terminal's place: a path from the
    /// macrospace root (an anonymous harness's: as it is, inside one of
    /// `locations`); `None` outside
    fn nav_inside(&self, cwd: &str, locations: &[String]) -> Option<String> {
        if self.settings.anonymous {
            macroharness_nav::holder(locations, cwd).map(|_| cwd.to_owned())
        } else {
            workdir::relative(&self.settings.root, Path::new(cwd))
        }
    }

    /// the files the viewers and editors in a microspace are on
    fn nav_open(&self, location: &str) -> Vec<OpenFile> {
        self.sessions
            .values()
            .filter_map(|live| live.viewing.as_ref())
            .filter(|viewing| viewing.microspace == location)
            .map(|viewing| OpenFile {
                path: viewing.path.clone(),
                // no link followed: a link is the file
                gone: viewing.file.symlink_metadata().is_err(),
            })
            .collect()
    }
}

/// the rows in `nodes`, each with the rows under it
fn node_count(nodes: &[macroharness_wire::nav::NavNode]) -> usize {
    nodes.iter().map(|node| 1 + node_count(&node.children)).sum()
}

/// the folder a session was started in: its microspace's location, with its
/// start's `cwd` below it
fn started_in(live: &Session) -> String {
    match (live.location.as_str(), live.cwd.as_deref().and_then(workdir::normalise)) {
        (location, None) => location.to_owned(),
        (location, Some(cwd)) if cwd == ROOT => location.to_owned(),
        ("" | ROOT, Some(cwd)) => cwd,
        (location, Some(cwd)) => format!("{location}/{cwd}"),
    }
}

/// the microspaces' locations in a `nav-root`, in its order
pub(super) fn leaves(nodes: &[NavNode]) -> Vec<String> {
    let mut found = Vec::new();
    for node in nodes {
        match (&node.kind, &node.location) {
            (NavKind::Microspace, Some(location)) => found.push(location.clone()),
            _ => found.extend(leaves(&node.children)),
        }
    }
    found
}

/// the debug lines for the agents in microspace `location` whose node's
/// folder differs from `old` to `new`: each one's key, its old folder and
/// its new (an agent new or gone is no move)
pub(super) fn moved_lines(location: &str, old: &[NavNode], new: &[NavNode]) -> Vec<String> {
    let (mut before, mut after) = (BTreeMap::new(), BTreeMap::new());
    agent_folders(old, location, &mut before);
    agent_folders(new, location, &mut after);
    after
        .iter()
        .filter_map(|(key, folder)| {
            let was = before.get(key).filter(|&was| was != folder)?;
            Some(format!("nav: agent {key} moved from {was} to {folder}"))
        })
        .collect()
}

/// each agent node among `nodes` and their children, by key, with the key
/// of the node holding it (`at` at the top)
fn agent_folders(nodes: &[NavNode], at: &str, found: &mut BTreeMap<String, String>) {
    for node in nodes {
        if node.kind == NavKind::Agent {
            found.insert(node.key.clone(), at.to_owned());
        }
        agent_folders(&node.children, &node.key, found);
    }
}
