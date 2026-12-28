//! The hub's scratch requests (fx-microprotocol's docs/scratch.md):
//! `scratch-new` starts a new agent in the one scratch microspace (made on
//! first use);
//! `scratch-note-new` makes a note in its `notes/` and opens an editor on
//! it, and an empty note with no conversation is deleted as its editor
//! exits, and at the start;
//! the older scratch folders are merged into it at the start, before the
//! viewers reopen and the notes are swept (`merge_scratch`). Each answer
//! goes to the requester; every client gets `microspaces-changed` first, so
//! the row is there when the answer comes.
//!
//! A harness rooted at the scratch macrospace itself (a window of its own
//! for it) serves it as any macrospace: relative locations, the walk's rows,
//! and no scratch rows of the hub's own, which would list each one twice.

use std::path::{Path, PathBuf};

use microprotocol::scratch::Refusal;

use super::*;
use macroharness_spaces::scratch;
use macroharness_wire::walked;

fn refused(req: Option<String>, reason: Refusal, message: impl Into<String>) -> Outbound {
    Outbound::ScratchRefused {
        req,
        reason,
        message: message.into(),
    }
}

/// the real path the no-follow walk reaches for `path` (no agent's link
/// followed); the path as given when it can't. The fallback only names a
/// location (to compare or report it): nothing is opened through it, and
/// every open walks again, refusing a link
fn real(path: &Path) -> PathBuf {
    walked::real(path).unwrap_or_else(|_| path.to_path_buf())
}

/// a start folder's real path (a link on the way to it resolved once); the
/// path as given when it can't be opened
fn start(path: &Path) -> PathBuf {
    walked::root(path).map_or_else(|_| path.to_path_buf(), |dir| dir.path().to_path_buf())
}

impl Hub {
    /// whether this harness is rooted at the scratch macrospace itself
    pub(super) fn scratch_is_root(&self) -> bool {
        !self.settings.anonymous && scratch::is_root(&self.settings.scratch, &self.settings.root)
    }

    /// the scratch microspace holding `path`, as the hub's own scratch
    /// handling has it: none when rooted at the scratch macrospace, where
    /// they are the root's microspaces like any other
    pub(super) fn scratch_microspace_of(&self, path: &Path) -> Option<PathBuf> {
        if self.scratch_is_root() {
            return None;
        }
        scratch::microspace_of(&self.settings.scratch, path)
    }

    /// in a harness rooted at the scratch macrospace: a location, absolute
    /// or relative, as the relative one and its directory
    pub(super) fn rooted_location(&self, location: &str) -> Result<(String, PathBuf), String> {
        let root = &self.settings.root;
        let normal = if Path::new(location).is_absolute() {
            workdir::relative(&start(root), &real(Path::new(location)))
        } else {
            workdir::normalise(location)
        }
        .ok_or_else(|| format!("location {location:?} is not a folder within the macrospace"))?;
        let dir = workdir::resolve(root, &normal);
        if let Some(link) = walked::through_link(&dir) {
            return Err(format!("location {location:?} is outside the macrospace: {link}"));
        }
        Ok((normal, dir))
    }

    /// a location in a scratch microspace (it, or a folder in it): its
    /// location and directory, both its absolute, link-free path. None: not
    /// a scratch location (or, rooted at the scratch macrospace, none is:
    /// they are the root's own)
    pub(super) fn scratch_location(&self, location: &str) -> Option<(String, PathBuf)> {
        if self.scratch_is_root() {
            return None;
        }
        let path = Path::new(location);
        scratch::microspace_of(&self.settings.scratch, path)?;
        let dir = real(path);
        Some((dir.display().to_string(), dir))
    }

    /// `scratch-new`: a new agent in the one scratch microspace (made on
    /// first use), named `name` if given, the requester its first watcher
    pub(super) fn scratch_new(
        &mut self,
        client: ClientId,
        req: Option<String>,
        name: Option<&str>,
    ) -> Handled {
        let dir = scratch::open(&self.settings.scratch, name)
            .map_err(|(reason, message)| refused(req.clone(), reason, message))?;
        let start = match name.map(str::trim).filter(|name| !name.is_empty()) {
            Some(name) => serde_json::json!({ "name": name }),
            None => Value::Null,
        };
        let dir = real(&dir);
        let name = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let at = dir.display().to_string();
        let (session, location, greeting) =
            match self.spawn_session(Some(client), agent::KIND, &at, &start) {
                Ok(Spawned::New {
                    session,
                    location,
                    greeting,
                }) => (session, location, greeting),
                Ok(Spawned::Running(_)) => unreachable!("an agent session is always new"),
                Err(message) => {
                    self.microspaces_changed();
                    return Err(refused(
                        req,
                        Refusal::Failed,
                        format!("{at} is there, but its new agent didn't start: {message}"),
                    ));
                }
            };
        self.microspaces_changed();
        self.clients.send(
            client,
            Outbound::ScratchMade {
                req,
                location,
                name,
                session: session.clone(),
            },
        );
        self.announce_started(&session);
        for delivery in greeting {
            if delivery.to.includes(client) {
                let payload = delivery.payload;
                let session = session.clone();
                self.clients
                    .send(client, Outbound::Event { session, payload });
            }
        }
        Ok(())
    }

    /// `scratch-note-new`: a new, empty note in the one scratch microspace's
    /// `notes/` (it made first if need be), and an editor session on it, the
    /// requester its first watcher; answered `scratch-note-made`
    pub(super) fn scratch_note_new(&mut self, client: ClientId, req: Option<String>) -> Handled {
        let file = scratch::new_note(&self.settings.scratch)
            .map_err(|(reason, message)| refused(req.clone(), reason, message))?;
        let file = real(&file);
        let microspace = file
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let at = microspace.display().to_string();
        let path = viewer::relative(&microspace, &file).unwrap_or_default();
        let start = serde_json::json!({ "path": path });
        let (session, greeting) = match self.spawn_session(Some(client), editor::KIND, &at, &start)
        {
            Ok(Spawned::New {
                session, greeting, ..
            }) => (session, greeting),
            Ok(Spawned::Running(_)) => unreachable!("a new note has no editor yet"),
            Err(message) => {
                // (nothing to keep: the note is empty and was never opened)
                let _ = walked::remove(&file);
                return Err(refused(
                    req,
                    Refusal::Failed,
                    format!("the note's editor didn't start: {message}"),
                ));
            }
        };
        self.remember();
        self.microspaces_changed();
        self.clients.send(
            client,
            Outbound::ScratchNoteMade {
                req,
                path: file.display().to_string(),
                location: at,
                id: session.clone(),
            },
        );
        self.announce_started(&session);
        for delivery in greeting {
            if delivery.to.includes(client) {
                let payload = delivery.payload;
                let session = session.clone();
                self.clients
                    .send(client, Outbound::Event { session, payload });
            }
        }
        Ok(())
    }

    /// an editor session is ending (its instance's `key`): a scratch note's
    /// is followed, so the note can be discarded once the editor has exited
    /// (its last save in); one with an agent running on it (`talked`: its
    /// package may not be written yet), or with an agent's package beside
    /// it, never is
    pub(super) fn note_closing(&mut self, key: &str, kind: &str, file: &Path, talked: bool) {
        if kind == editor::KIND && !talked && scratch::is_note(&self.settings.scratch, file) {
            self.closing_notes.insert(key.into(), file.to_path_buf());
        }
    }

    /// an ending instance has exited (`key`): a scratch note it had open is
    /// deleted if it is empty and has no conversation, unless another
    /// session of this harness has it open
    pub(super) fn note_gone(&mut self, key: &str) {
        let Some(file) = self.closing_notes.remove(key) else {
            return;
        };
        let open = self.sessions.values().any(|live| {
            live.viewing
                .as_ref()
                .is_some_and(|viewing| viewing.file == file)
        });
        if !open && scratch::discard_if_empty(&self.settings.scratch, &file) {
            self.microspaces_changed();
        }
    }

    /// at the start: the older scratch folders merged into the one
    /// `scratch/` (`scratch::merge_older`), each outcome logged
    pub(super) fn merge_scratch(&mut self) {
        let merged = scratch::merge_older(&self.settings.scratch, self.trasher.as_mut());
        for merge in &merged {
            tracing::info!("{merge}");
        }
        if merged.iter().any(scratch::Merge::changed) {
            self.microspaces_changed();
        }
    }

    /// at the start: the empty notes no editor of this harness has open
    /// (one left by a crash), with no conversation, deleted
    pub(super) fn sweep_notes(&mut self) {
        let open: Vec<PathBuf> = self
            .sessions
            .values()
            .filter_map(|live| live.viewing.as_ref().map(|viewing| viewing.file.clone()))
            .collect();
        for file in scratch::sweep_empty_notes(&self.settings.scratch, &open) {
            tracing::info!(
                "an empty scratch note deleted: {}",
                file.display()
            );
        }
    }
}
