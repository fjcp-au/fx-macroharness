//! `archive-conversation`: an inactive agent is archived by MICA's own
//! `--archive-agent` (`convo_archive`), never by the harness. The answer,
//! `conversation-archived` or an `error`, goes to the requester alone.
//!
//! - **Refused here:** one this harness runs ("stop it first"), one another
//!   harness runs, a copy (MICA archives by name, and the copy shares its
//!   stamp), one being deleted, renamed or archived already
//! - **While MICA's command runs** the agent is marked being archived: a
//!   start on it is refused (`archiving_refusal`), so no session takes it as
//!   it moves
//! - **`by`:** `human` for this request (the menu); the timer
//!   (`hub::auto_archive`) passes `auto`, and its answer is only logged;
//!   so does the archive of a scratch agent never typed in
//!   (`hub::scratch_agents`); an agent's own line (`hub::archive_line`)
//!   passes the caller's `CODE/STAMP`

use std::path::PathBuf;

use super::*;
use macroharness_spaces::convo_archive::{Archived, Refused};
use macroharness_spaces::convo_delete;

/// who asked for a request's archive
pub(super) const BY_HUMAN: &str = microprotocol::agents::STARTER_FELIX;
/// who asked for the timer's (`hub::auto_archive`)
pub(super) const BY_AUTO: &str = "auto";

/// the agents being archived, each `(location, id, stamp)`
pub(super) type Archiving = BTreeSet<(String, String, String)>;

/// the archives that wait for a stopped agent's session to end (an agent's
/// line), by that session: its microspace's directory, and the reply
pub(super) type AfterStop = BTreeMap<SessionId, (PathBuf, ArchiveReply)>;

/// an agent's `archive-conversation` line: who is answered, and what the
/// answer says
#[derive(Debug)]
pub(super) struct LineReply {
    pub(super) session: SessionId,
    pub(super) req: String,
    pub(super) address: String,
    /// the caller's `CODE/STAMP`: the archive's `by`
    pub(super) by: String,
    /// the agent's session ended for this archive: a failed one leaves the
    /// agent stopped
    pub(super) ended: bool,
    /// its own kept mail archived with it
    pub(super) kept: usize,
    /// the mail it never handled, routed on to the recipient
    pub(super) waiting: usize,
    /// the mail recipient's address, if the microspace has one
    pub(super) to: Option<String>,
}

/// who is told when MICA's command is over
#[derive(Debug)]
pub struct ArchiveReply {
    /// none for the timer's
    client: Option<ClientId>,
    req: Option<String>,
    pub(super) location: String,
    /// the id the hub resolved
    pub(super) id: String,
    pub(super) stamp: String,
    /// a scratch agent never typed in (`hub::scratch_agents`), not the
    /// timer's
    scratch: bool,
    /// an agent's line, not a client's request
    pub(super) line: Option<LineReply>,
}

impl ArchiveReply {
    /// the timer's: no one to answer
    pub(super) fn auto(location: String, id: String, stamp: String) -> Self {
        Self {
            client: None,
            req: None,
            location,
            id,
            stamp,
            scratch: false,
            line: None,
        }
    }

    /// an agent's line's: answered to its session
    pub(super) fn line(location: String, id: String, stamp: String, line: LineReply) -> Self {
        Self {
            line: Some(line),
            ..Self::auto(location, id, stamp)
        }
    }

    /// a scratch agent's, never typed in: no one to answer
    pub(super) fn scratch(location: String, id: String, stamp: String) -> Self {
        Self {
            scratch: true,
            ..Self::auto(location, id, stamp)
        }
    }

    /// its mark in `Hub::archiving`
    pub(super) fn mark(&self) -> (String, String, String) {
        (self.location.clone(), self.id.clone(), self.stamp.clone())
    }
}

impl Hub {
    pub(super) fn archive_conversation(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
        conversation: &str,
    ) -> Handled {
        let fail =
            |req: &Option<String>, message: String| Outbound::error(req.clone(), None, message);
        let (location, dir) = self
            .locate(location)
            .map_err(|message| fail(&req, message))?;
        if !walked::is_dir(&dir.join(".microspace")) {
            return Err(fail(&req, format!("{location} is not a microspace")));
        }
        let convos = self.convos(&location, &dir);
        let id =
            convo_delete::resolve(&convos, conversation).map_err(|message| fail(&req, message))?;
        let stamp = self
            .archive_refusal(&location, &convos, &id)
            .map_err(|message| fail(&req, message))?;
        let reply = ArchiveReply {
            client: Some(client),
            req,
            location,
            id,
            stamp,
            scratch: false,
            line: None,
        };
        self.archive_run(dir, reply, BY_HUMAN);
        Ok(())
    }

    /// why the agent `id` can't be archived now; else its stamp
    pub(super) fn archive_refusal(
        &self,
        location: &str,
        convos: &std::path::Path,
        id: &str,
    ) -> Result<String, String> {
        self.archive_refusal_with(location, convos, id, false)
    }

    /// `archive_refusal`; with `ours` the agent's own session here (a
    /// stopped one, to be ended for the archive) isn't a refusal, nor is the
    /// lock it holds
    pub(super) fn archive_refusal_with(
        &self,
        location: &str,
        convos: &std::path::Path,
        id: &str,
        ours: bool,
    ) -> Result<String, String> {
        // a copy shares its stamp with another: archiving by its name is
        // safe, but whatever the harness keeps by stamp is the other's
        if conversations::is_copy(convos, id) {
            return Err(format!(
                "{id} is a copy (another agent has its stamp): make a new agent from it, or move it to the Bin"
            ));
        }
        let stamp = conversations::stamp_in(convos, id);
        if self.deleting_now(location, id) {
            return Err(format!("{id} is being moved to the Bin"));
        }
        if self.renaming(location, &stamp) {
            return Err(format!("{id} is being renamed"));
        }
        if self.archiving_now(location, id) {
            return Err(format!("{id} is being archived"));
        }
        let here = self.session_on(location, &stamp).is_some();
        if here && !ours {
            return Err(format!("{id} is running here: stop it first"));
        }
        if !here && conversations::held_in(convos, id) {
            return Err(format!(
                "conversation {id} is open in a session another harness runs"
            ));
        }
        Ok(stamp)
    }

    /// whether the agent `id` of `location` is being archived
    pub(super) fn archiving_now(&self, location: &str, id: &str) -> bool {
        self.archiving
            .iter()
            .any(|(at, archived, _)| at == location && archived == id)
    }

    /// MICA's command archives it, off the hub's thread; it is marked
    /// being archived until the answer
    pub(super) fn archive_run(&mut self, dir: PathBuf, reply: ArchiveReply, by: &str) {
        self.archiving.insert(reply.mark());
        let id = reply.id.clone();
        let tx = self.tx.clone();
        // off the hub's thread: MICA's command may wait on a lock, or hang
        self.archiver.archive(
            dir,
            id,
            by.to_owned(),
            Box::new(move |result| {
                let _ = tx.send(HubMsg::Archived { result, reply });
            }),
        );
    }

    /// MICA's command is over: the mark goes, and the requester is told
    pub(super) fn convo_archived(&mut self, result: Result<Archived, Refused>, reply: ArchiveReply) {
        let ArchiveReply {
            client,
            req,
            location,
            id,
            stamp,
            scratch,
            line,
        } = reply;
        self.archiving
            .remove(&(location.clone(), id.clone(), stamp.clone()));
        let auto = client.is_none() && !scratch && line.is_none();
        let verdict = result
            .as_ref()
            .map(|done| done.archived.clone())
            .map_err(|refused| refused.message.clone());
        let (at, who) = (location.clone(), stamp.clone());
        if scratch {
            self.scratch_agent_archived(&location, &id, &result);
        } else if auto {
            self.auto_archived(&location, &id, &result);
        }
        let out = match result {
            Ok(done) => {
                self.stop_deleted(&location, &stamp, "its conversation was archived");
                self.schedules_dropped(&location, &stamp);
                // its row goes from the tree
                self.nav_follow();
                if done.mail_recipient_cleared {
                    self.microspaces_changed();
                }
                Outbound::ConversationArchived {
                    req,
                    location,
                    conversation: id,
                    archived: done.archived,
                    mail_recipient_cleared: done.mail_recipient_cleared,
                }
            }
            Err(refused) => Outbound::error(req, None, refused.message),
        };
        if let Some(line) = line {
            let value = serde_json::to_value(&out).unwrap_or_default();
            return self.archive_line_done(line, &at, &who, verdict, value);
        }
        if let Some(client) = client {
            self.clients.send(client, out);
        }
        // the timer's, or a scratch agent's: its next agent, one at a time
        if scratch {
            self.scratch_agent_next();
        } else if auto {
            self.auto_archive_next();
        }
    }

    /// why an agent start (`payload`'s `conversation`) is refused while
    /// that agent is being archived; none for any other start
    pub(super) fn archiving_refusal(
        &self,
        location: &str,
        dir: &std::path::Path,
        payload: &Value,
    ) -> Option<String> {
        if self.archiving.is_empty() {
            return None;
        }
        let asked = payload.get("conversation").and_then(Value::as_str)?;
        if asked == "-" {
            return None;
        }
        let id = convo_delete::resolve(&self.convos(location, dir), asked).ok()?;
        self.archiving_now(location, &id)
            .then(|| format!("{id} is being archived"))
    }
}
