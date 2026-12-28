//! The hub's side of `make-microspace` (`macroharness_spaces::make` has the checks and
//! the inits): refused in an anonymous harness and while a make in the
//! same part of the tree is under way; the inits run off the hub's thread,
//! and their end comes back as `HubMsg::MicrospaceMade`. Then the mover
//! walks again (`restart`), so the new microbox is found at once, the
//! client is answered, and every client is told the new list. `list-folders`
//! is answered here too, with the same checks, for a client browsing for a
//! folder to make one.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::json;

use super::{Handled, Hub, HubMsg};
use macroharness_sessions::mover;
use macroharness_spaces::make::{self, Failure};
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::Outbound;

/// who asked for a make, to answer once it is over
#[derive(Debug)]
pub struct MakeReply {
    client: ClientId,
    req: Option<String>,
    location: String,
    address: String,
}

impl Hub {
    pub(super) fn make_microspace(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
        address: Option<&str>,
    ) -> Handled {
        let refuse = |message: String| Outbound::error(req.clone(), None, message);
        if self.settings.anonymous {
            return Err(refuse(
                "an anonymous harness makes no microspaces (no macrospace, no mail)".into(),
            ));
        }
        let plan = make::plan(
            &self.settings.root,
            &self.settings.user_config,
            location,
            address,
        )
        .map_err(refuse)?;
        if let Some(busy) = under_way(&self.making, &plan.location) {
            return Err(refuse(format!(
                "{busy} is being made a microspace: wait for it"
            )));
        }
        self.making.insert(plan.location.clone());
        let reply = MakeReply {
            client,
            req,
            location: plan.location.clone(),
            address: plan.address.clone(),
        };
        let tx = self.tx.clone();
        self.maker.make(
            plan,
            Box::new(move |result| {
                let _ = tx.send(HubMsg::MicrospaceMade { result, reply });
            }),
        );
        Ok(())
    }

    /// a folder's subfolders, for a client browsing for one to make a
    /// microspace (in the hub thread: one folder's entries, and a walk
    /// below each that isn't a microspace)
    pub(super) fn list_folders(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
    ) -> Handled {
        if self.settings.anonymous {
            return Err(Outbound::error(
                req,
                None,
                "an anonymous harness makes no microspaces (no macrospace, no mail)",
            ));
        }
        let (location, folders) =
            make::folders(&self.settings.root, &self.settings.user_config, location)
                .map_err(|message| Outbound::error(req.clone(), None, message))?;
        self.clients.send(
            client,
            Outbound::Folders {
                req,
                location,
                folders,
            },
        );
        Ok(())
    }

    /// a make is over: the mover walks again (a microbox made), the client
    /// is answered, and every client is told the list (the folder changed)
    pub(super) fn microspace_made(&mut self, result: Result<(), Failure>, reply: MakeReply) {
        self.making.remove(&reply.location);
        let changed = match &result {
            Ok(()) => {
                if let Some(mover) = self.running(mover::KIND) {
                    let live = self.sessions.get_mut(&mover).expect("running");
                    live.instance.send(json!({ "type": "restart" }).to_string());
                }
                true
            }
            Err(failure) => failure.changed,
        };
        let out = match result {
            Ok(()) => Outbound::MicrospaceMade {
                req: reply.req,
                location: reply.location,
                address: reply.address,
            },
            Err(failure) => Outbound::error(reply.req, None, failure.message),
        };
        self.clients.send(reply.client, out);
        if changed {
            self.microspaces_changed();
        }
    }
}

/// a make under way at `location`, or above or below it
fn under_way<'a>(making: &'a BTreeSet<String>, location: &str) -> Option<&'a str> {
    making
        .iter()
        .find(|busy| Path::new(busy).starts_with(location) || Path::new(location).starts_with(busy))
        .map(String::as_str)
}
