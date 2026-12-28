//! `relink` of a folder conversation: it becomes a file's conversation
//! (the suite's design repo `docs/file-sessions-design.md`, "Turning a folder session
//! into a file session").
//!
//! - **A session of this harness's on it** is stopped as `stop` does (MICA
//!   ends its turn, and is killed past the stop timeout); once its instances
//!   have exited, MICA's lock is free and nothing writes the conversation
//!   but this
//! - **Then** the link is written (`about` and the index, as for an orphan),
//!   the requester is told `relinked`, and the agent restarts in place, as
//!   an attach does (one-kind-of-agent design, D4): a new agent session on
//!   the same conversation and cwd, with the stopped session's watchers;
//!   MICA finds its file in its package's `about`
//! - **A conversation nobody runs** is linked at once, and no session opens
//! - **The checks** are the caller's (`relink`), all before anything stops:
//!   a refusal changes nothing, and a live session keeps running. Only the
//!   index and the file are checked again here, as they may change while the
//!   session winds down

use std::collections::BTreeSet;
use std::path::PathBuf;

use super::*;
use macroharness_spaces::files;
use macroharness_wire::walked;
use microprotocol::file_session::RelinkReason;

/// a folder conversation, and the file it is to be linked to, checked
pub(super) struct Link {
    pub(super) location: String,
    /// the microspace's directory
    pub(super) dir: PathBuf,
    /// the microspace's conversations directory
    pub(super) convos: PathBuf,
    /// the conversation directory's name
    pub(super) id: String,
    /// its stamp
    pub(super) stamp: String,
    /// the file's path in the microspace, normalised
    pub(super) path: String,
}

/// a link waiting for the instances of the session it stopped to exit
pub(super) struct Pending {
    client: ClientId,
    req: Option<String>,
    link: Link,
    /// the stopped session's watchers
    watchers: BTreeSet<ClientId>,
    /// a session was stopped: the agent restarts in its place
    stopped: bool,
    /// the stopped session's cwd, from the microspace's root
    cwd: Option<String>,
    /// the instances' keys still to exit
    waiting: BTreeSet<String>,
}

impl Hub {
    /// link the folder conversation, stopping `session`, this harness's
    /// session on it, first if there is one
    pub(super) fn adopt(
        &mut self,
        client: ClientId,
        req: Option<String>,
        link: Link,
        session: Option<SessionId>,
    ) {
        let watchers = session
            .as_ref()
            .and_then(|session| self.sessions.get(session))
            .map(|live| live.watchers.clone())
            .unwrap_or_default();
        let cwd = session
            .as_ref()
            .and_then(|session| self.sessions.get(session))
            .and_then(|live| live.cwd.clone());
        if let Some(session) = &session {
            self.end(session, EndReason::Stopped);
        }
        let waiting = self
            .ending
            .keys()
            .filter(|key| {
                let of = key.split('+').next().unwrap_or_default();
                session.as_deref() == Some(of)
            })
            .cloned()
            .collect();
        self.adopt_ops.push(Pending {
            client,
            req,
            link,
            watchers,
            stopped: session.is_some(),
            cwd,
            waiting,
        });
        self.adopt_gone("");
    }

    /// an ending instance has exited (`key`): each link waiting on no other
    /// goes ahead
    pub(super) fn adopt_gone(&mut self, key: &str) {
        if self.adopt_ops.is_empty() {
            return;
        }
        for op in &mut self.adopt_ops {
            op.waiting.remove(key);
        }
        let (ready, waiting): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.adopt_ops)
            .into_iter()
            .partition(|op| op.waiting.is_empty());
        self.adopt_ops = waiting;
        for op in ready {
            self.adopt_finish(op);
        }
    }

    /// the session is gone: the link is written, the requester told, and
    /// the agent restarts on the conversation, now attached
    fn adopt_finish(&mut self, op: Pending) {
        let Pending {
            client,
            req,
            link,
            watchers,
            stopped,
            cwd,
            ..
        } = op;
        let taken = files::load_index(&link.convos)
            .files
            .get(&link.path)
            .is_some_and(|held| *held != link.stamp);
        // the folder session is gone by now if one was stopped: say so
        let stopped_note = if stopped {
            "; the folder session was stopped, so reopen it from its row"
        } else {
            ""
        };
        let has_one = || {
            format!(
                "{} has a conversation now; open that session instead{stopped_note}",
                link.path
            )
        };
        let refusal = if taken {
            Some((RelinkReason::FileHasConversation, has_one()))
        } else if !walked::is_file(&link.dir.join(&link.path)) {
            Some((
                RelinkReason::NotAFile,
                format!("{} is not a file now{stopped_note}", link.path),
            ))
        } else {
            None
        };
        if let Some((reason, message)) = refusal {
            self.clients
                .send(client, Outbound::refused(req, reason, message));
            return;
        }
        let taken = Outbound::refused(req.clone(), RelinkReason::FileHasConversation, has_one());
        if let Err(out) = self.link_now(client, req, &link, None, taken) {
            self.clients.send(client, out);
            return;
        }
        if stopped {
            self.adopt_restart(client, &link, cwd, watchers);
        }
    }

    /// the agent, restarted in the stopped session's place, on the same
    /// conversation and cwd: the requester starts it, and its other
    /// watchers are attached; MICA reads its file from the package
    fn adopt_restart(
        &mut self,
        client: ClientId,
        link: &Link,
        cwd: Option<String>,
        watchers: BTreeSet<ClientId>,
    ) {
        let mut payload = serde_json::json!({ "conversation": link.stamp });
        if let Some(cwd) = cwd {
            payload["cwd"] = cwd.into();
        }
        let stamp = Some(link.stamp.as_str());
        let opened =
            self.start_session_on(client, None, agent::KIND, &link.location, &payload, stamp);
        let session = match opened {
            Ok(session) => session,
            Err(out) => return self.clients.send(client, out),
        };
        for watcher in watchers.into_iter().filter(|&other| other != client) {
            if !self.clients.0.contains_key(&watcher) {
                continue;
            }
            if let Some(live) = self.sessions.get_mut(&session) {
                live.watchers.insert(watcher);
            }
            self.catch_up(watcher, None, &session);
        }
    }
}
