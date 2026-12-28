//! The hub's side of mail prompting (`macroharness_prompts::mail` has the state and the
//! rules): reading the mover's reports, finding or starting the session for
//! each conversation's mail, queueing its prompt on the session's on-idle
//! queue (`hub::idle` submits it), marking what can't be posted, and the
//! recipient following the watchers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use microprotocol::file_session::About;
use microprotocol_util::workdir;
use serde_json::{json, Value};

use super::{Hub, Session, Spawned, Then};
use macroharness_prompts::idle::{Source, HARNESS_CLIENT};
use macroharness_prompts::mail::{self, Change, Key, Known, Reason, Stage, Target};
use macroharness_sessions::agent;
use macroharness_sessions::mover;
use macroharness_spaces::conversations;
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::{EndReason, MicrospaceInfo, Outbound, SessionId};

/// a trace line for each message one session's command archived that was
/// posted to another (the catch-up trace's file; stderr too)
fn trace_taken(session: &str, taken: &[(String, SessionId)]) {
    for (id, other) in taken {
        let line = format!("mail: archived {id}, posted to {other}, not to this session");
        tracing::debug!("{session} {line}");
        macroharness_sessions::trace::note(session, &line);
    }
}

/// who asked for a nomination, to answer once it is done
#[derive(Debug)]
pub struct NominateReply {
    client: ClientId,
    req: Option<String>,
    location: String,
    conversation: String,
}

/// the reason logged when an idle agent has fresh mail and no plan or wake
const NO_PLAN: &str = "no nudge is planned and none is due to wake";

/// how long a mail nudge may sit queued for an agent at its prompt before
/// the log says so
pub(super) const MAIL_STALLED: Duration = Duration::from_secs(30);

impl Hub {
    /// a line from a session, after its watchers have it: a mover's report
    /// re-routes the mail; an agent's announcement may bring it mail, and
    /// any line of its may have taken it idle, when its prompt is queued
    pub(super) fn mail_output(&mut self, session: &str, payload: &Value) {
        let Some(kind) = self.sessions.get(session).map(|live| live.kind.clone()) else {
            return;
        };
        if kind == mover::KIND {
            self.audit_mail(payload);
            if let Some(inboxes) = mail::report(payload) {
                self.mail.inboxes = inboxes;
                if self.settings.mail_prompts {
                    self.reroute();
                }
                self.recipients_reported();
            }
        } else if kind == agent::KIND && self.settings.mail_prompts {
            if payload.get("type").and_then(Value::as_str) == Some("conversation-changed") {
                self.announced(session, payload);
            }
            self.queue_mail(session);
        }
    }

    /// every waiting message to its key again: raise the keys whose mail just
    /// arrived, move a posted key whose session is not its conversation's
    /// (`recheck_posted`), and end the keys whose mail has gone. Each key's
    /// stamp is kept (`Mail::stamps`): a package's id holds none
    pub(super) fn reroute(&mut self) {
        let mut now: BTreeMap<Key, BTreeSet<String>> = BTreeMap::new();
        let mut stamps: BTreeMap<Key, String> = BTreeMap::new();
        let known = |entry: &microharness_convos::Entry| Known {
            id: entry.id.clone(),
            stamp: entry.stamp.clone(),
        };
        for inbox in self.mail.inboxes.clone() {
            let Some(microspace) = self.location_of(&inbox.path) else {
                continue;
            };
            let dir = workdir::resolve(&self.settings.root, &microspace);
            if !macroharness_wire::walked::is_dir(&dir.join(".microspace")) {
                continue;
            }
            // an agent attached to a file is mailed by its address, as the
            // recipient or as the live one, never as the newest; a lost one
            // too, by its stamp, as any agent (maha-13: its mail is never
            // dropped). A copy (a package whose stamp another has) is never
            // routed to, nor an old store's orphan, which starts on nothing
            let mut existing: Vec<Known> = Vec::new();
            let mut files: Vec<Known> = Vec::new();
            for entry in conversations::list(&dir).iter().filter(|entry| !entry.copy) {
                match conversations::about_entry(entry) {
                    About::Folder => existing.push(known(entry)),
                    about if entry.lost || about.live_file().is_some() => files.push(known(entry)),
                    _ => {}
                }
            }
            let live = self.latest_conversation(&microspace);
            for message in &inbox.messages {
                let id = &message.id;
                let target = mail::route_files(
                    message.to.as_deref(),
                    inbox.recipient.as_deref(),
                    live.as_deref(),
                    &existing,
                    &files,
                );
                let stamp = target.conversation().and_then(|target| {
                    existing
                        .iter()
                        .chain(&files)
                        .find(|known| known.id == target)
                        .map(|known| known.stamp.clone())
                });
                let key = Key {
                    microspace: microspace.clone(),
                    target,
                };
                if let Some(stamp) = stamp {
                    stamps.insert(key.clone(), stamp);
                }
                now.entry(key).or_default().insert(id.clone());
            }
        }
        self.mail.stamps = stamps;
        let before = std::mem::replace(&mut self.mail.messages, now.clone());
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_secs()).ok());
        self.mail.note_seen_aged(
            Instant::now(),
            epoch.map(|epoch| (epoch, self.settings.mail_timing.low_max)),
        );
        // new keys; a stopped one's whose mail grew with a message created
        // after the Stop (so new mail wakes it, but the Stop's own mail
        // doesn't); and one that found no agent, whose mail grew (the
        // watchdog raises the rest)
        let arrived: Vec<Key> = now
            .iter()
            .filter(|(key, ids)| {
                let Some(had) = before.get(*key) else {
                    return true;
                };
                match self.mail.stages.get(*key) {
                    None => true,
                    Some(Stage::Marked(Reason::Stopped)) => {
                        let new: BTreeSet<String> = ids.difference(had).cloned().collect();
                        !new.is_empty() && !self.held_by_stop(key, &new)
                    }
                    Some(Stage::Marked(Reason::NoAgent)) => !ids.is_subset(had),
                    Some(_) => false,
                }
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in arrived {
            self.raise(key);
        }
        self.mail.stages.retain(|key, _| now.contains_key(key));
        // a folder agent's key stays with its conversation's session
        let posted: Vec<(Key, SessionId)> = self
            .mail
            .stages
            .iter()
            .filter_map(|(key, stage)| match stage {
                Stage::Posted(session) if key.target.conversation().is_some() => {
                    Some((key.clone(), session.clone()))
                }
                _ => None,
            })
            .filter(|(_, session)| {
                self.sessions
                    .get(session)
                    .is_some_and(|live| live.viewing.is_none())
            })
            .collect();
        for (key, session) in posted {
            self.recheck_posted(key, session);
        }
        let posted: BTreeSet<SessionId> = self
            .mail
            .stages
            .values()
            .filter_map(|stage| match stage {
                Stage::Posted(session) => Some(session.clone()),
                Stage::Marked(_) | Stage::Held(_) => None,
            })
            .collect();
        for session in posted {
            self.urgent_mail(&session);
        }
        self.mail_changed();
    }

    /// urgent mail posted to a working agent, not yet named to it: an
    /// `urgent-mail` line, which MICA appends to its next tool result, within
    /// the rate limit (`Mail::interject`); an idle agent, or one down, gets
    /// none (the nudge carries it)
    pub(super) fn urgent_mail(&mut self, session: &str) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        if live.kind != agent::KIND || live.viewing.is_some() {
            return;
        }
        let summary = live.runtime.summary();
        // a limited agent is interrupted by nothing: its urgent mail goes
        // with the rest, in the nudge (a probe, `limit_probe`, or the lift's,
        // `limit_seen`)
        if super::idle::is_limited(summary.as_ref()) {
            return;
        }
        // a turn runs: MICA says it works (or waits at a gate in its turn),
        // and isn't at its prompt; one starting up has said nothing yet
        let busy = live.down.is_none()
            && summary.is_some_and(|summary| {
                summary.get("gate") != Some(&json!("prompt"))
                    && matches!(
                        summary.get("state").and_then(Value::as_str),
                        Some("working" | "approval" | "waiting")
                    )
            });
        let now = Instant::now();
        // during a Red Alert there is no gap between two lines (142614)
        let mut timing = self.settings.mail_timing.clone();
        if self.red_alert_now(now).is_some() {
            timing.urgent_gap = std::time::Duration::ZERO;
        }
        let Some(urgent) = self.mail.interject(session, busy, now, &timing) else {
            return;
        };
        let line = serde_json::to_value(microprotocol::ui_events::Request::UrgentMail {
            text: urgent.text,
            ids: urgent.ids.clone(),
        })
        .expect("a request serializes");
        let live = self.sessions.get_mut(session).expect("just found");
        let sent = live
            .runtime
            .input(HARNESS_CLIENT, &line)
            .map(|forward| self.forward(session, forward));
        match sent {
            Ok(()) => {
                let note = format!("mail: urgent-mail line for {}", urgent.ids.join(", "));
                macroharness_sessions::trace::note(session, &note);
                self.mail.interjected(session, &urgent.ids, now);
            }
            Err(message) => tracing::warn!("urgent mail to {session}: {message}"),
        }
    }

    /// a key's mail went from none to some: post it to its session, starting
    /// one if need be, or mark it
    fn raise(&mut self, key: Key) {
        if let Some((session, how)) = self.agent_for(&key) {
            if self.exiting(&session) {
                return self.hold(key, session);
            }
            return self.post(key, session, how);
        }
        let dir = workdir::resolve(&self.settings.root, &key.microspace);
        if let Target::Conversation(id) = &key.target {
            // an agent stopped after its turn is started for no mail
            // (`carry-on` raises it again)
            if let Some(stamp) = self.key_stamp(&key) {
                if self.stop_at(&key.microspace, &stamp).is_some() {
                    return self.mark(key, Reason::Stopped);
                }
            }
            // a Stop holds the mail it found waiting, and only that
            let ids = self.mail.messages.get(&key).cloned().unwrap_or_default();
            if self.held_by_stop(&key, &ids) {
                return self.mark(key, Reason::Stopped);
            }
            if conversations::held(&dir, id) {
                return self.mark(key, Reason::HeldElsewhere);
            }
        }
        // low mail alone starts no agent before its ceiling (075434): it
        // waits in the inbox, unstaged, and the next report raises it again
        if self.mail.low_held(&key, Instant::now(), &self.settings.mail_timing) {
            if self.mail.held_noted.insert(key.clone()) {
                tracing::info!(
                    "mail: {}'s low mail for {} held: no agent started before its ceiling",
                    key.microspace,
                    key.target.conversation().unwrap_or("a new conversation")
                );
            }
            return;
        }
        self.mail.held_noted.remove(&key);
        // a mail start counts against the microspace's cap, as any start
        // does, unless the settings say otherwise
        let (_, count) = self.active_agents(&key.microspace, &dir);
        if self.settings.mail_starts_capped && count >= self.settings.agent_cap {
            tracing::warn!(
                "no agent started for mail in {}: {count} agents are active (the cap)",
                key.microspace
            );
            return self.mark(key, Reason::NoAgent);
        }
        // a Failed agent is started for mail at most `ends::MAX_FAILS`
        // times in a row (the watchdog's raise comes here too)
        if let Some(stamp) = self.key_stamp(&key) {
            if !self.fails_count(&key.microspace, &stamp) {
                return self.mark(key, Reason::NoAgent);
            }
        }
        match self.start_for_mail(&key) {
            Some(session) => self.post(key, session, "started for it"),
            None => self.mark(key, Reason::NoAgent),
        }
    }

    /// a posted key whose session is not on its conversation (after a
    /// restart, or a routing since mended) goes to the one that is; when no
    /// session is, and the posted one named another conversation (it
    /// switched), it finds no agent: the mover's next report moves the
    /// recipient's mail with the switch, and the watchdog raises the rest,
    /// so a switch never starts an agent on the conversation it left. Never
    /// left with another agent's session
    fn recheck_posted(&mut self, key: Key, session: SessionId) {
        match self.agent_for(&key) {
            Some((found, _)) if found == session => {}
            Some((found, how)) => {
                let how = format!("{how}; was {session}");
                self.post(key, found, &how);
            }
            None => {
                let stamp = self.key_stamp(&key);
                let theirs = self.sessions.get(&session).and_then(Self::agent_stamp);
                if theirs.is_some_and(|theirs| Some(theirs) != stamp) {
                    let line = format!(
                        "mail: {}'s mail for {} taken from {session}: not its conversation",
                        key.microspace,
                        key.target.conversation().unwrap_or("a new conversation")
                    );
                    tracing::debug!("{line}");
                    macroharness_sessions::trace::note(&session, &line);
                    self.mark(key, Reason::NoAgent);
                }
            }
        }
    }

    /// the stamp of the key's conversation: as last routed, else from its
    /// listing (a package's id holds none)
    fn key_stamp(&self, key: &Key) -> Option<String> {
        let id = key.target.conversation()?;
        if let Some(stamp) = self.mail.stamps.get(key) {
            return Some(stamp.clone());
        }
        let dir = workdir::resolve(&self.settings.root, &key.microspace);
        Some(conversations::stamp_in(&conversations::directory(&dir), id))
    }

    /// the microspace's recipient `recipient` (an id or a name) is the
    /// conversation `conversation` names
    pub(super) fn is_recipient(&self, microspace: &str, recipient: &str, conversation: &str) -> bool {
        if conversations::same(recipient, conversation) {
            return true;
        }
        if !conversations::is_package(recipient) {
            return false;
        }
        let dir = workdir::resolve(&self.settings.root, microspace);
        conversations::stamp_in(&conversations::directory(&dir), recipient)
            == conversations::stamp(conversation)
    }

    /// mail that found no agent, and has waited a step of the stale ladder,
    /// is raised again: its recipient's agent is started, within the cap
    pub(super) fn mail_watchdog(&mut self, now: Instant) {
        let mut stale = self.mail.stale_keys(now, &self.settings.mail_timing);
        // held low mail whose ceiling has come, with no new report (075434)
        for key in self.mail.low_released(now, &self.settings.mail_timing) {
            tracing::info!(
                "mail: {}'s low mail for {} reached its ceiling: released",
                key.microspace,
                key.target.conversation().unwrap_or("a new conversation")
            );
            stale.push(key);
        }
        if stale.is_empty() {
            return;
        }
        for key in stale {
            self.mail.stages.remove(&key);
            self.raise(key);
        }
        self.mail_changed();
    }

    /// the key's conversation was stopped (a Stop, or its window closed),
    /// and every one of `ids` was created by then
    fn held_by_stop(&self, key: &Key, ids: &BTreeSet<String>) -> bool {
        let Some(stamp) = self.key_stamp(key) else {
            return false;
        };
        let stopped = (key.microspace.clone(), stamp);
        self.mail
            .stopped
            .get(&stopped)
            .is_some_and(|at| mail::held_by_stop(*at, ids))
    }

    /// an agent session on the key's conversation, never selected or watched
    fn start_for_mail(&mut self, key: &Key) -> Option<SessionId> {
        let payload = match &key.target {
            Target::Conversation(id) => json!({ "conversation": id }),
            Target::New => json!({}),
        };
        // by its stamp until MICA names it: a package's id holds none
        let stamp = self.key_stamp(key);
        // a Red Alert holds every start but the human's: the agent is marked, and mail waits (090533)
        if let Some(stamp) = &stamp {
            if self.red_alert_hold(&(key.microspace.clone(), stamp.clone())) {
                return None;
            }
        } else if self.red_alert_now(std::time::Instant::now()).is_some() {
            return None;
        }
        match self.spawn_session(None, agent::KIND, &key.microspace, &payload) {
            Ok(Spawned::New { session, .. }) => {
                let live = self.sessions.get_mut(&session).expect("just started");
                live.conversation = stamp;
                self.announce_started(&session);
                Some(session)
            }
            Ok(Spawned::Running(_)) => None,
            Err(message) => {
                tracing::warn!(
                    "can't start an agent for mail in {}: {message}",
                    key.microspace
                );
                None
            }
        }
    }

    /// the key's mail is the session's (`mail_changed` queues its prompt),
    /// traced with how the session was found
    fn post(&mut self, key: Key, session: SessionId, how: &str) {
        let line = format!(
            "mail: {}'s mail for {} posted to {session} ({how})",
            key.microspace,
            key.target.conversation().unwrap_or("a new conversation")
        );
        tracing::debug!("{line}");
        macroharness_sessions::trace::note(&session, &line);
        self.mail.stages.insert(key, Stage::Posted(session));
    }

    /// the key's mail came while its session's MICA exits for a Stop Now:
    /// it waits for the end (`mail_released`), with no mark
    fn hold(&mut self, key: Key, session: SessionId) {
        let line = format!(
            "mail: {}'s mail for {} held till {session} has stopped",
            key.microspace,
            key.target.conversation().unwrap_or("a new conversation")
        );
        tracing::debug!("{line}");
        macroharness_sessions::trace::note(&session, &line);
        self.mail.stages.insert(key, Stage::Held(session));
    }

    /// the session is a folder agent's, its MICA exiting for a Stop Now
    fn exiting(&self, session: &str) -> bool {
        self.sessions.get(session).is_some_and(|live| {
            live.viewing.is_none() && live.down.as_ref().is_some_and(|down| down.then == Then::Stop)
        })
    }

    fn mark(&mut self, key: Key, reason: Reason) {
        if reason == Reason::HeldElsewhere {
            self.lock_check
                .get_or_insert_with(|| Instant::now() + self.settings.lock_check);
        }
        self.mail.stages.insert(key, Stage::Marked(reason));
    }

    /// the nudge on the session's queue while its mail wants one (it names
    /// what waits, and is kept up to date), and off it when it doesn't;
    /// `Mail::plan` decides, and says when to look again
    pub(super) fn queue_mail(&mut self, session: &str) {
        // mail already archived is not nudged for (053319)
        self.mail.drop_gone(session);
        // (an address is looked up only when some address has a wait of its own)
        let address = if self.settings.mail_timing.settle_by.is_empty() {
            None
        } else {
            self.mail_address(session)
        };
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        let idle = super::idle::at_prompt(live.runtime.summary());
        let plan = self.mail.plan_for(
            session,
            address.as_deref(),
            idle,
            Instant::now(),
            &self.settings.mail_timing,
        );
        // an idle agent with mail it has not been nudged for, and no plan and
        // no wake to nudge it: nothing would ever send it (145316)
        let stranded = idle && plan.is_none() && {
            let nudge = self.mail.nudges.get(session);
            let fresh = self.mail.posted_to(session).iter().any(|id| {
                nudge.is_none_or(|nudge| !nudge.handled.contains(id) && !nudge.nudged.contains(id))
            });
            fresh && nudge.is_none_or(|nudge| nudge.wake.is_none())
        };
        let log_stranded = stranded && live.mail_unsent.as_deref() != Some(NO_PLAN);
        if stranded {
            live.mail_unsent = Some(NO_PLAN.to_owned());
        } else if plan.is_none() {
            live.mail_unsent = None;
        }
        match plan {
            None => {
                live.queue.withdraw(Source::Mail);
                live.mail_queued_at = None;
                live.mail_stalled_logged = false;
            }
            Some(text) => {
                live.mail_queued_at.get_or_insert_with(Instant::now);
                if !live.queue.retext(Source::Mail, &text) {
                    live.queue.push(Source::Mail, None, &text);
                }
            }
        }
        if log_stranded {
            let who = address
                .clone()
                .or_else(|| self.mail_address(session))
                .unwrap_or_else(|| session.to_owned());
            tracing::info!("{who} is idle with mail waiting, but {NO_PLAN}");
        }
        // the nudged turn has ended: how, one line (000032)
        if let Some(outcome) = self.mail.take_outcome(session) {
            let who = address
                .or_else(|| self.mail_address(session))
                .unwrap_or_else(|| session.to_owned());
            tracing::info!("{}", outcome.line(&who));
        }
    }

    /// the session's nudge went, carrying `carried` as `mail_ids`: one line
    /// in the log, so a coordinator's lag can be read from it (114029)
    pub(super) fn mail_prompted(&mut self, session: &str, carried: &[String]) {
        let sent = self.mail.sent_carrying(
            session,
            carried,
            Instant::now(),
            &self.settings.mail_timing,
        );
        if let Some(live) = self.sessions.get_mut(session) {
            live.mail_unsent = None;
            live.mail_queued_at = None;
            live.mail_stalled_logged = false;
        }
        let who = self
            .mail_address(session)
            .unwrap_or_else(|| session.to_owned());
        tracing::info!("{}", sent.line(&who));
        tracing::info!("{}", sent.wake_held_line(&who));
    }

    /// the session's agent's `CODE/NAME`, once it has a conversation
    pub(super) fn mail_address(&self, session: &str) -> Option<String> {
        let live = self.sessions.get(session)?;
        let microspace = super::starting::microspace_of(live);
        let stamp = self.stamp_of(session)?;
        Some(self.address_of(session, &microspace, &stamp))
    }

    /// a line from an agent, before anything else is done with it: what it
    /// read, if it read mail, and whether it says a nudged turn died
    ///
    /// A call that reads mail (a mail tool, `read-file` on a message, a
    /// command running `fx-macromail`) waits for its result: only an ok one
    /// counts its mail as handled (000032). An older MICA's lines carry no
    /// `call`: its calls pair by order, under the empty one
    pub(super) fn mail_watch(&mut self, session: &str, payload: &Value) {
        let text = |value: &Value, field: &str| {
            value.get(field).and_then(Value::as_str).map(str::to_owned)
        };
        match payload.get("type").and_then(Value::as_str) {
            // a call began: MICA shows it, with its arguments
            Some("tool-banner") => {
                let tool = text(payload, "tool").unwrap_or_default();
                let call = text(payload, "call").unwrap_or_default();
                let arguments = payload.get("arguments").cloned().unwrap_or(Value::Null);
                let taken = self.mail.call_began(session, &call, &tool, &arguments);
                trace_taken(session, &taken);
            }
            // its result: an ok read counts, a failed one fails the nudge
            Some("tool-result") => {
                let call = text(payload, "call").unwrap_or_default();
                let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(false);
                if let Some(read) = self.mail.call_ended(session, &call, ok) {
                    let ids: Vec<&str> = read.ids.iter().map(String::as_str).collect();
                    let result = if ok { "read" } else { "failed, counts nothing" };
                    tracing::debug!(
                        "mail of {session} {result} by {}: {}",
                        read.route.as_str(),
                        ids.join(", ")
                    );
                }
            }
            // a request's tokens: part of the cost of the turn a nudge started (162022)
            Some("usage") => {
                if let Some(nudge) = self.mail.nudges.get_mut(session) {
                    nudge.spent(payload);
                }
            }
            Some("notice") if text(payload, "severity").as_deref() == Some("error") => {
                if let Some(nudge) = self.mail.nudges.get_mut(session) {
                    nudge.failed_by(mail::Why::Error);
                }
            }
            _ => {}
        }
    }

    /// a `mail-deliver` was asked (000032): each agent with mail it hasn't
    /// handled is nudged at once, its backoff begun again
    pub(super) fn mail_deliver_asked(&mut self) {
        if !self.settings.mail_prompts {
            return;
        }
        for session in self.mail.deliver_asked() {
            tracing::info!("mail-deliver: {session}'s unhandled mail is nudged now");
            self.mail_session(&session);
        }
    }

    /// a watcher's ^C: the turn the nudge started, if it runs, is cut short
    pub(super) fn mail_interrupted(&mut self, session: &str, payload: &Value) {
        if !self.settings.mail_prompts || !agent::is_interrupt(payload) {
            return;
        }
        if let Some(nudge) = self.mail.nudges.get_mut(session) {
            nudge.failed_by(mail::Why::Interrupt);
        }
    }

    /// the agents whose settle window or wait has ended get their nudge
    pub(super) fn mail_wake(&mut self, now: Instant) {
        let due: Vec<SessionId> = self
            .mail
            .nudges
            .iter()
            .filter(|(_, nudge)| nudge.wake.is_some_and(|at| now >= at))
            .map(|(session, _)| session.clone())
            .collect();
        for session in due {
            self.mail_session(&session);
        }
        let urgent: Vec<SessionId> = self
            .mail
            .urgent
            .iter()
            .filter(|(_, state)| state.wake.is_some_and(|at| now >= at))
            .map(|(session, _)| session.clone())
            .collect();
        for session in urgent {
            self.urgent_mail(&session);
        }
    }

    /// the session is an agent at its prompt with a mail nudge queued, and the log has not said
    /// it is stalled yet (`mail_stalled`, and its deadline in `next_deadline`)
    pub(super) fn mail_stall_pending(&self, live: &Session) -> bool {
        live.kind == agent::KIND
            && !live.mail_stalled_logged
            && live.queue.has(Source::Mail)
            && super::idle::at_prompt(live.runtime.summary())
            && live.mail_queued_at.is_some()
    }

    /// from the timer pass: an agent at its prompt with a mail nudge queued
    /// for over `MAIL_STALLED`, one info line with what holds it (145316);
    /// a queued nudge has no wake, so a lost retry leaves no other trace
    pub(super) fn mail_stalled(&mut self, now: Instant) {
        let stalled: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(_, live)| self.mail_stall_pending(live))
            .filter(|(_, live)| {
                live.mail_queued_at
                    .is_some_and(|at| now.saturating_duration_since(at) >= MAIL_STALLED)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for session in stalled {
            let held = self.pacing.holds(&session);
            let stopped = self.stop_holds(&session);
            let Some(live) = self.sessions.get_mut(&session) else {
                continue;
            };
            live.mail_stalled_logged = true;
            let age = live
                .mail_queued_at
                .map_or(0, |at| now.saturating_duration_since(at).as_secs());
            let what = [
                (held, "held by the pacer"),
                (stopped, "stopped after its turn"),
                (live.held_note.is_some(), "carry-on line held"),
                (live.held_task.is_some(), "task held"),
                (live.down.is_some(), "going down"),
                (live.viewing.is_some(), "viewing a file"),
                (live.queue.has(Source::Watcher), "a watcher's line is queued"),
            ]
            .iter()
            .filter(|(is, _)| *is)
            .map(|(_, what)| *what)
            .collect::<Vec<_>>();
            let what = if what.is_empty() {
                "nothing known holds it".to_owned()
            } else {
                what.join(", ")
            };
            let who = self
                .mail_address(&session)
                .unwrap_or_else(|| session.clone());
            tracing::info!(
                "{who} is at its prompt now, and its mail nudge, queued {age}s ago, is unsent: {what}"
            );
        }
    }

    /// the session's nudge, as its plan has it, through its queue and the
    /// pacer (`queue_mail`)
    pub(super) fn mail_session(&mut self, session: &str) {
        self.queue_mail(session);
        self.submit_if_idle(session);
        self.refresh(session);
    }

    /// MICA named its conversation: a stopped one runs again, mail marked for
    /// it is posted to it, and the recipient follows a watcher's session, or
    /// a watcher's line in a session mail started
    fn announced(&mut self, session: &str, payload: &Value) {
        let text = |field: &str| payload.get(field).and_then(Value::as_str).unwrap_or("");
        let stamp = text("stamp");
        if stamp.is_empty() {
            return;
        }
        let name = conversations::name(stamp, text("id"));
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        let before = live.conversation.replace(name.clone());
        let (microspace, by_watcher) = (live.location.clone(), !live.by_mail || live.watcher_line);
        self.mail
            .stopped
            .remove(&(microspace.clone(), conversations::stamp(&name).to_owned()));
        let moved = before.is_none_or(|before| !conversations::same(&before, &name));
        if moved && by_watcher {
            self.follow(&microspace, &name);
        }
        let stamp = conversations::stamp(&name);
        let marked: Vec<Key> = self
            .mail
            .stages
            .iter()
            .filter(|(key, stage)| matches!(stage, Stage::Marked(_)) && key.microspace == microspace)
            .map(|(key, _)| key.clone())
            .filter(|key| {
                key.target.conversation().is_none()
                    || self.key_stamp(key).as_deref() == Some(stamp)
            })
            .collect();
        for key in marked {
            self.post(key, session.into(), "it named its conversation");
        }
        self.reroute();
    }

    /// the conversation becomes its microspace's mail recipient, unless a
    /// live one is nominated (`fx-macromail recipient --follow`), and the
    /// mover then walks again so its report follows
    fn follow(&mut self, microspace: &str, conversation: &str) {
        let dir = workdir::resolve(&self.settings.root, microspace);
        if !macroharness_spaces::make::has_mail(&dir) {
            return;
        }
        let already = self.mail.inboxes.iter().any(|inbox| {
            self.location_of(&inbox.path).as_deref() == Some(microspace)
                && inbox
                    .recipient
                    .as_deref()
                    .is_some_and(|recipient| self.is_recipient(microspace, recipient, conversation))
        });
        if already {
            return;
        }
        self.change_recipient(&dir, Change::Follow, conversation, None);
    }

    /// run a recipient change; its result comes back as `RecipientSet`,
    /// with the request to answer, if a client asked for it
    pub(super) fn change_recipient(
        &mut self,
        dir: &Path,
        change: Change,
        conversation: &str,
        reply: Option<NominateReply>,
    ) {
        let tx = self.tx.clone();
        self.recipients.change(
            dir,
            change,
            conversation,
            Box::new(move |result| {
                let _ = tx.send(super::HubMsg::RecipientSet { result, reply });
            }),
        );
    }

    /// a recipient change is done: the mover walks again, so its report
    /// follows, and a client that asked is answered
    pub(super) fn recipient_set(
        &mut self,
        result: Result<(), String>,
        reply: Option<NominateReply>,
    ) {
        if result.is_ok() {
            if let Some(mover) = self.running(mover::KIND) {
                let live = self.sessions.get_mut(&mover).expect("running");
                live.instance.send(json!({ "type": "restart" }).to_string());
            }
        }
        match (result, reply) {
            (Ok(()), Some(reply)) => self.clients.send(
                reply.client,
                Outbound::Nominated {
                    req: reply.req,
                    location: reply.location,
                    conversation: reply.conversation,
                },
            ),
            (Err(message), Some(reply)) => {
                self.clients
                    .send(reply.client, Outbound::error(reply.req, None, message));
            }
            (Err(message), None) => tracing::warn!("{message}"),
            (Ok(()), None) => {}
        }
    }

    /// a client nominates a conversation as its microspace's mail recipient
    /// (`fx-macromail recipient --set`): it sticks until another is
    /// nominated, or the human stops its session
    pub(super) fn nominate(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: &str,
        conversation: &str,
    ) -> Result<(), Outbound> {
        let refuse = |message: String| Outbound::error(req.clone(), None, message);
        if self.settings.anonymous {
            return Err(refuse("no mail without a macrospace".into()));
        }
        let location = workdir::normalise(location)
            .ok_or_else(|| refuse(format!("location {location:?} is outside the root")))?;
        let dir = workdir::resolve(&self.settings.root, &location);
        if !macroharness_spaces::make::has_mail(&dir) {
            return Err(refuse(format!(
                "{location} has no mail (.microspace/mail/)"
            )));
        }
        let Some(id) = conversations::list(&dir)
            .into_iter()
            .find(|found| Known { id: found.id.clone(), stamp: found.stamp.clone() }.answers(conversation))
            .map(|found| found.id)
        else {
            return Err(refuse(format!(
                "{location} has no conversation {conversation}"
            )));
        };
        let reply = NominateReply {
            client,
            req,
            location,
            conversation: id.clone(),
        };
        self.change_recipient(&dir, Change::Nominate, &id, Some(reply));
        Ok(())
    }

    /// a session is gone: mail posted to it is marked, and a conversation a
    /// watcher stopped (or whose window closed) is noted with the time, so
    /// the mail waiting then doesn't start it, but later mail does. A
    /// conversation
    /// deleted is gone from disk, so its mail is routed afresh, as for any
    /// conversation that doesn't exist: nothing brings it back
    /// an agent's output line: a `hello` says whether its MICA reads its
    /// nudge's mail itself (`mail-in-prompt`), so its nudges carry the ids
    pub(super) fn mail_hello(&mut self, session: &str, payload: &Value) {
        if payload.get("type").and_then(Value::as_str) != Some("hello") {
            return;
        }
        let carries = payload
            .get("features")
            .and_then(Value::as_array)
            .is_some_and(|features| {
                features
                    .iter()
                    .any(|named| named == mail::HELLO_FEATURE_MAIL_IN_PROMPT)
            });
        if carries {
            self.mail.carries.insert(session.into());
        } else {
            self.mail.carries.remove(session);
        }
    }

    pub(super) fn mail_session_gone(&mut self, session: &str, live: &Session, reason: EndReason) {
        self.mail.carries.remove(session);
        // reads still waiting for a result count nothing (000032)
        self.mail.calls_dropped(session);
        if !self.settings.mail_prompts || reason == EndReason::Shutdown {
            return;
        }
        self.mail.keep_handled(session);
        self.mail.nudges.remove(session);
        self.mail.urgent.remove(session);
        if reason == EndReason::ConversationDeleted {
            self.mail.stages.retain(|_, stage| {
                !matches!(stage, Stage::Posted(posted) | Stage::Held(posted) if posted == session)
            });
            if let Some(conversation) = &live.conversation {
                let gone = (
                    live.location.clone(),
                    conversations::stamp(conversation).to_owned(),
                );
                self.mail.stopped.remove(&gone);
            }
            // routed afresh once the session's end is told (`Hub::output`)
            return;
        }
        // an exit is no Stop: its mail finds no agent, and the watchdog
        // starts one again; a Stop (or a closed window) stays stopped (a
        // shutdown returned above: this state is in memory and dies with
        // the harness, and the book's stops carry over a relaunch)
        // (so is an idle end: its mail starts the agent again)
        let left = if matches!(reason, EndReason::Exited | EndReason::Idle) {
            Reason::NoAgent
        } else {
            Reason::Stopped
        };
        for stage in self.mail.stages.values_mut() {
            if matches!(stage, Stage::Posted(posted) if posted == session) {
                *stage = Stage::Marked(left);
            }
        }
        // a Stop Now noted its time at the request (`mail_stop_now`)
        let stop_now = live.viewing.is_none()
            && live.down.as_ref().is_some_and(|down| down.then == Then::Stop);
        if let (true, Some(conversation)) = (
            matches!(reason, EndReason::Stopped | EndReason::LastWatcherLeft) && !stop_now,
            &live.conversation,
        ) {
            self.mail.stopped.insert(
                (
                    live.location.clone(),
                    conversations::stamp(conversation).to_owned(),
                ),
                microprotocol_util::clock::LocalTime::now().epoch,
            );
        }
        self.tell_marks();
    }

    /// a folder agent's Stop Now, at its request: its conversation is noted
    /// stopped now, so the mail waiting now doesn't start it again; that
    /// mail, posted to it, waits marked `stopped`; mail that comes while
    /// its MICA exits is held (`raise`), and routed afresh at the end
    pub(super) fn mail_stop_now(&mut self, session: &str) {
        if !self.settings.mail_prompts {
            return;
        }
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        if let Some(conversation) = &live.conversation {
            self.mail.stopped.insert(
                (
                    live.location.clone(),
                    conversations::stamp(conversation).to_owned(),
                ),
                microprotocol_util::clock::LocalTime::now().epoch,
            );
        }
        self.mail.keep_handled(session);
        for stage in self.mail.stages.values_mut() {
            if matches!(stage, Stage::Posted(posted) if posted == session) {
                *stage = Stage::Marked(Reason::Stopped);
            }
        }
        self.mail_changed();
    }

    /// a Stop Now turned into a restart before its MICA exited: the Stop is
    /// forgotten, and the mail it held or marked is raised again, to the
    /// session
    pub(super) fn mail_stop_undone(&mut self, session: &str) {
        if !self.settings.mail_prompts {
            return;
        }
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let location = live.location.clone();
        if let Some(conversation) = &live.conversation {
            let stamp = conversations::stamp(conversation).to_owned();
            self.mail.stopped.remove(&(location.clone(), stamp.clone()));
            self.mail_carry_on(&location, &stamp);
        }
        self.mail_released(session);
    }

    /// the mail held for the session (`hold`) is routed afresh: once a
    /// stopped session has ended it starts the agent again, as mail newer
    /// than the Stop
    pub(super) fn mail_released(&mut self, session: &str) {
        if !self.settings.mail_prompts {
            return;
        }
        let held: Vec<Key> = self
            .mail
            .stages
            .iter()
            .filter(|(_, stage)| matches!(stage, Stage::Held(held) if held == session))
            .map(|(key, _)| key.clone())
            .collect();
        if held.is_empty() {
            return;
        }
        for key in held {
            self.mail.stages.remove(&key);
            self.raise(key);
        }
        self.mail_changed();
    }

    /// the stop on the agent of `stamp` in `microspace` lifted: the mail it
    /// held is raised again
    pub(super) fn mail_carry_on(&mut self, microspace: &str, stamp: &str) {
        let held: Vec<Key> = self
            .mail
            .stages
            .iter()
            .filter(|(key, stage)| {
                **stage == Stage::Marked(Reason::Stopped) && key.microspace == microspace
            })
            .map(|(key, _)| key.clone())
            .filter(|key| self.key_stamp(key).as_deref() == Some(stamp))
            .collect();
        for key in held {
            self.mail.stages.remove(&key);
            self.raise(key);
        }
        self.mail_changed();
    }

    /// mail held elsewhere is raised again once its lock has gone
    pub(super) fn recheck_locks(&mut self) {
        self.lock_check = None;
        let held: Vec<Key> = self
            .mail
            .stages
            .iter()
            .filter(|(_, stage)| **stage == Stage::Marked(Reason::HeldElsewhere))
            .map(|(key, _)| key.clone())
            .collect();
        for key in held {
            let dir = workdir::resolve(&self.settings.root, &key.microspace);
            let free = key
                .target
                .conversation()
                .is_none_or(|id| !conversations::held(&dir, id));
            if free {
                self.mail.stages.remove(&key);
                self.raise(key);
            } else {
                self.lock_check = Some(Instant::now() + self.settings.lock_check);
            }
        }
        self.mail_changed();
    }

    /// the clients told of the marks, and each agent its mail: its prompt
    /// queued or withdrawn (and submitted, if it is idle), and its summary
    fn mail_changed(&mut self) {
        self.tell_marks();
        let agents: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(_, live)| live.kind == agent::KIND && live.viewing.is_none())
            .map(|(id, _)| id.clone())
            .collect();
        for session in agents {
            self.mail_session(&session);
        }
    }

    /// a conversation was renamed: its mail's keys take the new name, and
    /// the clients are told its marks under it
    pub(super) fn mail_renamed(&mut self, microspace: &str, stamp: &str, renamed: &str) {
        self.mail.renamed(microspace, stamp, renamed);
        self.tell_marks();
    }

    /// `mail-waiting` for each mark that is new or changed, `mail-cleared`
    /// for each gone, each a log line too (113104)
    fn tell_marks(&mut self) {
        let now = self.mail.marks();
        for line in mark_lines(&self.mail.told, &now) {
            tracing::info!("{line}");
        }
        for (key, &(reason, count)) in &now {
            if self.mail.told.get(key) != Some(&(reason, count)) {
                self.clients.send_all(&waiting(key, reason, count));
            }
        }
        for key in self.mail.told.keys().filter(|key| !now.contains_key(key)) {
            self.clients.send_all(&Outbound::MailCleared {
                microspace: key.microspace.clone(),
                conversation: key.target.conversation().map(str::to_owned),
            });
        }
        // a row's mail, marked or cleared: the tree is looked at again
        let changed = now != self.mail.told;
        self.mail.told = now;
        if changed {
            self.nav_follow();
        }
    }

    /// the marks as they stand, for a client just connected
    pub(super) fn mail_marks(&self) -> Vec<Outbound> {
        self.mail
            .told
            .iter()
            .map(|(key, &(reason, count))| waiting(key, reason, count))
            .collect()
    }

    /// the live agent session for a key's mail, and how it was found: on its
    /// conversation, by stamp (as MICA announced it, else as started);
    /// else holding its lock, while it has named no conversation; for a
    /// microspace with none, one whose conversation isn't named yet; the
    /// latest started. Never a session on another conversation
    fn agent_for(&self, key: &Key) -> Option<(SessionId, &'static str)> {
        let agents = || self.agents_in(&key.microspace).into_iter();
        let found = |(id, _): (&SessionId, &Session), how| (id.clone(), how);
        match &key.target {
            Target::Conversation(id) => {
                let stamp = self.key_stamp(key)?;
                if let Some(on) = agents()
                    .find(|(_, live)| Self::agent_stamp(live).as_deref() == Some(stamp.as_str()))
                {
                    return Some(found(on, "on its conversation"));
                }
                let dir = workdir::resolve(&self.settings.root, &key.microspace);
                let holder = conversations::holder(&dir, id)?;
                agents()
                    .find(|(_, live)| {
                        live.instance.pid() == Some(holder) && Self::agent_stamp(live).is_none()
                    })
                    .map(|holding| found(holding, "holding its lock"))
            }
            Target::New => agents()
                .find(|(_, live)| live.conversation.is_none())
                .map(|unnamed| found(unnamed, "not yet named")),
        }
    }

    /// the conversation of the microspace's latest live agent session
    fn latest_conversation(&self, microspace: &str) -> Option<String> {
        self.agents_in(microspace)
            .into_iter()
            .find_map(|(_, live)| live.conversation.clone())
    }

    /// the microspace's live agent sessions, the latest started first
    pub(super) fn agents_in(&self, microspace: &str) -> Vec<(&SessionId, &Session)> {
        let mut agents: Vec<(&SessionId, &Session)> = self
            .sessions
            .iter()
            .filter(|(_, live)| live.kind == agent::KIND && live.location == microspace)
            .collect();
        // ids are `s1`, `s2`, ...: by number, not as text
        agents.sort_by_key(|(id, _)| std::cmp::Reverse(id[1..].parse::<u64>().unwrap_or(0)));
        agents
    }

    /// a microbox's directory as a location in the macrospace
    /// each microspace's mail recipient, from the mover's latest report
    pub(super) fn mark_recipients(&self, items: &mut [MicrospaceInfo]) {
        let recipients: BTreeMap<String, (String, bool)> = self
            .mail
            .inboxes
            .iter()
            .filter_map(|inbox| {
                let recipient = inbox.recipient.clone()?;
                Some((self.location_of(&inbox.path)?, (recipient, inbox.nominated)))
            })
            .collect();
        for item in items {
            let found = recipients.get(&item.location);
            item.recipient = found.map(|(recipient, _)| recipient.clone());
            item.nominated = found.map(|&(_, nominated)| nominated);
        }
    }

    /// a report may have changed a recipient: the list the clients were
    /// told, with the report's recipients, goes to them if it differs
    fn recipients_reported(&mut self) {
        let Some(mut items) = self.listing.told.clone() else {
            return;
        };
        self.mark_recipients(&mut items);
        self.relisted(items, false);
    }

    pub(super) fn location_of(&self, path: &str) -> Option<String> {
        let path = Path::new(path);
        let root = &self.settings.root;
        let relative = path.strip_prefix(root).map(Path::to_owned).or_else(|_| {
            let canonical = root.canonicalize().unwrap_or_else(|_| PathBuf::from(root));
            path.strip_prefix(canonical).map(Path::to_owned)
        });
        let relative = relative.ok()?;
        let text = relative.to_str()?;
        workdir::normalise(if text.is_empty() { "." } else { text })
    }
}

/// the log lines for the marks that changed from `before` to
/// `now`: one for each mark new or changed, one for each gone
pub(super) fn mark_lines(
    before: &BTreeMap<Key, (Reason, usize)>,
    now: &BTreeMap<Key, (Reason, usize)>,
) -> Vec<String> {
    let whose = |key: &Key| match key.target.conversation() {
        Some(conversation) => format!("{}'s mail for {conversation}", key.microspace),
        None => format!("{}'s mail for a new agent", key.microspace),
    };
    let mut lines = Vec::new();
    for (key, &(reason, count)) in now {
        if before.get(key) != Some(&(reason, count)) {
            let why = match reason {
                Reason::Stopped => "stopped",
                Reason::HeldElsewhere => "held elsewhere",
                Reason::NoAgent => "no agent",
            };
            lines.push(format!(
                "mail: {} held ({why}), {count} waiting",
                whose(key)
            ));
        }
    }
    for key in before.keys().filter(|key| !now.contains_key(key)) {
        lines.push(format!("mail: {} no longer held", whose(key)));
    }
    lines
}

fn waiting(key: &Key, reason: Reason, count: usize) -> Outbound {
    Outbound::MailWaiting {
        microspace: key.microspace.clone(),
        conversation: key.target.conversation().map(str::to_owned),
        count,
        reason,
    }
}
