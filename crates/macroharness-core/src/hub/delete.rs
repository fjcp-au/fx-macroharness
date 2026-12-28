//! `delete-conversation`: this harness's session on the conversation, if it
//! runs one, is stopped; once its instances have exited (MICA's lock is
//! free) MICA's own `--delete-convo` removes the conversation, never the
//! harness. MICA moves it to the Bin (on macOS; elsewhere it removes it).
//! The answer, `conversation-removed` with the `bin` path or an `error`,
//! goes to the requester.

use std::collections::BTreeSet;
use std::path::PathBuf;

use super::*;
use macroharness_spaces::convo_delete;

/// a deletion waiting for the instances of the session it stopped to exit
pub(super) struct Pending {
    client: ClientId,
    req: Option<String>,
    pub(super) location: String,
    /// the microspace's directory, where MICA's command runs
    dir: PathBuf,
    /// the conversation directory's name
    pub(super) id: String,
    /// its agent's stamp (a copy's: none, it shares another's)
    stamp: Option<String>,
    /// the instances' keys still to exit
    waiting: BTreeSet<String>,
}

/// who is told when a removal is over
#[derive(Debug)]
pub struct DeleteReply {
    client: ClientId,
    req: Option<String>,
    location: String,
    /// the id the hub resolved (a package's is its path, which MICA's
    /// answer, the agent's `<stamp>[-<slug>]`, is not)
    id: String,
    /// its agent's stamp, whose stop mark goes with it
    stamp: Option<String>,
}

impl Hub {
    pub(super) fn delete_conversation(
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
        if self.deleting_now(&location, &id) {
            return Err(fail(&req, format!("{id} is being moved to the Bin")));
        }
        if self.archiving_now(&location, &id) {
            return Err(fail(&req, format!("{id} is being archived")));
        }
        // a copy shares its stamp with another, never a session: stopping
        // the session on that stamp would stop the other
        let stamp = (!conversations::is_copy(&convos, &id))
            .then(|| conversations::stamp_in(&convos, &id));
        let session = stamp
            .as_ref()
            .and_then(|stamp| self.session_on(&location, stamp));
        if session.is_none() && conversations::held_in(&convos, &id) {
            return Err(fail(
                &req,
                format!("conversation {id} is open in a session another harness runs"),
            ));
        }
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
        self.convo_ops.push(Pending {
            client,
            req,
            location,
            dir,
            id,
            stamp,
            waiting,
        });
        self.convo_gone("");
        Ok(())
    }

    /// whether the conversation `id` of `location` is being deleted: waiting
    /// for its session to exit, or MICA's command running
    pub(super) fn deleting_now(&self, location: &str, id: &str) -> bool {
        self.convo_ops
            .iter()
            .any(|op| op.location == location && op.id == id)
            || self.deleting.contains(&(location.to_owned(), id.to_owned()))
    }

    /// an ending instance has exited (`key`): each deletion waiting on no
    /// other goes ahead
    pub(super) fn convo_gone(&mut self, key: &str) {
        for op in &mut self.convo_ops {
            op.waiting.remove(key);
        }
        let (ready, waiting): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.convo_ops)
            .into_iter()
            .partition(|op| op.waiting.is_empty());
        self.convo_ops = waiting;
        for op in ready {
            self.convo_finish(op);
        }
    }

    fn convo_finish(&mut self, op: Pending) {
        let Pending {
            client,
            req,
            location,
            dir,
            id,
            stamp,
            ..
        } = op;
        let reply = DeleteReply {
            client,
            req,
            location,
            id: id.clone(),
            stamp,
        };
        self.deleting.insert((reply.location.clone(), id.clone()));
        let tx = self.tx.clone();
        // off the hub's thread: MICA's command may wait on a lock, or hang
        self.deleter.delete(
            dir,
            id,
            Box::new(move |result| {
                let _ = tx.send(HubMsg::Deleted { result, reply });
            }),
        );
    }

    /// MICA's command is over: the mark goes, and the requester is told
    pub(super) fn convo_deleted(
        &mut self,
        result: Result<convo_delete::Deleted, String>,
        reply: DeleteReply,
    ) {
        let DeleteReply {
            client,
            req,
            location,
            id,
            stamp,
        } = reply;
        self.deleting.remove(&(location.clone(), id.clone()));
        match result {
            Ok(done) => {
                if let Some(stamp) = &stamp {
                    self.stop_deleted(&location, stamp, "its conversation was deleted");
                    self.schedules_dropped(&location, stamp);
                }
                // its row goes from the tree
                self.nav_follow();
                if done.mail_recipient_cleared {
                    self.microspaces_changed();
                }
                self.clients.send(
                    client,
                    Outbound::ConversationRemoved {
                        req,
                        location,
                        conversation: if conversations::is_package(&id) { id } else { done.deleted },
                        bin: done.bin,
                        mail_recipient_cleared: done.mail_recipient_cleared,
                    },
                );
            }
            Err(message) => self
                .clients
                .send(client, Outbound::error(req, None, message)),
        }
    }
}
