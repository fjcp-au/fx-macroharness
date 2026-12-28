//! Agents whose packages move, and copies made new (item 084226; the
//! design is the suite's design `2026-12-02-panel-drag-and-filter-design.md`):
//!
//! - **`new-agent-from-copy`:** a copied package gets a new identity from
//!   MICA's one-shot (`fx-microharness --new-agent-from-copy PATH`, run in
//!   the microspace by a `Copier`), then the microspace is scanned again;
//!   the answer is `new-agent-made`, then its refreshed `conversations`. A
//!   package another session holds is refused `held-elsewhere`, a path that
//!   is not a package `not-found`
//! - **A package moved to another microspace:** at a `rescan`, an active
//!   folder agent whose package is no longer in its own microspace but in
//!   another is restarted there, its cwd the folder that now holds the
//!   package; when its name is taken there, it yields first (renamed to
//!   `<name>-2`, or the next free number, by MICA's `--rename-agent`),
//!   the name worked out again at its exit; a stop on it goes with it
//! - **Every agent the harness runs is checked,** wherever its home, at
//!   a rescan of any microspace (a front end may rescan only the
//!   destination)
//! - **A copy left at home:** a package copied (not moved) keeps its
//!   stamp, so while one copy is still at home its agent stays there
//! - **A package that left the macrospace:** its agent is stopped
//! - **Only between turns:** an agent at work is moved or stopped once its
//!   turn ends (`submit_if_idle`); a front end's restart meanwhile moves it
//!   too, a stop just stops it
//!
//! - **An attached agent whose file moved** (`hub::following`): its
//!   package is renamed beside the file between turns (`Move::Rename`), and
//!   the agent resumed with the package's folder as its cwd; MICA's own
//!   restart meanwhile carries the rename to the new session
//! - **An agent attached to a file or detached** (`hub::attaching`): an
//!   idle one comes down, is renamed and resumes (`Move::Attach`); a stop
//!   meanwhile drops it, and the asker is told
//!
//! A move within a microspace is MICA's own (it follows its package at a
//! turn's start), and so is the `[moved: ...]` note to the agent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use microprotocol::file_session::RelinkReason;
use microharness_convos::Entry;

use super::attaching::Attach;
use super::{Handled, Hub, HubMsg, Then};
use macroharness_prompts::idle::HARNESS_CLIENT;
use macroharness_sessions::agent;
use macroharness_spaces::conversations;
use macroharness_spaces::convo_copy::{CommandCopier, Copier, Made};
use macroharness_spaces::convo_rename::Renamed;
use macroharness_wire::kind::ClientId;
use macroharness_wire::walked;
use macroharness_wire::wire::{EndReason, Outbound, SessionId};

/// the copier, and the moves waiting for their agents' turns to end
pub(super) struct Moving {
    /// gives a copy a new identity (by default MICA's one-shot)
    copier: Box<dyn Copier>,
    /// the agents to move or stop, by session
    moves: BTreeMap<SessionId, Move>,
}

impl Moving {
    /// whether the session's agent has a move or stop waiting on its turn
    pub(super) fn moving_now(&self, session: &str) -> bool {
        self.moves.contains_key(session)
    }
}

impl Default for Moving {
    fn default() -> Self {
        Self {
            copier: Box::new(CommandCopier::default()),
            moves: BTreeMap::new(),
        }
    }
}

/// what becomes of an agent whose package left its microspace
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Move {
    /// restart it in `location`, at `cwd` (from that microspace's root),
    /// renamed first to `rename` when its name is taken there
    To {
        location: String,
        dir: PathBuf,
        cwd: String,
        stamp: String,
        rename: Option<String>,
    },
    /// its package is in no microspace of the macrospace: stop it
    Gone,
    /// an attached agent's file moved from `from` to `to` (both from the
    /// root `dir` of `location`): its package follows, and it resumes
    Rename {
        location: String,
        dir: PathBuf,
        stamp: String,
        from: String,
        to: String,
    },
    /// an `attach-agent` or a `detach-agent`: its package is renamed, and
    /// it resumes in the package's folder
    Attach(Attach),
}

/// who is told when MICA's one-shot is over
#[derive(Debug)]
pub struct CopyReply {
    client: ClientId,
    req: Option<String>,
    location: String,
    path: String,
}

impl Hub {
    /// what gives a copied package a new identity (by default,
    /// `fx-microharness --new-agent-from-copy`)
    pub fn with_copier(mut self, copier: Box<dyn Copier>) -> Self {
        self.moving.copier = copier;
        self
    }

    /// `new-agent-from-copy`: the package at `path` (from the microspace's
    /// root) gets a new stamp, off the hub's thread
    pub(super) fn new_agent_from_copy(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
        path: &str,
    ) -> Handled {
        let (location, dir) = self
            .locate(location)
            .map_err(|message| Outbound::error(req.clone(), None, message))?;
        let not_found = |req: &Option<String>| {
            Outbound::refused(
                req.clone(),
                RelinkReason::NotFound,
                format!("{path} is not an agent's package in {location}"),
            )
        };
        let path = path.trim_end_matches('/');
        let plain = !path.is_empty()
            && !Path::new(path).is_absolute()
            && Path::new(path)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)));
        if !plain || !conversations::is_package(path) || !walked::is_dir(&dir.join(path)) {
            return Err(not_found(&req));
        }
        let convos = self.convos(&location, &dir);
        let entries = conversations::rescan_in(&convos);
        let Some(entry) = entries.iter().find(|entry| entry.id == path) else {
            return Err(not_found(&req));
        };
        if entry.held {
            return Err(Outbound::refused(
                req,
                RelinkReason::HeldElsewhere,
                format!("a session holds {path}"),
            ));
        }
        let reply = CopyReply {
            client,
            req,
            location,
            path: path.to_owned(),
        };
        let tx = self.tx.clone();
        // MICA's command may wait on a lock, or hang
        self.moving.copier.make(
            dir,
            path.to_owned(),
            Box::new(move |made| {
                let _ = tx.send(HubMsg::Copied { made, reply });
            }),
        );
        Ok(())
    }

    /// MICA's one-shot is over: the asker is told, with the listing
    /// scanned again
    pub(super) fn copy_made(&mut self, made: Made, reply: CopyReply) {
        let CopyReply {
            client,
            req,
            location,
            path,
        } = reply;
        let stamp = match made {
            Made::Done(stamp) => stamp,
            Made::Locked(message) => {
                let out = Outbound::refused(req, RelinkReason::HeldElsewhere, message);
                return self.clients.send(client, out);
            }
            Made::Refused(message) => {
                return self.clients.send(client, Outbound::error(req, None, message));
            }
        };
        let entries = match self.locate(&location) {
            Ok((_, dir)) => conversations::rescan_in(&self.convos(&location, &dir)),
            Err(_) => Vec::new(),
        };
        self.clients.send(
            client,
            Outbound::NewAgentMade {
                req,
                location: location.clone(),
                path,
                conversation: stamp,
            },
        );
        let items = self.infos_at(&location, entries);
        self.clients
            .send(client, Outbound::Conversations { req: None, items });
    }

    /// after a `rescan` of `location` (its fresh `entries`): each active
    /// folder agent whose package left its microspace is moved or stopped,
    /// now if it is between turns, else once its turn ends
    pub(super) fn moves_seen(&mut self, location: &str, entries: &[Entry]) {
        if self.settings.anonymous {
            return;
        }
        let agents: Vec<(SessionId, String, String)> = self
            .sessions
            .iter()
            .filter(|(_, live)| live.kind == agent::KIND && live.viewing.is_none())
            .filter_map(|(id, live)| {
                let stamp = live
                    .runtime
                    .summary()
                    .and_then(|summary| summary["conversation"].as_str().map(str::to_owned))?;
                Some((id.clone(), live.location.clone(), stamp))
            })
            .collect();
        for (session, home, stamp) in agents {
            // an attach or a detach under way renames the package itself
            if matches!(self.moving.moves.get(&session), Some(Move::Attach(_))) {
                continue;
            }
            match self.whither(&home, &stamp, location, entries) {
                Some(found) => {
                    self.moving.moves.insert(session.clone(), found);
                    self.move_if_idle(&session);
                }
                // a rename waits on its file, not on this scan
                None => {
                    if !matches!(self.moving.moves.get(&session), Some(Move::Rename { .. })) {
                        self.moving.moves.remove(&session);
                    }
                }
            }
        }
    }

    /// where an agent of `home` went: none when its package (or its old
    /// store folder) is still there
    fn whither(&self, home: &str, stamp: &str, rescanned: &str, fresh: &[Entry]) -> Option<Move> {
        // a folder agent's, or a package's (an attached one too: its file
        // moving is `hub::following`'s); never the old store's file agent
        let ours = |entry: &Entry| entry.stamp == stamp && (entry.about.is_none() || entry.package.is_some());
        let still = |entry: &Entry| {
            ours(entry)
                && entry
                    .package
                    .as_ref()
                    .is_none_or(|_| walked::is_dir(&entry.path))
        };
        let (_, home_dir) = self.locate(home).ok()?;
        let home_convos = self.convos(home, &home_dir);
        let at_home = if home == rescanned {
            fresh.to_vec()
        } else {
            conversations::list_in(&home_convos)
        };
        if at_home.iter().any(still) {
            return None;
        }
        // scanned again, in case the list was older than the move
        if home != rescanned && conversations::rescan_in(&home_convos).iter().any(still) {
            return None;
        }
        // the stamps the packages at home gave, for the log
        let seen: Vec<&str> = at_home
            .iter()
            .filter(|entry| entry.package.is_some())
            .map(|entry| entry.stamp.as_str())
            .collect();
        for space in self.microspaces() {
            if space.location == home {
                continue;
            }
            let Ok((location, dir)) = self.locate(&space.location) else {
                continue;
            };
            let convos = self.convos(&location, &dir);
            let there = if location == rescanned {
                fresh.to_vec()
            } else {
                conversations::list_in(&convos)
            };
            let landed = |entries: &[Entry]| {
                entries
                    .iter()
                    .filter(|entry| ours(entry) && walked::is_dir(&entry.path))
                    .find_map(|entry| entry.package.clone())
            };
            let found = landed(&there).or_else(|| {
                conversations::entry_by_stamp(&convos, stamp)
                    .filter(|entry| entry.package.is_some())
                    .and_then(|entry| landed(&[entry]))
            });
            let Some(package) = found else {
                continue;
            };
            let cwd = Path::new(&package)
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned())
                .filter(|parent| !parent.is_empty())
                .unwrap_or_else(|| ".".to_owned());
            tracing::info!(
                "package moved: agent {stamp} of {home} not there (its packages gave {}); found in {location} at {package}",
                seen.join(", ")
            );
            let listed = conversations::list_in(&convos);
            return Some(Move::To {
                rename: conversations::yielded_name(&listed, stamp),
                location,
                dir,
                cwd,
                stamp: stamp.to_owned(),
            });
        }
        tracing::info!(
            "package moved: agent {stamp} of {home}: no package of that stamp in the macrospace (its packages gave {})",
            seen.join(", ")
        );
        Some(Move::Gone)
    }

    /// `found` is what becomes of the agent of `session`, once it is
    /// between turns (now, when it is)
    pub(super) fn move_waits(&mut self, session: &str, found: Move) {
        self.moving.moves.insert(session.to_owned(), found);
        self.move_if_idle(session);
    }

    /// the file of the agent `stamp` is back at `path` before its turn
    /// ended (an undo, a revert): a rename still waiting is dropped; one
    /// already coming down finds its `to` gone at the exit (`renamed_exit`)
    pub(super) fn rename_undone(&mut self, microspace: &str, stamp: &str, path: &str) {
        let Some(session) = self.session_on(microspace, stamp) else {
            return;
        };
        let waits = matches!(
            self.moving.moves.get(&session),
            Some(Move::Rename { stamp: moving, from, .. }) if moving == stamp && from == path
        );
        if waits && self.sessions.get(&session).is_some_and(|live| live.down.is_none()) {
            tracing::info!("{session}'s file is back at {path}: it stays where it is");
            self.moving.moves.remove(&session);
        }
    }

    /// a move waits for the agent's turn to end: at its prompt (or
    /// limited), it comes down now; true when it does
    pub(super) fn move_if_idle(&mut self, session: &str) -> bool {
        let Some(then) = self.moving.moves.get(session).map(|found| match found {
            Move::To { .. } | Move::Rename { .. } | Move::Attach(_) => Then::Restart,
            Move::Gone => Then::Stop,
        }) else {
            return false;
        };
        let Some(live) = self.sessions.get(session) else {
            self.moving.moves.remove(session);
            return false;
        };
        // already coming down: its exit takes the move (`agent_exited`)
        if live.down.is_some() || !self.stop_idle(session) {
            return false;
        }
        tracing::info!("{session}'s package moved: its agent comes down");
        // its mark goes first, so the audit says why (not Stop Now)
        if then == Then::Stop {
            self.stop_now(session, "its package left the macrospace");
        }
        self.folder_agent_down(HARNESS_CLIENT, None, session.to_owned(), then);
        true
    }

    /// a folder agent told to come down has exited, with a move waiting:
    /// true when the move takes it (a restart elsewhere, or a stop)
    pub(super) fn moved_exit(&mut self, session: &str, then: Option<Then>, code: Option<i32>) -> bool {
        let Some(found) = self.moving.moves.remove(session) else {
            return false;
        };
        match (found, then) {
            // The human's stop wins over a move
            (Move::Attach(job), Some(Then::Stop)) => {
                self.attach_dropped(job);
                false
            }
            (_, Some(Then::Stop)) => false,
            (Move::Attach(job), _) => {
                self.attach_exit(session, code, job);
                true
            }
            (Move::Gone, _) => {
                self.end_with(session, EndReason::Stopped, None, Some(code));
                true
            }
            (found @ Move::Rename { .. }, _) => {
                self.renamed_exit(session, code, found);
                true
            }
            (
                Move::To {
                    location,
                    dir,
                    cwd,
                    stamp,
                    rename: _,
                },
                _,
            ) => {
                // the name taken now, not at the rescan
                let convos = self.convos(&location, &dir);
                let rename = conversations::yielded_name(&conversations::rescan_in(&convos), &stamp);
                let Some(name) = rename else {
                    self.restart_to(session, Some(code), false, Some((location, cwd)));
                    return true;
                };
                let tx = self.tx.clone();
                let session = session.to_owned();
                // the old MICA is gone, so the conversation is free to rename
                self.renamer.rename(
                    dir,
                    stamp,
                    name,
                    Box::new(move |result| {
                        let _ = tx.send(HubMsg::MoveRenamed {
                            session,
                            code,
                            result,
                            location,
                            cwd,
                        });
                    }),
                );
                true
            }
        }
    }

    /// the yielding rename is over: the agent starts in its new microspace,
    /// renamed or not
    pub(super) fn move_renamed(
        &mut self,
        session: &str,
        code: Option<i32>,
        result: Renamed,
        place: (String, String),
    ) {
        match result {
            Renamed::Done(_) => {}
            Renamed::Refused(message) | Renamed::Locked(message) => {
                tracing::warn!("{session}'s moved agent kept its name: {message}");
            }
        }
        self.restart_to(session, Some(code), false, Some(place));
    }

    /// MICA's own restart, with a move waiting: the new session starts
    /// where the package is now (`None`: no move, or a stop, carried to the
    /// new session; a rename too, taken at the new session's next exit)
    pub(super) fn moved_place(&mut self, session: &str) -> Option<(String, String)> {
        match self.moving.moves.get(session)? {
            Move::To {
                location, cwd, rename, ..
            } => {
                if rename.is_some() {
                    tracing::info!(
                        "{session} restarted itself while moving: it keeps its name"
                    );
                }
                let place = (location.clone(), cwd.clone());
                self.moving.moves.remove(session);
                Some(place)
            }
            Move::Gone | Move::Rename { .. } | Move::Attach(_) => None,
        }
    }

    /// a session replaced by another: a move still waiting goes with it
    pub(super) fn move_carried(&mut self, old: &str, new: &str) {
        if let Some(found) = self.moving.moves.remove(old) {
            self.moving.moves.insert(new.to_owned(), found);
        }
    }

    /// a session gone: its move with it
    pub(super) fn move_dropped(&mut self, session: &str) {
        if let Some(Move::Attach(job)) = self.moving.moves.remove(session) {
            self.attach_dropped(job);
        }
    }
}
