//! `emergency-on` and `emergency-off`: switching agents to their
//! microspace's emergency provider and back (microprotocol's
//! `docs/emergency-provider.md`, "The requests").
//!
//! - **From a MICA** (any agent's, attached to a file or not): its
//!   `/emergency-on` or `/emergency-off` naming other agents (`NAME` in its
//!   own microspace, `CODE/NAME` anywhere, or `all`); the asker switches
//!   itself, so it is never switched here, and its answer
//!   (`emergency-result`) never waits on it; any agent may ask either, so
//!   the harness takes both from a MICA as they come
//! - **From a client** (a front end the human drives): the same, with no `req`
//!   and no answer, naming agents only as `CODE/NAME`
//! - **An active agent** of this harness's is sent the harness-origin line
//!   `/emergency-on` or `/emergency-off` at its prompt (ahead of the
//!   pacer's and the limit's holds, which the switch is there to lift); one
//!   already switched that way is `already`; a held line taken back (on,
//!   then off, before its prompt) is dropped; one whose session restarts
//!   goes on to the new session, and one whose session ends is done by
//!   MICA's command once its MICA has exited
//! - **An inactive agent** is switched by MICA's own
//!   `fx-microharness --emergency-on|--emergency-off --agent DIR --by WHO`
//!   in its microspace, off the hub's thread
//! - **`all`** is every agent of every microspace, attached to a file or not
//!   (a lost one too), but the asker
//! - **One kind of agent** (084222): an agent attached to a file is switched
//!   at its prompt as any other; a file's view runs no agent
//! - **Not here:** an agent another harness runs is `not-switched` (it
//!   switches from its own transcript)

use std::collections::BTreeMap;
use std::path::PathBuf;

use microprotocol::emergency_provider::{AgentResult, Outcome, Scope};
use microprotocol::ui_events::{Event as UiEvent, Request as AgentRequest};

use super::starting::microspace_of;
use super::*;
use macroharness_spaces::{agents, convo_delete};

/// the answer for a scope that names nothing
const NO_SCOPE: &str = "name the agents to switch, or all";

/// the whole request's refusal when no microspace it reaches has one
const NO_PROVIDER: &str = "no emergency provider is set: set [inference] emergency-provider";

/// who a client's switch is by
const FELIX: &str = microprotocol::agents::STARTER_FELIX;

/// the switches under way
#[derive(Default)]
pub(super) struct Emergency {
    /// active agents' switch lines, held for their prompt
    held: BTreeMap<SessionId, Held>,
    /// held lines whose session ended, by its instance's key: done by
    /// MICA's command once that instance has exited
    orphaned: BTreeMap<String, Orphaned>,
    /// requests waiting on MICA's command, by the harness's own number
    pending: BTreeMap<u64, Pending>,
    /// the last number given
    counter: u64,
}

/// a request's results, as they come in
struct Pending {
    /// the asking MICA's session, and its `req`; none for a client's
    asker: Option<(SessionId, String)>,
    results: Vec<Option<AgentResult>>,
}

/// a switch line held for an agent's prompt
struct Held {
    on: bool,
    /// the `--by` of MICA's command, should the session end first
    by: String,
}

/// a held line whose session ended: its agent, now inactive
struct Orphaned {
    location: String,
    stamp: String,
    held: Held,
}

/// where an inactive agent's result goes
#[derive(Debug)]
pub struct SwitchReply {
    ask: u64,
    slot: usize,
    /// the agent's `CODE/NAME`, as the harness gives it
    address: String,
}

/// an agent a request names, found (a sent command's too, `hub::command`)
pub(super) struct Target {
    pub(super) location: String,
    dir: PathBuf,
    pub(super) entry: microharness_convos::Entry,
    pub(super) address: String,
    /// its microspace names an emergency provider
    provided: bool,
}

/// one of a request's agents: found, or refused as named
enum Named {
    Found(Box<Target>),
    Refused(AgentResult),
    /// the asker itself, which switches itself
    Asker(String),
}

fn result(agent: &str, outcome: Outcome, detail: &str) -> AgentResult {
    AgentResult {
        agent: agent.to_owned(),
        outcome,
        detail: detail.to_owned(),
        ..Default::default()
    }
}

impl Hub {
    /// a MICA's `emergency-on` or `emergency-off`: the harness answers it;
    /// no client sees it; whether the line was taken
    pub(super) fn emergency_take(&mut self, session: &str, payload: &Value) -> bool {
        let kind = payload.get("type").and_then(Value::as_str);
        if !matches!(kind, Some("emergency-on" | "emergency-off")) {
            return false;
        }
        let (req, scope, on) = match serde_json::from_value::<UiEvent>(payload.clone()) {
            Ok(UiEvent::EmergencyOn { req, scope }) => (req, scope, true),
            Ok(UiEvent::EmergencyOff { req, scope }) => (req, scope, false),
            // malformed past its `req`: nothing to answer
            _ => return true,
        };
        let Some(live) = self.sessions.get(session) else {
            return true;
        };
        let home = microspace_of(live);
        let stamp = self.stamp_of(session).unwrap_or_default();
        let by = self.address_of(session, &home, &stamp);
        let asker = Asker {
            session: Some((session.to_owned(), req)),
            home: Some((home, stamp)),
            by,
        };
        self.emergency_switch(asker, scope, on);
        true
    }

    /// a client's `emergency-on` or `emergency-off`: no answer
    pub(super) fn emergency_request(&mut self, scope: Scope, on: bool) -> Handled {
        let asker = Asker {
            session: None,
            home: None,
            by: FELIX.to_owned(),
        };
        self.emergency_switch(asker, scope, on);
        Ok(())
    }

    fn emergency_switch(&mut self, asker: Asker, scope: Scope, on: bool) {
        if !scope.is_valid() {
            return self.emergency_answer(asker.session, Vec::new(), NO_SCOPE.into());
        }
        let named = self.emergency_targets(&scope, asker.home.as_ref());
        let reaches = named.iter().any(|named| matches!(named, Named::Found(_)));
        let provided = named
            .iter()
            .any(|named| matches!(named, Named::Found(target) if target.provided));
        if on && reaches && !provided {
            return self.emergency_answer(asker.session, Vec::new(), NO_PROVIDER.into());
        }
        self.emergency.counter += 1;
        let ask = self.emergency.counter;
        let mut results = Vec::with_capacity(named.len());
        let mut running = Vec::new();
        for (slot, named) in named.into_iter().enumerate() {
            results.push(match named {
                Named::Refused(refused) => Some(refused),
                Named::Asker(address) => Some(result(
                    &address,
                    Outcome::Already,
                    "the asker switches itself",
                )),
                Named::Found(target) => {
                    let answered = self.emergency_one(&target, on, &asker.by);
                    if answered.is_none() {
                        running.push((slot, target));
                    }
                    answered
                }
            });
        }
        if running.is_empty() {
            let results = results.into_iter().flatten().collect();
            return self.emergency_answer(asker.session, results, String::new());
        }
        self.emergency.pending.insert(
            ask,
            Pending {
                asker: asker.session,
                results,
            },
        );
        for (slot, target) in running {
            let tx = self.tx.clone();
            let reply = SwitchReply {
                ask,
                slot,
                address: target.address.clone(),
            };
            self.switcher.switch(
                target.dir.clone(),
                target.entry.id.clone(),
                on,
                asker.by.clone(),
                Box::new(move |result| {
                    let _ = tx.send(HubMsg::Switched { result, reply });
                }),
            );
        }
    }

    /// the agents a scope names, in its order; `all` is every agent of
    /// every microspace, attached to a file or not, but the asker
    fn emergency_targets(&self, scope: &Scope, home: Option<&(String, String)>) -> Vec<Named> {
        if scope.all {
            let mut found = Vec::new();
            for space in self.microspaces() {
                if space.plain {
                    continue;
                }
                let Ok((location, dir)) = self.locate(&space.location) else {
                    continue;
                };
                let convos = self.convos(&location, &dir);
                let provided = self.provided_now(&dir);
                let code = self.code_of(&location);
                for entry in conversations::list_in(&convos) {
                    let asker =
                        home.is_some_and(|(at, stamp)| *at == location && *stamp == entry.stamp);
                    if entry.copy || asker {
                        continue;
                    }
                    let address = agents::address_in(&convos, &code, &entry.stamp)
                        .unwrap_or_else(|| format!("{code}/{}", entry.short));
                    found.push(Named::Found(Box::new(Target {
                        location: location.clone(),
                        dir: dir.clone(),
                        entry,
                        address,
                        provided,
                    })));
                }
            }
            return found;
        }
        scope
            .agents
            .iter()
            .map(|name| match self.emergency_target(name, home) {
                Ok(target) => {
                    let asker = home.is_some_and(|(at, stamp)| {
                        *at == target.location && *stamp == target.entry.stamp
                    });
                    if asker {
                        Named::Asker(target.address)
                    } else {
                        Named::Found(Box::new(target))
                    }
                }
                Err(detail) => Named::Refused(result(name, Outcome::Refused, &detail)),
            })
            .collect()
    }

    /// an agent named as for a switch: its microspace's location, its
    /// stamp and its address
    pub(super) fn agent_named(
        &self,
        name: &str,
        home: Option<&(String, String)>,
    ) -> Result<(String, String, String), String> {
        let target = self.emergency_target(name, home)?;
        Ok((target.location, target.entry.stamp, target.address))
    }

    /// the microspace with no mailbox whose shown code (its folder's name)
    /// is `code`, so every address a summary shows can be named; two of the
    /// same name are refused, never guessed between
    pub(super) fn location_shown_as(&self, code: &str) -> Result<String, String> {
        let mut found: Vec<String> = self
            .microspaces()
            .into_iter()
            .filter_map(|space| {
                let (location, _) = self.locate(&space.location).ok()?;
                (!space.plain && self.code_of(&location) == code).then_some(location)
            })
            .collect();
        found.sort();
        found.dedup();
        match found.as_slice() {
            [] => Err(format!("no microspace has the address {code}")),
            [one] => Ok(one.clone()),
            _ => Err(format!(
                "more than one microspace is named {code}: {}",
                found.join(", ")
            )),
        }
    }

    /// the microspace an agent name points at, and the name inside it: the
    /// code's microspace for `CODE/NAME`, else (a MICA's) its own
    pub(super) fn named_location<'a>(
        &self,
        name: &'a str,
        home: Option<&(String, String)>,
    ) -> Result<(String, &'a str), String> {
        match name.split_once('/') {
            Some((code, asked)) => Ok((
                match self.location_of_code(code) {
                    Some(location) => location,
                    None => self.location_shown_as(code)?,
                },
                asked,
            )),
            None => match home {
                Some((home, _)) => Ok((home.clone(), name)),
                None => Err("name the agent as CODE/NAME".into()),
            },
        }
    }

    /// an agent named `CODE/NAME`, or (a MICA's) `NAME` in its microspace
    pub(super) fn emergency_target(
        &self,
        name: &str,
        home: Option<&(String, String)>,
    ) -> Result<Target, String> {
        let (location, asked) = self.named_location(name, home)?;
        let (location, dir) = self.locate(&location)?;
        let convos = self.convos(&location, &dir);
        let entry = agents::by_name(&convos, asked)
            .or_else(|| {
                let id = convo_delete::resolve(&convos, asked).ok()?;
                conversations::list_in(&convos)
                    .into_iter()
                    .find(|entry| entry.id == id && !entry.copy)
            })
            .ok_or_else(|| format!("no agent {asked} in {location}"))?;
        let code = self.code_of(&location);
        let address = agents::address_in(&convos, &code, &entry.stamp)
            .unwrap_or_else(|| format!("{code}/{}", entry.short));
        let provided = self.provided_now(&dir);
        Ok(Target {
            location,
            dir,
            entry,
            address,
            provided,
        })
    }

    /// one agent switched, or its switch held for its prompt: its result
    /// now; none while MICA's command runs
    fn emergency_one(&mut self, target: &Target, on: bool, by: &str) -> Option<AgentResult> {
        let agent = target.address.as_str();
        if on && !target.provided {
            let detail = "its microspace sets no emergency provider";
            return Some(result(agent, Outcome::Refused, detail));
        }
        if let Some(session) = self.session_on(&target.location, &target.entry.stamp) {
            let live = self.sessions.get(&session)?;
            if live.down.is_some() {
                let detail = "it is stopping or restarting: switch it once it is up";
                return Some(result(agent, Outcome::NotSwitched, detail));
            }
            let switched = live
                .runtime
                .summary()
                .and_then(|summary| summary.get("emergency").and_then(Value::as_bool))
                .unwrap_or(false);
            if switched == on {
                // a held line the other way is taken back, unsent
                return Some(match self.emergency.held.remove(&session) {
                    Some(_) => result(agent, Outcome::Switched, "its held switch was taken back"),
                    None => result(agent, Outcome::Already, ""),
                });
            }
            let by = by.to_owned();
            self.emergency.held.insert(session.clone(), Held { on, by });
            self.submit_if_idle(&session);
            let detail = if self.emergency.held.contains_key(&session) {
                "it switches at its next prompt"
            } else {
                ""
            };
            return Some(result(agent, Outcome::Switched, detail));
        }
        if target.entry.held {
            let detail = "a session this harness doesn't run holds it: switch it there";
            return Some(result(agent, Outcome::NotSwitched, detail));
        }
        None
    }

    /// MICA's command is over: the result takes its place, and a request
    /// with every result in is answered
    pub(super) fn emergency_switched(&mut self, mut result: AgentResult, reply: SwitchReply) {
        result.agent = reply.address;
        let Some(pending) = self.emergency.pending.get_mut(&reply.ask) else {
            // an orphaned line's: no one to answer
            if !matches!(result.outcome, Outcome::Switched | Outcome::Already) {
                tracing::info!(
                    "emergency switch of {} after its session ended: {:?} {}",
                    result.agent, result.outcome, result.detail
                );
            }
            return;
        };
        if let Some(slot) = pending.results.get_mut(reply.slot) {
            *slot = Some(result);
        }
        if pending.results.iter().any(Option::is_none) {
            return;
        }
        let pending = self
            .emergency
            .pending
            .remove(&reply.ask)
            .expect("just found");
        let results = pending.results.into_iter().flatten().collect();
        self.emergency_answer(pending.asker, results, String::new());
    }

    fn emergency_answer(
        &mut self,
        asker: Option<(SessionId, String)>,
        results: Vec<AgentResult>,
        detail: String,
    ) {
        if let Some((session, req)) = asker {
            self.tell_agent(
                &session,
                &AgentRequest::EmergencyResult {
                    req,
                    results,
                    detail,
                },
            );
        }
    }

    /// the session's held switch line, sent if it is at its prompt; whether
    /// it went
    pub(super) fn emergency_deliver(&mut self, session: &str) -> bool {
        let Some(on) = self.emergency.held.get(session).map(|held| held.on) else {
            return false;
        };
        let text = if on {
            "/emergency-on"
        } else {
            "/emergency-off"
        };
        if !self.harness_line_to(session, text, None) {
            return false;
        }
        self.emergency.held.remove(session);
        true
    }

    /// a restarted session's held switch goes on with the new session
    pub(super) fn emergency_moved(&mut self, old: &str, new: &str) {
        if let Some(held) = self.emergency.held.remove(old) {
            self.emergency.held.insert(new.to_owned(), held);
        }
    }

    /// a session is gone (`live`, removed): its held switch is done by
    /// MICA's command on the now-inactive agent, at once when its instance
    /// has `exited`, else once it has; a request it asked is answered to no
    /// one
    pub(super) fn emergency_gone(&mut self, session: &str, live: &Session, exited: bool) {
        if let Some(held) = self.emergency.held.remove(session) {
            match Self::agent_stamp(live) {
                Some(stamp) => {
                    let orphaned = Orphaned {
                        location: live.location.clone(),
                        stamp,
                        held,
                    };
                    if exited {
                        self.emergency_orphan(orphaned);
                    } else {
                        self.emergency.orphaned.insert(live.key.clone(), orphaned);
                    }
                }
                None => tracing::warn!(
                    "emergency line to {session} dropped: its agent is unknown"
                ),
            }
        }
        for pending in self.emergency.pending.values_mut() {
            if pending
                .asker
                .as_ref()
                .is_some_and(|(asker, _)| asker == session)
            {
                pending.asker = None;
            }
        }
    }

    /// an instance has exited: a held line its session left is done now
    pub(super) fn emergency_exited(&mut self, key: &str) {
        if let Some(orphaned) = self.emergency.orphaned.remove(key) {
            self.emergency_orphan(orphaned);
        }
    }

    /// an orphaned line, done by MICA's command; its result answers no one
    fn emergency_orphan(&mut self, orphaned: Orphaned) {
        let Ok((location, dir)) = self.locate(&orphaned.location) else {
            tracing::warn!(
                "emergency switch dropped: {} is not a microspace",
                orphaned.location
            );
            return;
        };
        let convos = self.convos(&location, &dir);
        let code = self.code_of(&location);
        let address = agents::address_in(&convos, &code, &orphaned.stamp)
            .unwrap_or_else(|| format!("{code}/{}", orphaned.stamp));
        let tx = self.tx.clone();
        // ask 0 is never given: no request waits on it
        let reply = SwitchReply {
            ask: 0,
            slot: 0,
            address,
        };
        self.switcher.switch(
            dir,
            orphaned.stamp,
            orphaned.held.on,
            orphaned.held.by,
            Box::new(move |result| {
                let _ = tx.send(HubMsg::Switched { result, reply });
            }),
        );
    }
}

/// who asks a switch
struct Asker {
    /// a MICA's session and `req`, to answer
    session: Option<(SessionId, String)>,
    /// a MICA's microspace and stamp: its bare names, and itself
    home: Option<(String, String)>,
    /// the `--by` of MICA's command
    by: String,
}
