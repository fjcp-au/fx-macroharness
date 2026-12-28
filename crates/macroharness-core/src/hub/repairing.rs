//! Re-pairing through the hub (fx-microprotocol's docs/file-sessions.md,
//! "Re-pairing"): a conversation and its file, or its folder, found again
//! after a move.
//!
//! - **Writer:** this harness writes a conversation's `about` hash, `file_id`
//!   (with its volume) and `cwd_id` while no MICA holds the conversation
//!   (its `mica.lock`); a MICA that holds it writes them itself
//! - **At start:** every conversation of every microspace has its record made
//!   current, and a folder conversation whose `cwd` is gone goes down the
//!   folder ladder: its folder's identity pairs it at once, and a match of
//!   names only writes `cwd_proposal`, for the front end to offer
//! - **`editor-saved`:** the save's `sha256` is the file's `hash`
//! - **`repair`:** the ladder again, for an orphan, on a front end's request
//!   (the bounded search by content); `relink` with a directory is what a
//!   front end sends to accept a proposal
//!
//! None of it touches a conversation a session has: a MICA's transcript and
//! `about` are its own while it holds the lock, so the request is refused
//! then (`held-elsewhere`)

use std::ffi::CString;
use std::path::Path;

use microprotocol::file_session::About;
use microprotocol::repair::RepairReason;
use microprotocol_util::workdir;
use serde_json::Value;

use super::adopt::Link;
use super::{Handled, Hub};
use macroharness_spaces::conversations;
use macroharness_spaces::files;
use macroharness_spaces::ident;
use macroharness_spaces::microspaces;
use macroharness_spaces::repair::{self, Folder, Ladder};
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::Outbound;

impl Hub {
    /// one line in a conversation's transcript, in the harness's voice, when
    /// no session holds it (a MICA's transcript is its own)
    pub(super) fn note_move(&self, convos: &Path, id: &str, text: &str) {
        if conversations::held_in(convos, id) {
            return;
        }
        if let Err(err) = files::note(convos, id, text) {
            tracing::warn!("can't note the move in {id}: {err}");
        }
    }

    /// the harness starting, or a microspace new to it: every conversation
    /// no session has gets its record made current: a file's `about` (its
    /// volume and hash), a folder's `cwd_id`; and a folder conversation
    /// whose working directory is gone goes down the folder ladder
    pub(super) fn refresh_records(
        &mut self,
        microspace: &str,
        dir: &Path,
        convos: &Path,
        exclude: &[CString],
    ) {
        for entry in conversations::list_in(convos) {
            if self.session_on(microspace, &entry.stamp).is_some()
                || conversations::held_in(convos, &entry.id)
            {
                continue;
            }
            match files::about(convos, &entry.id) {
                About::File {
                    orphaned: false, ..
                } => {
                    files::refresh(dir, convos, &entry.id);
                }
                About::File { .. } => {}
                About::Folder => self.follow_folder(dir, convos, &entry.id, exclude),
            }
        }
    }

    /// a folder conversation's working directory: recorded while it is
    /// there; paired or proposed anew when it is gone
    fn follow_folder(&mut self, dir: &Path, convos: &Path, id: &str, exclude: &[CString]) {
        let cwd = files::cwd(convos, id);
        if cwd == workdir::ROOT || macroharness_wire::walked::is_dir(&dir.join(&cwd)) {
            files::record_cwd(dir, convos, id);
            return;
        }
        let Some(record) = files::cwd_id(convos, id) else {
            return;
        };
        match repair::folder_ladder(dir, &cwd, &record, exclude) {
            Folder::Paired(to) => {
                self.pair_folder(dir, convos, id, &cwd, &to);
            }
            Folder::Proposed(to) => {
                if files::cwd_proposal(convos, id).is_some_and(|found| found.path == to) {
                    return;
                }
                if let Err(err) = files::propose_cwd(convos, id, &to) {
                    tracing::warn!("can't propose {to} for {id}: {err}");
                }
            }
            Folder::Here | Folder::Nothing => {}
        }
    }

    /// a folder conversation's working directory is `to` now, not `from`
    fn pair_folder(&self, dir: &Path, convos: &Path, id: &str, from: &str, to: &str) -> bool {
        if let Err(err) = files::move_cwd(dir, convos, id, to) {
            tracing::warn!("can't follow {from} to {to}: {err}");
            return false;
        }
        self.note_move(convos, id, &format!("The folder moved: {from} to {to}"));
        true
    }

    /// `relink` of a folder conversation with a directory: its working
    /// directory is the folder from now on, any proposal dropped
    pub(super) fn relink_folder(
        &mut self,
        client: ClientId,
        req: Option<String>,
        link: &Link,
    ) -> Handled {
        let old = files::cwd(&link.convos, &link.id);
        files::move_cwd(&link.dir, &link.convos, &link.id, &link.path).map_err(|err| {
            Outbound::error(
                req.clone(),
                None,
                format!("can't relink {}: {err}", link.id),
            )
        })?;
        if old != link.path {
            let text = format!("The folder moved: {old} to {}", link.path);
            self.note_move(&link.convos, &link.id, &text);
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

    /// `repair`: the ladder again for a conversation that lost its file (an
    /// orphan) or its folder, on a front end's request. A re-pair is
    /// answered `relinked`; every refusal comes with its reason, and a
    /// conversation a session has is left alone
    pub(super) fn repair(
        &mut self,
        client: ClientId,
        req: Option<String>,
        conversation: &str,
        location: &str,
    ) -> Handled {
        let refuse =
            |reason: RepairReason, message: String| Outbound::refused(req.clone(), reason, message);
        let (location, dir) = self
            .locate(location)
            .map_err(|message| refuse(RepairReason::NotFound, message))?;
        let convos = self.convos(&location, &dir);
        let stamp = conversations::stamp(conversation).to_owned();
        let id = files::named(&convos, &stamp).ok_or_else(|| {
            refuse(
                RepairReason::NotFound,
                format!("no conversation {conversation} in this microspace"),
            )
        })?;
        if self.session_on(&location, &stamp).is_some() || conversations::held_in(&convos, &id) {
            return Err(refuse(
                RepairReason::HeldElsewhere,
                format!("{stamp} is in use: close it before it is repaired"),
            ));
        }
        let exclude = microspaces::patterns(&self.settings.root, &self.settings.user_config);
        let (old, file_id, hash) = match files::about(&convos, &id) {
            About::Folder => {
                return self.repair_folder(client, req, &location, &dir, &convos, &id, &exclude);
            }
            About::File {
                orphaned: false, ..
            } => {
                return Err(refuse(
                    RepairReason::NotAnOrphan,
                    format!("{stamp}'s file is linked: nothing to repair"),
                ));
            }
            About::File {
                path,
                file_id,
                hash,
                ..
            } => (path, file_id, hash),
        };
        let index = files::load_index(&convos);
        let taken = |found: &str| index.files.contains_key(found);
        let to = match repair::ladder(
            &dir,
            &old,
            file_id.as_ref(),
            hash.as_ref(),
            &exclude,
            &taken,
        ) {
            Ladder::Here => old.clone(),
            Ladder::Moved(to) => to,
            Ladder::Several(candidates) => {
                let message = format!(
                    "{} files fit {old}: {}",
                    candidates.len(),
                    candidates.join(", ")
                );
                if let Err(err) = files::orphan_with(&convos, &id, candidates) {
                    tracing::warn!("can't note the candidates for {id}: {err}");
                }
                return Err(refuse(RepairReason::SeveralMatches, message));
            }
            Ladder::Gone { limited: true } => {
                return Err(refuse(
                    RepairReason::SearchLimit,
                    format!(
                        "the search for {old} stopped at its limits before it looked everywhere"
                    ),
                ));
            }
            Ladder::Gone { limited: false } => {
                return Err(refuse(
                    RepairReason::NoMatch,
                    format!("nothing in the microspace matches {old}"),
                ));
            }
        };
        let has_one = || {
            refuse(
                RepairReason::NoMatch,
                format!("{to} fits {old}, but it has a conversation already"),
            )
        };
        if index.files.get(&to).is_some_and(|held| *held != stamp) {
            return Err(has_one());
        }
        let taken = has_one();
        let link = Link {
            location,
            dir,
            convos,
            id,
            stamp,
            path: to.clone(),
        };
        self.link_now(client, req, &link, None, taken)?;
        if to != old {
            self.note_move(
                &link.convos,
                &link.id,
                &format!("The file moved: {old} to {to}"),
            );
        }
        Ok(())
    }

    /// `repair` of a folder conversation: its working directory found by the
    /// folder's identity is paired (`relinked`); one found by its names is
    /// proposed and refused (`proposed`); nothing is `no-match`
    #[allow(clippy::too_many_arguments)]
    fn repair_folder(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
        dir: &Path,
        convos: &Path,
        id: &str,
        exclude: &[CString],
    ) -> Handled {
        let refuse =
            |reason: RepairReason, message: String| Outbound::refused(req.clone(), reason, message);
        let cwd = files::cwd(convos, id);
        if cwd == workdir::ROOT {
            return Err(refuse(
                RepairReason::NotAnOrphan,
                "its working directory is the microspace's root".into(),
            ));
        }
        let Some(record) = files::cwd_id(convos, id) else {
            return Err(refuse(
                RepairReason::NoMatch,
                format!("no record was kept of {cwd} to find it by"),
            ));
        };
        match repair::folder_ladder(dir, &cwd, &record, exclude) {
            Folder::Here => Err(refuse(
                RepairReason::NotAnOrphan,
                format!("{cwd} is there: nothing to repair"),
            )),
            Folder::Paired(to) => {
                if !self.pair_folder(dir, convos, id, &cwd, &to) {
                    return Err(Outbound::error(
                        req.clone(),
                        None,
                        format!("can't move {id} to {to}"),
                    ));
                }
                self.clients.send(
                    client,
                    Outbound::Relinked {
                        req,
                        conversation: conversations::stamp(id).to_owned(),
                        location: location.into(),
                        path: to,
                    },
                );
                Ok(())
            }
            Folder::Proposed(to) => {
                if let Err(err) = files::propose_cwd(convos, id, &to) {
                    tracing::warn!("can't propose {to} for {id}: {err}");
                }
                Err(refuse(
                    RepairReason::Proposed,
                    format!("{to} looks like {cwd}, but it is only a guess"),
                ))
            }
            Folder::Nothing => Err(refuse(
                RepairReason::NoMatch,
                format!("no folder fits {cwd}"),
            )),
        }
    }

    /// an editor session's `editor-saved`: its `sha256` (and the file's size
    /// and time) is the hash of the file's conversation, while no MICA has
    /// the conversation
    pub(super) fn editor_saved(&mut self, session: &str, payload: &Value) {
        let Some(sha256) = payload.get("sha256").and_then(Value::as_str) else {
            return;
        };
        let Some(viewing) = self
            .sessions
            .get(session)
            .and_then(|live| live.viewing.as_ref())
        else {
            return;
        };
        let (microspace, path) = (viewing.microspace.clone(), viewing.path.clone());
        if !self.agents_on(&microspace, &path).is_empty() {
            return;
        }
        let Some((dir, convos)) = self.microspace_dirs(&microspace) else {
            return;
        };
        let linked = conversations::files_list(&dir)
            .into_iter()
            .find(|(_, file)| *file == path);
        let Some((entry, _)) = linked else {
            return;
        };
        let Some(id) = files::named(&convos, &entry.stamp) else {
            return;
        };
        if conversations::held_in(&convos, &id) {
            return;
        }
        if let Some(hash) = ident::hash_with(&dir.join(&path), sha256) {
            files::record_hash(&convos, &id, hash);
        }
    }
}
