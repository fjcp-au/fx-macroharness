//! Files through the hub: a viewer or editor session is a view of its file,
//! with no MICA of its own (the one-kind-of-agent design); an agent attached
//! to the file (its package's `about`) is an agent session like any other.
//!
//! - **View frames:** an attached agent's `view-input` goes to the editor
//!   session open on its file as one more watcher's frame (`CONVERSATION`,
//!   the origin marked by the editor's runtime); every frame the editor
//!   sends that watcher (every watcher's, and the answers to its own) goes
//!   to each agent attached to the file as `view-event`. With no editor
//!   open, or a frame the editor refuses, the agent gets a `diagnostic`
//!   with its frame's tag, so its tool fails rather than waits. A viewer
//!   takes no frames
//! - **An editor open:** an agent learns of it from an `editor-refresh`
//!   the harness asks for it (its answer is the agent's), when the editor
//!   opens on its file, when the agent's file is first known, and at its
//!   MICA's new hello after a `/restart` (the frames sent meanwhile are
//!   dropped: they were the old process's)
//! - **Moves:** an attached agent's own `file-moved`, and a file found
//!   elsewhere by its identity or content hash (`follow_files`, `repair`):
//!   the index's entry moves, and an open view follows: an editor's process
//!   is told (`editor-retarget`), keeping its text and undo; a viewer is
//!   restarted on the new path in the same session. A file missing past
//!   the grace and found nowhere orphans its conversation
//! - **Relink:** a conversation linked to a file, from a front end: an
//!   orphan, or a folder's (`adopt`), refused with a reason
//!   (fx-microprotocol's `RelinkReason`); with a directory, a folder
//!   conversation's `cwd` (see `repairing`)

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use microprotocol::file_session::{About, RelinkReason};
use microprotocol_util::workdir;
use serde_json::{json, Value};

use super::adopt::Link;
use super::{Handled, Hub, HubMsg, Session};
use macroharness_sessions::{agent, editor, viewer};
use macroharness_spaces::conversations;
use macroharness_spaces::files;
use macroharness_spaces::microspaces;
use macroharness_spaces::repair::{self, Ladder};
use macroharness_wire::kind::{ClientId, CONVERSATION};
use macroharness_wire::walked;
use macroharness_wire::wire::{EndReason, Outbound, SessionId};

/// the file an agent session has attached, as its path from the microspace
/// root: its package's folder joined with `about`; none for an agent with no
/// file, one whose file is lost, or one still in the old store
pub(super) fn attached_file(live: &Session) -> Option<String> {
    if live.kind != agent::KIND || live.viewing.is_some() {
        return None;
    }
    let (_, fields) = live.agent_fields.as_ref()?;
    if fields.lost {
        return None;
    }
    let about = fields.about.as_deref()?;
    let package = fields.package.as_deref()?;
    let folder = Path::new(package).parent().unwrap_or(Path::new(""));
    workdir::normalise(folder.join(about).to_str()?)
}

impl Hub {
    /// a microspace's root and its conversations directory, from its
    /// location
    pub(super) fn microspace_dirs(&self, microspace: &str) -> Option<(PathBuf, PathBuf)> {
        let (location, dir) = self.locate(microspace).ok()?;
        let convos = self.convos(&location, &dir);
        Some((dir, convos))
    }

    /// the file sessions open on `path` in `microspace`
    pub(super) fn sessions_on(&self, microspace: &str, path: &str) -> Vec<SessionId> {
        self.sessions
            .iter()
            .filter(|(_, live)| {
                live.viewing
                    .as_ref()
                    .is_some_and(|viewing| viewing.microspace == microspace && viewing.path == path)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// the editor session open on `path` in `microspace`, if any
    fn editor_on(&self, microspace: &str, path: &str) -> Option<SessionId> {
        self.sessions_on(microspace, path)
            .into_iter()
            .find(|id| self.sessions[id].kind == editor::KIND)
    }

    /// the agent sessions attached to `path` in `microspace`
    pub(super) fn agents_on(&self, microspace: &str, path: &str) -> Vec<SessionId> {
        self.sessions
            .iter()
            .filter(|(_, live)| {
                live.location == microspace && attached_file(live).as_deref() == Some(path)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn tell_watchers(
        &mut self,
        session: &str,
        resolved: Option<(String, macroharness_wire::kind::Route)>,
        deliveries: Vec<macroharness_wire::kind::Delivery>,
    ) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        if let Some((gate, to)) = resolved {
            let out = Outbound::GateResolved {
                session: session.into(),
                gate,
            };
            self.clients.send_route(&live.watchers, &to, &out);
        }
        for delivery in deliveries {
            let out = Outbound::Event {
                session: session.into(),
                payload: delivery.payload,
            };
            self.clients.send_route(&live.watchers, &delivery.to, &out);
        }
        self.refresh(session);
    }

    /// a frame for the editor session `editor`, as the conversation's (its
    /// runtime marks the origin and tags it for the agent); why it was
    /// refused otherwise
    fn send_to_editor(&mut self, editor: &str, frame: &Value) -> Result<(), String> {
        let live = self.sessions.get_mut(editor).expect("found by editor_on");
        let forward = live.runtime.input(CONVERSATION, frame)?;
        if let Some(line) = forward.line {
            live.instance.send(line);
        }
        self.tell_watchers(editor, forward.resolved, forward.deliveries);
        Ok(())
    }

    /// an attached agent's `view-input`: to the editor open on its file;
    /// refused to the agent, with its frame's tag, when none is open or the
    /// editor refuses it (the editor's watchers told of a refusal too)
    pub(super) fn view_input(&mut self, session: &str, payload: &Value) {
        let frame = payload.get("payload").cloned().unwrap_or(Value::Null);
        let editor = self.sessions.get(session).and_then(|live| {
            let path = attached_file(live)?;
            self.editor_on(&live.location, &path)
        });
        let text = match &editor {
            None => "no editor is open on the agent's file".to_owned(),
            Some(editor) => match self.send_to_editor(editor, &frame) {
                Ok(()) => return,
                Err(message) => {
                    let text = format!("the editor refused the agent's frame: {message}");
                    if let Some(live) = self.sessions.get(editor) {
                        let out = Outbound::Diagnostic {
                            session: editor.clone(),
                            text: text.clone(),
                        };
                        self.clients.send_each(&live.watchers, &out);
                    }
                    text
                }
            },
        };
        let mut refusal = json!({"type": "diagnostic", "text": text});
        if let Some(tag) = frame.get("tag").and_then(Value::as_str) {
            refusal["tag"] = tag.into();
        }
        self.view_event(session, &refusal);
    }

    /// a frame of the editor's for an agent session, as `view-event`; none
    /// while its MICA re-executes itself (the frames were the old process's:
    /// the new one is asked for an `editor-refresh` at its hello)
    fn view_event(&mut self, session: &str, frame: &Value) {
        let live = self.sessions.get_mut(session);
        if let Some(live) = live.filter(|live| !live.runtime.restarting()) {
            let line = json!({"type": "view-event", "payload": frame});
            live.instance.send(line.to_string());
        }
    }

    /// the editor session `view`'s frames for the conversation: to every
    /// agent attached to its file (a viewer's go nowhere)
    pub(super) fn view_events(&mut self, view: &str, frames: &[Value]) {
        let Some(viewing) = self
            .sessions
            .get(view)
            .filter(|live| live.kind == editor::KIND)
            .and_then(|live| live.viewing.as_ref())
        else {
            return;
        };
        let (microspace, path) = (viewing.microspace.clone(), viewing.path.clone());
        for agent in self.agents_on(&microspace, &path) {
            for frame in frames {
                self.view_event(&agent, frame);
            }
        }
    }

    /// an editor session opened, an agent's file first known, or its MICA's
    /// new hello after a `/restart`: an attached agent learns the editor is
    /// open from the answer to an `editor-refresh` asked for it (one asked
    /// for all the file's agents)
    pub(super) fn editor_known(&mut self, session: &str) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let editor = match &live.viewing {
            Some(viewing) => {
                let agents = self.agents_on(&viewing.microspace, &viewing.path);
                (live.kind == editor::KIND && !agents.is_empty()).then(|| session.to_owned())
            }
            None => attached_file(live).and_then(|path| self.editor_on(&live.location, &path)),
        };
        if let Some(editor) = editor {
            let refresh = json!({"type": "editor-refresh"});
            if let Err(message) = self.send_to_editor(&editor, &refresh) {
                tracing::warn!("an editor refused its agent's refresh: {message}");
            }
        }
    }

    /// an attached agent moved its file itself (`file-rename`): it has
    /// written `about`; an old store's index entry moves, its fields are
    /// read again (the store scanned afresh: the kept scan has the old
    /// `about`), and the views on the file follow, but only when `from` was
    /// the agent's file (its `about` before, or its old store's entry)
    pub(super) fn moved_itself(&mut self, session: &str, payload: &Value) {
        let text = |field: &str| {
            payload
                .get(field)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let (Some(from), Some(to)) = (text("from"), text("to")) else {
            return;
        };
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let location = live.location.clone();
        // the fields kept are from before the move: its `about` then
        let mut owned = attached_file(live).as_deref() == Some(from.as_str());
        if let Some(stamp) = self.stamp_of(session) {
            if let Some((_, convos)) = self.microspace_dirs(&location) {
                files::update_index(&convos, |edit| {
                    if edit.index.files.get(&from) != Some(&stamp) {
                        return edit.discard();
                    }
                    owned = true;
                    edit.move_kind(&from, &to);
                    edit.index.files.remove(&from);
                    edit.index.files.insert(to.clone(), stamp.clone());
                });
                conversations::rescan_in(&convos);
            }
            self.learn_fields(session, &stamp);
            self.refresh(session);
        }
        if !owned {
            return;
        }
        for view in self.sessions_on(&location, &from) {
            self.restart_view(&view, &to);
        }
    }

    /// the session's file moved to `to` (relative to its microspace's
    /// root): a process that follows a move itself (an editor's) is told;
    /// otherwise a new process shows it, in the same session (the old one
    /// closed without a save, which would write the old path again), and
    /// the watchers get its opening frames. The summary has the new path
    pub(super) fn restart_view(&mut self, session: &str, to: &str) {
        let Some(viewing) = self
            .sessions
            .get(session)
            .and_then(|live| live.viewing.as_ref())
        else {
            return;
        };
        let kind = viewing.kind;
        let restarts = viewing.restarts + 1;
        tracing::info!(
            "viewer {session}: restart {restarts}, {} to {to}",
            viewing.path
        );
        let target = self
            .locate(&viewing.microspace)
            .and_then(|(_, dir)| self.view_target(kind, &dir, &json!({ "path": to })));
        let target = match target {
            Ok(target) => target,
            Err(message) => return self.view_diagnostic(session, &message),
        };
        let live = self.sessions.get_mut(session).expect("just found");
        if let Some(line) = live.runtime.retarget(&target.viewing.path) {
            live.instance.send(line);
            live.location = target.location;
            let viewing = live.viewing.as_mut().expect("a file session");
            viewing.path = target.viewing.path;
            viewing.file = target.viewing.file;
            viewing.remembered = target.viewing.remembered;
            self.remember();
            self.tell_editors();
            self.refresh(session);
            return;
        }
        let toolbox = &self.settings.toolbox;
        let level = self.settings.log_level.as_str();
        let launch = if kind == viewer::KIND {
            viewer::launch(&target.microspace_dir, &target.viewing.path, toolbox, level)
        } else {
            macroharness_sessions::editor::launch(
                &target.microspace_dir,
                &target.viewing.path,
                toolbox,
                level,
            )
        };
        let key = format!("{session}+view{restarts}");
        // its links passed (`hub::fencing`)
        let launch = self.fencing.fence(launch, &key);
        let instance = match self
            .spawner
            .spawn(launch, HubMsg::events(key.clone(), self.tx.clone()))
        {
            Ok(instance) => instance,
            Err(message) => {
                self.fencing.forget(&key);
                self.tell_fenced();
                return self.view_diagnostic(session, &message);
            }
        };
        let live = self.sessions.get_mut(session).expect("just found");
        let old = std::mem::replace(&mut live.instance, instance);
        let old_key = std::mem::replace(&mut live.key, key);
        live.runtime.moved(&target.viewing.path);
        live.location = target.location;
        let viewing = live.viewing.as_mut().expect("a file session");
        viewing.restarts = restarts;
        viewing.path = target.viewing.path;
        viewing.file = target.viewing.file;
        viewing.remembered = target.viewing.remembered;
        self.retire(old_key, old, EndReason::Stopped);
        self.remember();
        self.tell_editors();
        self.tell_fenced();
        self.refresh(session);
    }

    fn view_diagnostic(&self, session: &str, message: &str) {
        if let Some(live) = self.sessions.get(session) {
            let out = Outbound::Diagnostic {
                session: session.into(),
                text: format!("can't follow the file: {message}"),
            };
            self.clients.send_each(&live.watchers, &out);
        }
    }

    /// the microspaces whose files are followed: as the clients were last
    /// told them; before any list, the walk (at the start) or the open
    /// views' and attached agents' alone
    fn followed(&self, starting: bool) -> Vec<String> {
        if let Some(told) = &self.listing.told {
            return told.iter().map(|item| item.location.clone()).collect();
        }
        if starting {
            return self
                .microspaces()
                .into_iter()
                .map(|item| item.location)
                .collect();
        }
        let mut open: Vec<String> = self
            .sessions
            .values()
            .filter_map(|live| match &live.viewing {
                Some(viewing) => Some(viewing.microspace.clone()),
                None => attached_file(live).map(|_| live.location.clone()),
            })
            .collect();
        open.sort();
        open.dedup();
        open
    }

    /// look at every attached package's file (`hub::following`), then at
    /// every file the old store's `files.toml` lists: one back at its path
    /// is linked still (its identity read again); one missing for `grace`
    /// goes down the re-pairing ladder (its identity, then its content), and
    /// is moved to where it is found, or orphaned. One whose agent runs
    /// waits until it stops. With no grace (the harness starting) every
    /// conversation's record of its file or folder is made current first
    pub(super) fn follow_files(&mut self, now: Instant, grace: Duration) {
        let exclude = microspaces::patterns(&self.settings.root, &self.settings.user_config);
        for microspace in self.followed(grace.is_zero()) {
            let Some((dir, convos)) = self.microspace_dirs(&microspace) else {
                continue;
            };
            if grace.is_zero() {
                self.refresh_records(&microspace, &dir, &convos, &exclude);
            }
            let index = if walked::is_file(&files::index_file(&convos)) {
                files::load_old_index(&convos)
            } else {
                Default::default()
            };
            let taken_old = |found: &str| index.files.contains_key(found);
            self.follow_packages(&microspace, &dir, &convos, now, grace, &exclude, &taken_old);
            let attached: Vec<String> = files::attached(&convos)
                .into_iter()
                .map(|package| package.stamp)
                .collect();
            for (path, stamp) in index.files.clone() {
                if attached.contains(&stamp) {
                    continue;
                }
                let key = (microspace.clone(), path.clone());
                let running = self.session_on(&microspace, &stamp).is_some();
                if walked::is_file(&dir.join(&path)) {
                    if self.missing.remove(&key).is_some() && !running {
                        relink_in_place(&dir, &convos, &stamp, &path);
                    }
                    continue;
                }
                let since = *self.missing.entry(key.clone()).or_insert(now);
                if now < since + grace || running {
                    continue;
                }
                self.missing.remove(&key);
                let Some(id) = files::named(&convos, &stamp) else {
                    continue;
                };
                let (file_id, hash) = match files::about(&convos, &id) {
                    About::File { file_id, hash, .. } => (file_id, hash),
                    About::Folder => (None, None),
                };
                let taken = |found: &str| index.files.contains_key(found);
                let found = repair::ladder(
                    &dir,
                    &path,
                    file_id.as_ref(),
                    hash.as_ref(),
                    &exclude,
                    &taken,
                );
                match found {
                    Ladder::Moved(to) => {
                        self.moved_on_disk(&microspace, &dir, &convos, &id, &path, &to);
                    }
                    Ladder::Several(candidates) => {
                        self.orphaned(&microspace, &convos, &id, &path, candidates);
                    }
                    Ladder::Here | Ladder::Gone { .. } => {
                        self.orphaned(&microspace, &convos, &id, &path, Vec::new());
                    }
                }
            }
        }
    }

    /// a file found at `to`, moved from `from` while its agent slept: its
    /// `about` and the index follow, a view open on it follows, and the
    /// conversation's transcript says so (unless a MICA holds it). False
    /// when another conversation has the file at `to`, and this one is
    /// orphaned instead
    pub(super) fn moved_on_disk(
        &mut self,
        microspace: &str,
        dir: &Path,
        convos: &Path,
        id: &str,
        from: &str,
        to: &str,
    ) -> bool {
        let stamp = macroharness_spaces::conversations::stamp(id).to_owned();
        let taken = files::update_index(convos, |edit| {
            if edit.index.files.get(to).is_some_and(|held| *held != stamp) {
                edit.discard();
                return true;
            }
            edit.move_kind(from, to);
            edit.index.files.remove(from);
            edit.index.files.insert(to.into(), stamp);
            false
        });
        if taken {
            // another conversation has the file there: this one is gone
            self.orphaned(microspace, convos, id, from, Vec::new());
            return false;
        }
        if let Err(err) = files::write_about(convos, id, &files::linked(dir, to)) {
            tracing::warn!("can't follow {from} to {to}: {err}");
        }
        self.note_move(convos, id, &format!("The file moved: {from} to {to}"));
        for session in self.sessions_on(microspace, from) {
            self.restart_view(&session, to);
        }
        true
    }

    /// a file gone, and found nowhere: its conversation is orphaned, off
    /// the index; `candidates` are the files a search found that look like
    /// it, none being the one
    pub(super) fn orphaned(
        &mut self,
        _microspace: &str,
        convos: &Path,
        id: &str,
        path: &str,
        candidates: Vec<String>,
    ) {
        files::update_index(convos, |edit| {
            edit.index.files.remove(path);
        });
        if let Err(err) = files::orphan_with(convos, id, candidates) {
            tracing::warn!("can't orphan {id}: {err}");
        }
        // its mail goes to the microspace's recipient now
        if self.settings.mail_prompts {
            self.reroute();
        }
    }

    /// `relink`: a conversation linked to a file of its microspace: an
    /// orphan, or a folder's (which this harness's session on it, if any,
    /// is stopped for, and the file's session opens in its place: see
    /// `adopt`); a file with a conversation already is refused, unless
    /// `replace` for an orphan, which orphans that one (never one running)
    ///
    /// a directory instead of a file, for a folder conversation, is its
    /// `cwd` again (`relink_folder`), refused while anything runs it
    ///
    /// every refusal comes with its reason, before anything changes or stops
    pub(super) fn relink(
        &mut self,
        client: ClientId,
        req: Option<String>,
        conversation: &str,
        location: &str,
        path: &str,
        replace: bool,
    ) -> Handled {
        let refuse =
            |reason: RelinkReason, message: String| Outbound::refused(req.clone(), reason, message);
        let (location, dir) = self
            .locate(location)
            .map_err(|message| refuse(RelinkReason::NotFound, message))?;
        let convos = self.convos(&location, &dir);
        let stamp = conversations::stamp(conversation).to_owned();
        let id = files::named(&convos, &stamp).ok_or_else(|| {
            refuse(
                RelinkReason::NotFound,
                format!("no conversation {conversation} in this microspace"),
            )
        })?;
        let folder = match files::about(&convos, &id) {
            About::File { orphaned: true, .. } => false,
            About::File { .. } => {
                return Err(refuse(
                    RelinkReason::AlreadyAFileConversation,
                    format!("{stamp} is already a file conversation"),
                ))
            }
            About::Folder => true,
        };
        if folder && replace {
            return Err(refuse(
                RelinkReason::ReplaceNotForFolder,
                "a folder conversation is never relinked over another: replace does not apply"
                    .into(),
            ));
        }
        let outside = || {
            refuse(
                RelinkReason::OutsideMicrospace,
                format!("{path} is outside the microspace"),
            )
        };
        let path = workdir::normalise(path).ok_or_else(outside)?;
        let target = dir.join(&path);
        // a link is never followed: one on the way, or at the end, is outside
        let linked = |what: String| refuse(RelinkReason::OutsideMicrospace, format!("{path} is outside the microspace: {what}"));
        match walked::kind(&target) {
            Ok(walked::Kind::Link) => return Err(linked("it is a link".into())),
            Err(err) => {
                if let Some(link) = walked::link_refused(&err) {
                    return Err(linked(format!("{} is a link (to {})", link.path.display(), link.target.display())));
                }
            }
            Ok(_) => {}
        }
        if folder && path != workdir::ROOT && walked::is_dir(&target) {
            let session = self.session_on(&location, &stamp);
            if session.is_some() || conversations::held_in(&convos, &id) {
                return Err(refuse(
                    RelinkReason::HeldElsewhere,
                    format!("{stamp} is in use: close it before its folder changes"),
                ));
            }
            let link = Link {
                location,
                dir,
                convos,
                id,
                stamp,
                path,
            };
            return self.relink_folder(client, req, &link);
        }
        if path == workdir::ROOT || !walked::is_file(&target) {
            return Err(refuse(
                RelinkReason::NotAFile,
                format!("{path} is not a file"),
            ));
        }
        let held = files::load_index(&convos).files.get(&path).cloned();
        if let Some(held) = &held {
            if !replace {
                return Err(refuse(
                    RelinkReason::FileHasConversation,
                    format!(
                        "{path} already has a conversation ({held}); open that session instead"
                    ),
                ));
            }
            if self.session_on(&location, held).is_some() {
                return Err(refuse(
                    RelinkReason::FileHasConversation,
                    format!("{path}'s conversation is running: stop its agent first"),
                ));
            }
        }
        let session = self.session_on(&location, &stamp);
        if session.is_none() && conversations::held_in(&convos, &id) {
            return Err(refuse(
                RelinkReason::HeldElsewhere,
                format!("{stamp} is held by a session this harness does not run"),
            ));
        }
        let package = !folder && !conversations::path_in(&convos, &id).starts_with(&convos);
        let link = Link {
            location,
            dir,
            convos,
            id,
            stamp,
            path,
        };
        // a lost file agent's package moves beside the file chosen
        if package {
            // its own file, back with a new identity, is not another's
            let taken = held
                .as_deref()
                .is_some_and(|held| conversations::stamp(held) != link.stamp);
            return self.reattach_package(client, req, &link, taken, session.is_some());
        }
        if folder {
            self.adopt(client, req, link, session);
            return Ok(());
        }
        let taken = refuse(
            RelinkReason::FileHasConversation,
            format!(
                "{} has a conversation now; open that session instead",
                link.path
            ),
        );
        if let Some(held_id) = held
            .as_ref()
            .and_then(|held| files::named(&link.convos, held))
        {
            files::orphan(&link.convos, &held_id)
                .map_err(|err| Outbound::error(req.clone(), None, err.to_string()))?;
        }
        self.link_now(client, req, &link, held.as_deref(), taken)
    }

    /// a lost file agent (a package) reattached to `link.path`: its package
    /// moves beside the file, renamed `<file>.agent` (`files::attach_package`,
    /// through `write_about`), its stamp, name and conversation kept; refused
    /// while a session runs it, and when the file has an agent already,
    /// whatever `replace` says (a package is never written over another)
    fn reattach_package(
        &mut self,
        client: ClientId,
        req: Option<String>,
        link: &Link,
        held: bool,
        running: bool,
    ) -> Handled {
        let refuse =
            |reason: RelinkReason, message: String| Outbound::refused(req.clone(), reason, message);
        if running {
            return Err(refuse(
                RelinkReason::HeldElsewhere,
                format!("{} is in use: close it before it moves", link.stamp),
            ));
        }
        if held {
            return Err(refuse(
                RelinkReason::FileHasConversation,
                format!(
                    "{} already has an agent; open that session instead",
                    link.path
                ),
            ));
        }
        files::write_about(
            &link.convos,
            &link.id,
            &files::linked(&link.dir, &link.path),
        )
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::AlreadyExists => {
                refuse(RelinkReason::FileHasConversation, err.to_string())
            }
            std::io::ErrorKind::ResourceBusy => refuse(
                RelinkReason::HeldElsewhere,
                format!("{} is held: {err}", link.stamp),
            ),
            std::io::ErrorKind::InvalidInput => refuse(RelinkReason::NotAFile, err.to_string()),
            _ => Outbound::error(
                req.clone(),
                None,
                format!("can't reattach {}: {err}", link.stamp),
            ),
        })?;
        self.clients.send(
            client,
            Outbound::Relinked {
                req,
                conversation: link.stamp.clone(),
                location: link.location.clone(),
                path: link.path.clone(),
            },
        );
        Ok(())
    }

    /// the link written (`about`, and the index, which has the conversation
    /// on no other file), and the requester told; the file's entry is
    /// checked again under the index's lock, and if a conversation other
    /// than this one and `may_hold` (the one a `replace` orphans) has it by
    /// then, as another harness may have done since the caller looked,
    /// nothing is written and `taken` is the answer
    pub(super) fn link_now(
        &mut self,
        client: ClientId,
        req: Option<String>,
        link: &Link,
        may_hold: Option<&str>,
        taken: Outbound,
    ) -> Handled {
        let linked = files::link_file(&link.convos, &link.dir, &link.id, &link.path, may_hold)
            .map_err(|err| {
                Outbound::error(
                    req.clone(),
                    None,
                    format!("can't relink {}: {err}", link.id),
                )
            })?;
        if !linked {
            return Err(taken);
        }
        self.clients.send(
            client,
            Outbound::Relinked {
                req,
                conversation: link.stamp.clone(),
                location: link.location.clone(),
                path: link.path.clone(),
            },
        );
        Ok(())
    }
}

/// the working directory of a file session's shells: the file's directory,
/// as a path under the microspace; the root when the file is at the root, or
/// its directory is gone
pub(super) fn file_cwd(dir: &Path, path: &str) -> String {
    let parent = Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or_default();
    let cwd = workdir::or_root(Some(parent));
    if walked::is_dir(&workdir::resolve(dir, &cwd)) {
        cwd
    } else {
        workdir::or_root(None)
    }
}

/// a file back at its path after it was missing (a `git stash` and back):
/// still linked, its identity read again (a new file has a new one)
fn relink_in_place(dir: &Path, convos: &Path, stamp: &str, path: &str) {
    let Some(id) = files::named(convos, stamp) else {
        return;
    };
    let linked = files::linked(dir, path);
    if files::about(convos, &id) != linked {
        if let Err(err) = files::write_about(convos, &id, &linked) {
            tracing::warn!("can't relink {id}: {err}");
        }
    }
}

/// a viewer's or editor's stderr line (070947): one that parses as a log
/// line goes to the harness's log at its own level, under target `viewer`
/// and with its session, and on to the watchers only at `warning` and
/// above; one that doesn't (a panic, a sandbox message) is logged at
/// `warning` and goes on. `Some`: the text for the watchers
pub(super) fn viewer_stderr(session: &str, text: &str) -> Option<String> {
    let Some((level, rest)) = viewer::parse_log_line(text.trim_end()) else {
        tracing::warn!(target: "viewer", "{session}: {}", text.trim_end());
        return Some(text.to_owned());
    };
    match level {
        "trace" => tracing::trace!(target: "viewer", "{session}: {rest}"),
        "debug" => tracing::debug!(target: "viewer", "{session}: {rest}"),
        "info" => tracing::info!(target: "viewer", "{session}: {rest}"),
        "warning" => tracing::warn!(target: "viewer", "{session}: {rest}"),
        _ => tracing::error!(target: "viewer", "{session}: {rest}"),
    }
    matches!(level, "warning" | "error" | "critical").then(|| text.to_owned())
}

#[cfg(test)]
mod viewer_stderr_tests {
    use super::viewer_stderr;

    const INFO: &str = "2026-12-13T15:00:00.000+08:00 info pid 7 viewer: watcher started";
    const WARNING: &str = "2026-12-13T15:00:00.000+08:00 warning pid 7 viewer: slow look";

    #[test]
    fn an_info_line_reaches_the_log_and_no_watcher() {
        assert_eq!(viewer_stderr("s1", INFO), None);
    }

    #[test]
    fn a_warning_line_reaches_the_watchers_too() {
        assert_eq!(viewer_stderr("s1", WARNING).as_deref(), Some(WARNING));
    }

    #[test]
    fn a_line_that_is_no_log_line_reaches_the_watchers() {
        let panic = "thread 'main' panicked at src/lib.rs:1";
        assert_eq!(viewer_stderr("s1", panic).as_deref(), Some(panic));
    }
}
