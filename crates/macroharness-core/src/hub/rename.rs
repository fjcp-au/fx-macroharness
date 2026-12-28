//! `rename-conversation`: a conversation this harness runs is renamed by its
//! own MICA (`rename-agent`, when its `hello` offers it), whose answer,
//! `agent-renamed`, is taken out of the stream; one none runs is renamed by
//! MICA's `--rename-agent`, never by the harness. The answer,
//! `conversation-renamed` or an `error`, goes to the requester.
//!
//! What the harness keeps per agent is keyed by the stamp, which a rename
//! leaves; what still holds the directory name moves in `convo_renamed`,
//! whichever way the rename came (this request, or a `/rename-agent` typed
//! in the transcript, both seen as a `conversation-changed` with the same
//! stamp and a new name).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use microprotocol::ui_events::{Request as AgentRequest, HELLO_FEATURE_RENAME_AGENT};

use super::*;
use macroharness_spaces::convo_delete;
use macroharness_spaces::convo_rename::Renamed;
use macroharness_wire::wire::ConversationRenamed;

/// MICA's refusal when it can't rename while it runs
pub(super) const TOO_OLD: &str =
    "this agent's MICA is too old to rename while active; stop it, then rename";

/// a file agent is named by its file
const FILE_AGENT: &str = "a file agent is named by its file, so it cannot be renamed";

/// the renames under way
#[derive(Default)]
pub(super) struct Renames {
    /// agent sessions whose MICA has said `hello`
    greeted: BTreeSet<SessionId>,
    /// those whose `hello` offers `rename-agent`
    capable: BTreeSet<SessionId>,
    /// renames asked of a live MICA, by the `req` the harness gave it
    asked: BTreeMap<String, Ask>,
    /// renames MICA's command is running, by location and stamp
    running: BTreeSet<(String, String)>,
    /// the last `maha-N` given
    counter: u64,
}

/// a rename and who asked for it
#[derive(Debug, Clone)]
pub(super) struct Ask {
    client: ClientId,
    req: Option<String>,
    location: String,
    /// the conversation's directory name before the rename
    id: String,
    stamp: String,
    name: String,
    /// the session asked, on the live path
    session: Option<SessionId>,
}

/// who is told when MICA's command is over
#[derive(Debug)]
pub struct RenameReply {
    ask: Ask,
    /// already tried again by the live path once
    retried: bool,
}

impl Hub {
    pub(super) fn rename_conversation(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
        conversation: &str,
        name: &str,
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
        // a copy shares its stamp with another package (or an old agent), and
        // MICA renames by stamp: the other would be renamed in its place
        if conversations::is_copy(&convos, &id) {
            return Err(fail(
                &req,
                format!("{id} is a copy (another agent has its stamp): make a new agent from it, or move it to the Bin"),
            ));
        }
        let stamp = conversations::stamp_in(&convos, &id);
        if self.deleting_now(&location, &id) {
            return Err(fail(&req, format!("{id} is being moved to the Bin")));
        }
        if self.renaming(&location, &stamp) {
            return Err(fail(&req, format!("{id} is being renamed")));
        }
        if self.archiving_now(&location, &id) {
            return Err(fail(&req, format!("{id} is being archived")));
        }
        let ask = Ask {
            client,
            req,
            location,
            id,
            stamp,
            name: name.to_owned(),
            session: None,
        };
        if let Some(session) = self.session_on(&ask.location, &ask.stamp) {
            return self
                .rename_live(&session, ask.clone())
                .map_err(|message| fail(&ask.req, message));
        }
        if conversations::held_in(&convos, &ask.id) {
            return Err(fail(
                &ask.req,
                format!(
                    "conversation {} is open in a session another harness runs",
                    ask.id
                ),
            ));
        }
        self.rename_inactive(dir, ask, false);
        Ok(())
    }

    /// whether a rename of the conversation is under way
    pub(super) fn renaming(&self, location: &str, stamp: &str) -> bool {
        self.renames
            .running
            .contains(&(location.to_owned(), stamp.to_owned()))
            || self
                .renames
                .asked
                .values()
                .any(|ask| ask.location == location && ask.stamp == stamp)
    }

    /// the session's MICA renames its own conversation, if it can
    fn rename_live(&mut self, session: &str, mut ask: Ask) -> Result<(), String> {
        let live = self.sessions.get(session).ok_or("the session is gone")?;
        if live.viewing.is_some() {
            return Err(FILE_AGENT.into());
        }
        if live.down.is_some() {
            return Err(format!(
                "{} is stopping or restarting; rename it once it is up",
                ask.id
            ));
        }
        if !self.renames.greeted.contains(session) {
            return Err(format!("{} is starting; rename it once it is up", ask.id));
        }
        if !self.renames.capable.contains(session) {
            return Err(TOO_OLD.into());
        }
        self.renames.counter += 1;
        let ours = format!("maha-{}", self.renames.counter);
        self.tell_agent(
            session,
            &AgentRequest::RenameAgent {
                req: ours.clone(),
                name: ask.name.clone(),
            },
        );
        ask.session = Some(session.into());
        self.renames.asked.insert(ours, ask);
        Ok(())
    }

    /// MICA's command renames a conversation no session runs
    fn rename_inactive(&mut self, dir: PathBuf, ask: Ask, retried: bool) {
        self.renames
            .running
            .insert((ask.location.clone(), ask.stamp.clone()));
        let (stamp, name) = (ask.stamp.clone(), ask.name.clone());
        let reply = RenameReply { ask, retried };
        let tx = self.tx.clone();
        // off the hub's thread: MICA's command may wait on a lock, or hang
        self.renamer.rename(
            dir,
            stamp,
            name,
            Box::new(move |result| {
                let _ = tx.send(HubMsg::Renamed { result, reply });
            }),
        );
    }

    /// MICA's command is over: the requester is told; a conversation that
    /// went live meanwhile is tried once more, by its session
    pub(super) fn convo_rename_done(&mut self, result: Renamed, reply: RenameReply) {
        let RenameReply { ask, retried } = reply;
        self.renames
            .running
            .remove(&(ask.location.clone(), ask.stamp.clone()));
        match result {
            Renamed::Done(renamed) => {
                self.convo_renamed(&ask.location, &ask.stamp, &ask.id, &renamed);
                self.renamed_told(&ask, renamed, false);
            }
            Renamed::Locked(message) => {
                let session = self.session_on(&ask.location, &ask.stamp);
                let outcome = match session {
                    Some(session) if !retried => self.rename_live(&session, ask.clone()),
                    _ => Err(message),
                };
                if let Err(message) = outcome {
                    self.rename_refused(&ask, message);
                }
            }
            Renamed::Refused(message) => self.rename_refused(&ask, message),
        }
    }

    fn renamed_told(&self, ask: &Ask, renamed: String, pending: bool) {
        // a package keeps its id (its place): only its name changes
        let renamed = if conversations::is_package(&ask.id) {
            ask.id.clone()
        } else {
            renamed
        };
        self.clients.send(
            ask.client,
            Outbound::ConversationRenamed(Box::new(ConversationRenamed {
                req: ask.req.clone(),
                location: ask.location.clone(),
                conversation: ask.id.clone(),
                renamed,
                stamp: ask.stamp.clone(),
                pending,
            })),
        );
    }

    fn rename_refused(&self, ask: &Ask, message: String) {
        self.clients
            .send(ask.client, Outbound::error(ask.req.clone(), None, message));
    }

    /// an agent's line: its `hello` says whether it renames while it runs,
    /// and its `agent-renamed` to a rename the harness asked is answered
    /// here, out of the stream; whether the line was taken
    pub(super) fn renames_take(&mut self, session: &str, payload: &Value) -> bool {
        let text = |field: &str| payload.get(field).and_then(Value::as_str).unwrap_or("");
        match text("type") {
            "hello" => {
                let offers = payload
                    .get("features")
                    .and_then(Value::as_array)
                    .is_some_and(|features| {
                        features
                            .iter()
                            .any(|feature| feature.as_str() == Some(HELLO_FEATURE_RENAME_AGENT))
                    });
                self.renames.greeted.insert(session.into());
                if offers {
                    self.renames.capable.insert(session.into());
                } else {
                    self.renames.capable.remove(session);
                }
                false
            }
            "agent-renamed" => {
                let ours = self
                    .renames
                    .asked
                    .get(text("req"))
                    .is_some_and(|ask| ask.session.as_deref() == Some(session));
                if !ours {
                    return false;
                }
                let ask = self.renames.asked.remove(text("req")).expect("just found");
                let flag = |field: &str| payload.get(field).and_then(Value::as_bool) == Some(true);
                if flag("ok") {
                    // the move itself is seen as MICA's `conversation-changed`
                    self.renamed_told(&ask, text("conversation").to_owned(), flag("pending"));
                } else {
                    let detail = match text("detail") {
                        "" => "not renamed".to_owned(),
                        detail => detail.to_owned(),
                    };
                    self.rename_refused(&ask, detail);
                }
                true
            }
            _ => false,
        }
    }

    /// a session is gone: a rename it was asked, and not answered, fails
    pub(super) fn renames_gone(&mut self, session: &str) {
        self.renames.greeted.remove(session);
        self.renames.capable.remove(session);
        let (gone, kept): (BTreeMap<String, Ask>, BTreeMap<String, Ask>) =
            std::mem::take(&mut self.renames.asked)
                .into_iter()
                .partition(|(_, ask)| ask.session.as_deref() == Some(session));
        self.renames.asked = kept;
        for ask in gone.into_values() {
            let message = format!("{} ended before its rename was answered", ask.id);
            self.rename_refused(&ask, message);
        }
    }

    /// a `conversation-changed` about to be taken in: the conversation's
    /// location, stamp, and old and new directory names, if it is a rename
    /// (the same stamp, under a new name)
    pub(super) fn rename_seen(&self, session: &str, payload: &Value) -> Option<[String; 4]> {
        let live = self.sessions.get(session)?;
        let summary = live.runtime.summary()?;
        let field = |value: &Value, name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let (stamp, before) = (field(&summary, "conversation"), field(&summary, "title"));
        if stamp.is_empty() || before.is_empty() || field(payload, "stamp") != stamp {
            return None;
        }
        let old = conversations::name(&stamp, &before);
        let new = conversations::name(&stamp, &field(payload, "id"));
        (old != new).then(|| [live.location.clone(), stamp, old, new])
    }

    /// a conversation was renamed: what the harness keeps under its
    /// directory name moves to the new one, and the rename is recorded
    pub(super) fn convo_renamed(&mut self, location: &str, stamp: &str, old: &str, new: &str) {
        // its row's name: the tree is looked at again
        self.nav_follow();
        // a package's id is its place, which a rename leaves: what the harness
        // keeps under it stays, and the rename is only recorded
        let package = self.locate(location).ok().and_then(|(location, dir)| {
            macroharness_spaces::files::named(&self.convos(&location, &dir), stamp)
        });
        if package.as_deref().is_some_and(conversations::is_package) {
            self.audit_renamed(location, stamp, old, new);
            self.schedules_renamed(location, stamp);
            return;
        }
        if let Some(session) = self.session_on(location, stamp) {
            if let Some(live) = self.sessions.get_mut(&session) {
                if live.conversation.is_some() {
                    live.conversation = Some(new.to_owned());
                }
            }
        }
        self.resume_renamed(location, stamp, new);
        if self.settings.mail_prompts {
            self.mail_renamed(location, stamp, new);
        }
        self.audit_renamed(location, stamp, old, new);
        self.schedules_renamed(location, stamp);
        self.remember();
    }
}
