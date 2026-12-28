//! Phone notifications, as the hub drives them: the phones' tokens, each
//! client's focus (and so each session's `on-screen`), and the push rules.
//!
//! - **An ask** is an agent asking for approval or asking a question (its
//!   summary's `state`), or the mover holding mail (its `held`)
//! - **When an ask begins,** each phone gets an alert, unless a client has
//!   that session on screen
//! - **An ask still open after `Settings::ask_reminder`** (2 minutes) alerts
//!   every phone once more, on screen or not, whether its first alert went
//!   or not: a focus a client left stale (the human away from the Mac) can't
//!   hide it for long. The same alert, on the same collapse id, category
//!   and custom data, so Approve and Deny still answer it; those phones
//!   then count as alerted for its end. One reminder per ask; none for an
//!   ask answered, withdrawn, dismissed or replaced first (a replacing ask
//!   starts its own clock), for the cold-resume gate (its alert is the
//!   gathered one), with pushes off, or with no phone; a harness restarted
//!   mid-ask starts the clock again
//! - **When an ask ends** (answered, or the session gone), each phone gets
//!   a background push with the new badge; a phone that registered
//!   `ended-alert` and was alerted for that ask gets a quiet alert
//!   instead, on the same collapse id, saying where it was answered
//!   ("Answered on the Mac", "Answered on the iPhone", "Ended"), whether
//!   its app is connected or not (a connected app may be in the background,
//!   and the app never presents it in front)
//! - **A dismissal** (`dismiss`) marks the ask dismissed (summary
//!   `dismissed`): the other phones get the quiet "Dismissed", and the
//!   badge stops counting it, though the ask still waits
//! - **An approval's push** names the tool and its headline, carries the
//!   ask's id and the `approval` category, so the phone's Approve and Deny
//!   answer it by `decide`, and nothing newer; with `timed_approval` on, one
//!   that can open the five-minute pass (no read pass, not a Chrome tool's)
//!   goes as `approval-timed`, which adds Approve for 5 Minutes
//! - **Every other ask's push** (a question, Macromail's held mail, an
//!   approval with no ask id) carries the `question` category, with no
//!   actions, so the phone hears of its dismissal; Macromail's names its
//!   ask `held`
//! - **The audit log** (mitp 5.19.0) gets a `notification` entry for each
//!   ask's start (`asked`, with `pushed` 0 when it began on screen or
//!   pushes are off), its reminder (`reminded`, with `pushed`, the phones
//!   alerted, and `on_screen` at the reminder), its first dismissal
//!   (`dismissed`), its end (`ended`:
//!   `answered` when a client's reply reached it, else `withdrawn`); an
//!   agent's entries are by its
//!   conversation, with the gate's serial as `ask`, and Macromail's by the
//!   macrospace, with `ask` `held`. A newer ask replacing one ends the old
//!   one first. A push APNs refused is a line in the harness's log (since mitp
//!   6.9.0 no `push-failed` is written)
//! - **The phones** (mitp 6.9.0): an `access` `paired` when a token is
//!   first kept, its `client_name` null (mitp's field; no client sends
//!   maha a name, as maha's wire has no client `hello`), and an `access`
//!   `forgotten` when one is dropped (`why` `gone`: APNs said so; `removed`:
//!   `push-unregister`); each by the macrospace, the token only in its short
//!   form (`push::short`: the first eight hex digits of its SHA-256, no
//!   digit of the token)
//! - **The harness's log** (`Hub::with_ask_log`, at info) gets a line for
//!   each ask's beginning (`ask: SESSION KIND ID began (TOOL): on screen:
//!   yes|no, phones alerted: N`, the tool's name alone, never its command,
//!   and for an approval only), its end (`… answered on the Mac`, `…
//!   answered on the iPhone`, `… dismissed` or `… ended`, `after N.Ns`; a
//!   replaced ask's end before the newer one's beginning), and each change
//!   of a client's focus (`focus: client N: FROM -> TO`, `none` for no
//!   session; the same session again writes nothing), so a missed ask can
//!   be traced from that log alone

use std::path::Path;
use std::time::Instant;

use crate::wall_instant::WallInstant;

use serde_json::{json, Map, Value};

use super::{Handled, Hub, HubMsg, Settings};
use macroharness_push::{
    self as push, ApnsPusher, Config, Device, Environment, Message, Outcome, Push, Pusher,
};
use macroharness_sessions::agent;
use macroharness_sessions::mover;
use macroharness_wire::kind::{Asked, ClientId};
use macroharness_wire::wire::{Decision, Outbound, SessionId};
use microprotocol_util::audit::{cap_text, Who};

use super::auditing::{fields, tool_of};
use microprotocol::limits::{
    cold_resume_choices, yes_no_cancel_choices, Choice, YES_NO_TOOL,
};

/// the longest headline an approval's alert quotes, in characters
const HEADLINE: usize = 80;
/// the longest question an `ask-yes-no` alert quotes, in characters: it is
/// the agent's words to the human, so it gets more room than a tool's headline
const QUESTION_HEADLINE: usize = 240;
/// the category of an approval's alert: the phone's Approve and Deny
const APPROVAL_CATEGORY: &str = "approval";
/// the category of every other ask's alert (a question, Macromail's held
/// mail, an approval with no ask id): no actions, but the phone registers
/// it with the dismiss action, so iOS tells it of a dismissal
pub(super) const QUESTION_CATEGORY: &str = "question";
/// the same with Approve for 5 Minutes between (`decide` `five-minutes`),
/// for an approval that can open the five-minute pass, when the settings ask
const APPROVAL_TIMED_CATEGORY: &str = "approval-timed";
/// the category of the cold-resume gate's alert, one agent's or the
/// gathered one (mitp 6.6.0): Compact first, Send and Not now, each a
/// `decide` with that `choice` (`compact`, `send`, `cancel`) for every gate
/// the push's `gates` names
pub(super) const COLD_CATEGORY: &str = "cold-resume";
/// the category of an `ask-yes-no` alert (175824): Yes, No and Cancel, each a
/// `decide` with that `choice`
pub(super) const YES_NO_CATEGORY: &str = "yes-no-cancel";

/// whether a gate's choice ids are, as a set, those of `offered`
fn same_choices(ids: &[String], offered: Vec<Choice>) -> bool {
    let mut ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut offered: Vec<String> = offered.into_iter().map(|choice| choice.id).collect();
    ids.sort_unstable();
    offered.sort_unstable();
    ids.iter().copied().eq(offered.iter().map(String::as_str))
}

/// the push category a gate's choice ids name, as a set (scki's
/// `category(forChoices:)` reads the same): cold-resume's or yes-no's, else
/// none
pub(super) fn push_category(choices: &[String]) -> Option<&'static str> {
    if same_choices(choices, cold_resume_choices()) {
        Some(COLD_CATEGORY)
    } else if same_choices(choices, yes_no_cancel_choices()) {
        Some(YES_NO_CATEGORY)
    } else {
        None
    }
}
/// the cold-resume gates' one collapse id: one alert, however many wait
pub(super) const COLD_COLLAPSE: &str = "cold-resume";

/// a client's focus as the log names it: the session, or `none`
fn focus_name(session: Option<&str>) -> &str {
    session.unwrap_or("none")
}

/// a `decide`'s `decision` as the wire names it, for the log
fn decision_name(decision: Decision) -> &'static str {
    match decision {
        Decision::Approve => "approve",
        Decision::Deny => "deny",
        Decision::ReadPass => "read-pass",
        Decision::FiveMinutes => "five-minutes",
    }
}

/// what a session is asking for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    Approval,
    Question,
    Holding,
}

impl Ask {
    /// the ask a session's summary shows, if any
    fn of(kind: &str, summary: Option<&Value>) -> Option<Self> {
        let summary = summary?;
        if kind == agent::KIND {
            return match summary.get("state")?.as_str()? {
                "approval" => Some(Ask::Approval),
                "waiting" => Some(Ask::Question),
                _ => None,
            };
        }
        if kind == mover::KIND {
            let held = summary.get("held")?.as_u64()?;
            return (held > 0).then_some(Ask::Holding);
        }
        None
    }

    /// its `ask_kind` in the audit log
    fn audit_kind(self) -> &'static str {
        match self {
            Ask::Approval => "approval",
            Ask::Question => "question",
            Ask::Holding => "held",
        }
    }
}

/// Macromail's ask id, as `dismiss` and the summary's `dismissed` name it
pub(super) const HELD_ASK: &str = "held";

/// what an ask's `notification` entries carry: its key and who it is by,
/// kept from its start, as its session may be gone at its end
/// (`pub`, as `HubMsg::Pushed` carries it; the module is the hub's alone)
#[derive(Debug, Clone)]
pub struct About {
    ask: Option<String>,
    ask_kind: &'static str,
    who: Who,
}

impl About {
    /// an entry's fields: the event, the ask's key, then `more`
    fn entry(&self, event: &str, more: Vec<(&str, Value)>) -> Map<String, Value> {
        let mut pairs = vec![
            ("event", json!(event)),
            (
                "ask",
                self.ask.as_ref().map_or(Value::Null, |ask| json!(ask)),
            ),
            ("ask_kind", json!(self.ask_kind)),
        ];
        pairs.extend(more);
        fields(pairs)
    }
}

/// a session asking: what, and what its pushes say of it
#[derive(Debug, Clone)]
pub(super) struct Asking {
    ask: Ask,
    /// the agent's ask id (none for Macromail's)
    id: Option<String>,
    custom: Value,
    /// the phones its alert went to (none if it began on screen)
    alerted: Vec<String>,
    /// who last answered it: a remote client (the phone) or not (the Mac)
    answered_by: Option<bool>,
    /// dismissed on some device: off the badge, though it still waits
    dismissed: bool,
    /// when it began on a clock that counts sleep, for `ended`'s `waited_ms` (191031)
    asked_wall: WallInstant,
    /// its audit entries' key and author; none with the log off
    about: Option<About>,
    /// the cold-resume gate (mitp 6.6.0): its alert is the gathered one
    pub(super) cold: bool,
    /// its alert, as it began (none for the cold-resume gate's)
    alert: Option<Message>,
    /// when every phone is alerted once more, if it is still open; none
    /// once reminded, for the cold-resume gate, or with pushes off
    remind_at: Option<Instant>,
}

impl Asking {
    /// the id clients name it by: the agent's, or `held` for Macromail's
    pub(super) fn wire_id(&self) -> Option<&str> {
        match self.ask {
            Ask::Holding => Some(HELD_ASK),
            _ => self.id.as_deref(),
        }
    }
}

/// the pusher the settings ask for: none when there is no `apns.toml`
/// (said once, on stderr), or it won't read
pub(super) fn pusher(settings: &Settings) -> Option<Box<dyn Pusher>> {
    let file = settings.apns.as_deref()?;
    let started = Config::load(file).and_then(|config| match config {
        None => Err(format!(
            "no APNs key ({} isn't there): phone notifications are off",
            file.display()
        )),
        Some(config) => ApnsPusher::start(config),
    });
    match started {
        Ok(pusher) => Some(Box::new(pusher)),
        Err(why) => {
            tracing::warn!("{why}");
            None
        }
    }
}

impl Hub {
    pub(super) fn push_register(
        &mut self,
        client: ClientId,
        req: Option<String>,
        token: &str,
        environment: Environment,
        features: Vec<String>,
    ) -> Handled {
        let token =
            Device::token_of(token).map_err(|why| Outbound::error(req.clone(), None, why))?;
        let known = self.devices.iter().any(|device| device.token == token);
        self.devices.retain(|device| device.token != token);
        self.devices.push(Device {
            features,
            ..Device::new(token.clone(), environment)
        });
        self.remember();
        if !known {
            self.audit_phone("paired", &token, None);
        }
        let clients = &self.clients.0;
        self.push_clients.retain(|id, _| clients.contains_key(id));
        self.push_clients.insert(client, token);
        self.clients.send(client, Outbound::PushRegistered { req });
        Ok(())
    }

    pub(super) fn push_unregister(
        &mut self,
        client: ClientId,
        req: Option<String>,
        token: &str,
    ) -> Handled {
        let token =
            Device::token_of(token).map_err(|why| Outbound::error(req.clone(), None, why))?;
        let known = self.devices.iter().any(|device| device.token == token);
        self.devices.retain(|device| device.token != token);
        self.remember();
        if known {
            self.audit_phone("forgotten", &token, Some("removed"));
        }
        self.clients
            .send(client, Outbound::PushUnregistered { req });
        Ok(())
    }

    /// a phone's Approve or Deny (or a gate's `choice`): answers the
    /// session's approval `ask`, or is refused (that ask answered,
    /// replaced, or its session gone, or no such choice); `five-minutes` at
    /// a gate that opens no pass is answered, reported and audited as
    /// `approve` (110913); each one is logged, forwarded or refused
    pub(super) fn decide(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        ask: String,
        decision: Decision,
        choice: Option<String>,
    ) -> Handled {
        let from = if self.push_clients.contains_key(&client) {
            "phone"
        } else {
            "mac"
        };
        let asked_for = match &choice {
            Some(choice) => format!("choice {choice}"),
            None => decision_name(decision).to_owned(),
        };
        let Some(live) = self.sessions.get_mut(&session) else {
            tracing::info!(
                "decide: {session} ask {ask} {asked_for} from {from}: refused: no session {session}"
            );
            return Err(super::no_session(req, &session));
        };
        let asked = Self::audit_asked(live.runtime.as_ref());
        let answered = match &choice {
            Some(choice) => live.runtime.choose(&ask, choice),
            None => live.runtime.decide(&ask, decision),
        };
        let forward = answered.map_err(|message| {
            tracing::info!("decide: {session} ask {ask} {asked_for} from {from}: refused: {message}");
            Outbound::error(req.clone(), Some(&session), message)
        })?;
        // 110913: `five-minutes` at a gate that opens no pass approved that
        // call alone (the agent sent `y`), so it is reported and audited so
        let decision = if decision == Decision::FiveMinutes
            && choice.is_none()
            && asked.as_ref().is_some_and(|asked| asked.id == ask && !asked.five_minutes)
        {
            Decision::Approve
        } else {
            decision
        };
        let sent = match &choice {
            Some(choice) => choice.as_str(),
            None => decision.answer(),
        };
        tracing::info!("decide: {session} ask {ask} {asked_for} from {from}: forwarded {sent}");
        // the answer is on its way to MICA before the phone hears it went
        self.answering(client, &session);
        if decision == Decision::Approve && choice.is_none() {
            self.pacing_yes_given(&session, client, asked.as_ref());
        }
        self.forward(&session, forward);
        self.audit_decided(&session, client, asked, decision, choice.as_deref());
        self.clients.send(
            client,
            Outbound::Decided {
                req,
                session: session.clone(),
                ask,
                decision,
            },
        );
        Ok(())
    }

    /// a client's line reaches a session that asks: if it ends the ask, it
    /// was answered there (a client that registered a phone's token is the
    /// phone; any other, a remote Mac's included, is the Mac)
    pub(super) fn answering(&mut self, client: ClientId, session: &str) {
        let phone = self.push_clients.contains_key(&client);
        if let Some(asking) = self.asks.get_mut(session) {
            asking.answered_by = Some(phone);
        }
    }

    /// a device's dismissal of the session's open `ask`: marked dismissed
    /// (off the badge, the ask still waiting), told every client in the
    /// summary, and the other phones' alerts replaced by "Dismissed"
    pub(super) fn dismiss(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        ask: String,
    ) -> Handled {
        if !self.sessions.contains_key(&session) {
            return Err(super::no_session(req, &session));
        }
        let Some(asking) = self
            .asks
            .get_mut(&session)
            .filter(|asking| asking.wire_id() == Some(ask.as_str()))
        else {
            return Err(Outbound::error(
                req,
                Some(&session),
                format!("{ask} isn't the session's open ask"),
            ));
        };
        let first = !std::mem::replace(&mut asking.dismissed, true);
        let (alerted, mut custom) = (asking.alerted.clone(), asking.custom.clone());
        let about = asking.about.clone();
        self.clients.send(
            client,
            Outbound::Dismissed {
                req,
                session: session.clone(),
                ask,
            },
        );
        if first {
            if let Some(about) = &about {
                let entry = about.entry(
                    "dismissed",
                    vec![("client", json!(self.client_kind(client)))],
                );
                self.audit.append(about.who.clone(), "notification", entry);
            }
            custom["ended"] = true.into();
            let mine = self.push_clients.get(&client).cloned();
            let messages = self.end_messages(&session, &alerted, "Dismissed", mine.as_deref());
            self.push_each(messages, &custom, about.as_ref());
            self.refresh(&session);
        }
        Ok(())
    }

    /// the open ask's id, if a device dismissed it, while the summary shows
    /// that ask still
    pub(super) fn dismissed(&self, session: &str, summary: Option<&Value>) -> Option<String> {
        let asking = self.asks.get(session).filter(|asking| asking.dismissed)?;
        let live = self.sessions.get(session)?;
        if Ask::of(&live.kind, summary) != Some(asking.ask) {
            return None;
        }
        let now = live.runtime.asking().map(|asked| asked.id);
        (now == asking.id).then(|| asking.wire_id().map(str::to_owned))?
    }

    /// the client's focus moves: both sessions' `on-screen` may change
    pub(super) fn focus(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: Option<SessionId>,
    ) -> Handled {
        if let Some(session) = &session {
            if !self.sessions.contains_key(session) {
                return Err(super::no_session(req, session));
            }
        }
        let Some(entry) = self.clients.0.get_mut(&client) else {
            return Ok(());
        };
        let before = std::mem::replace(&mut entry.focus, session.clone());
        if before != session {
            (self.ask_log)(&format!(
                "focus: client {client}: {} -> {}",
                focus_name(before.as_deref()),
                focus_name(session.as_deref())
            ));
        }
        self.clients.send(
            client,
            Outbound::Focused {
                req,
                session: session.clone(),
            },
        );
        for touched in [before, session].into_iter().flatten() {
            self.refresh(&touched);
        }
        Ok(())
    }

    /// the client has nothing on screen any more (it dropped, or left)
    pub(super) fn unfocus(&mut self, client: ClientId) {
        let before = self
            .clients
            .0
            .get_mut(&client)
            .and_then(|entry| entry.focus.take());
        if let Some(session) = before {
            (self.ask_log)(&format!("focus: client {client}: {session} -> none"));
            self.refresh(&session);
        }
    }

    /// a phone has the session on screen: the only focus that may silence
    /// a push, since a Mac window's focus says nothing of the phone
    pub(super) fn phone_on_screen(&self, session: &str) -> bool {
        self.clients.0.iter().any(|(client, entry)| {
            entry.focus.as_deref() == Some(session) && self.push_clients.contains_key(client)
        })
    }

    /// some client has the session on screen
    pub(super) fn on_screen(&self, session: &str) -> bool {
        self.clients
            .0
            .values()
            .any(|entry| entry.focus.as_deref() == Some(session))
    }

    /// the session's summary, as it is now: an ask beginning pushes an
    /// alert (unless the session is on screen), one ending a background push
    pub(super) fn track_ask(&mut self, session: &str, summary: Option<&Value>) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let ask = Ask::of(&live.kind, summary);
        let asked = ask.and(live.runtime.asking());
        let id = asked.as_ref().map(|asked| asked.id.clone());
        let before = self
            .asks
            .get(session)
            .map(|asking| (asking.ask, asking.id.clone()));
        if ask.map(|ask| (ask, id.clone())) == before {
            return;
        }
        // a newer ask replaces the session's last one (its alert too, by
        // the collapse id), with no background push between to take it away
        let Some(ask) = ask else {
            return self.ask_ended(session);
        };
        let mut was_cold = false;
        if let Some(old) = self.asks.remove(session) {
            self.audit_ask_ended(session, &old);
            was_cold = old.cold;
        }
        let mut custom = self.custom(session, summary);
        let wire_id = match ask {
            Ask::Holding => Some(HELD_ASK),
            _ => id.as_deref(),
        };
        if let Some(wire_id) = wire_id {
            custom["ask"] = wire_id.into();
        }
        add_choices(&mut custom, summary);
        let on_screen = self.phone_on_screen(session);
        let mac_focus = !on_screen && self.on_screen(session);
        let alerted = if on_screen {
            Vec::new()
        } else {
            self.devices.iter().map(|d| d.token.clone()).collect()
        };
        let name = self.name(session, summary);
        let gate_category = match (ask, asked.as_ref()) {
            (Ask::Approval, Some(asked)) => push_category(&asked.choices),
            _ => None,
        };
        let cold = gate_category == Some(COLD_CATEGORY);
        let (text, category) = match ask {
            Ask::Approval => (
                approval_text(&name, asked.as_ref()),
                if let Some(category) = gate_category {
                    category
                } else {
                    match asked.as_ref() {
                        Some(asked) if self.settings.timed_approval && asked.five_minutes => {
                            APPROVAL_TIMED_CATEGORY
                        }
                        Some(_) => APPROVAL_CATEGORY,
                        // nothing for Approve and Deny to answer
                        None => QUESTION_CATEGORY,
                    }
                },
            ),
            Ask::Question => (format!("{name} has a question"), QUESTION_CATEGORY),
            Ask::Holding => ("Macromail is holding a message".into(), QUESTION_CATEGORY),
        };
        let about = self.ask_about(session, ask, wire_id.map(str::to_owned));
        let asked_at = Instant::now();
        let asked_wall = WallInstant::now();
        let alert = (!cold).then(|| Message::Alert {
            text: text.clone(),
            collapse_id: session.into(),
            category: Some(category.to_owned()),
        });
        let remind_at = (!cold && self.pusher.is_some())
            .then(|| asked_at + self.settings.ask_reminder);
        let pushed = if on_screen || self.pusher.is_none() {
            0
        } else {
            alerted.len()
        };
        if let Some(about) = &about {
            let subject = asked
                .as_ref()
                .and_then(|asked| asked.subject.as_deref())
                .map(|subject| match ask {
                    Ask::Approval => tool_of(subject),
                    _ => cap_text(subject),
                });
            let session_kind = if ask == Ask::Holding {
                "mover"
            } else {
                "agent"
            };
            let entry = about.entry(
                "asked",
                vec![
                    ("session_kind", json!(session_kind)),
                    (
                        "subject",
                        subject.map_or(Value::Null, |subject| json!(subject)),
                    ),
                    ("text", json!(cap_text(&text))),
                    ("category", json!(category)),
                    ("pushed", json!(pushed)),
                    ("on_screen", json!(on_screen)),
                ],
            );
            self.audit.append(about.who.clone(), "notification", entry);
        }
        // the tool's name alone, never its command
        let tool = match (ask, asked.as_ref().and_then(|asked| asked.subject.as_deref())) {
            (Ask::Approval, Some(subject)) => format!(" ({})", tool_of(subject)),
            _ => String::new(),
        };
        (self.ask_log)(&format!(
            "ask: {session} {} {} began{tool}: on screen: {}, phones alerted: {pushed}",
            ask.audit_kind(),
            wire_id.unwrap_or("-"),
            match (on_screen, mac_focus) {
                (true, _) => "yes (a phone has it showing)",
                (false, true) => "no (a Mac window's focus doesn't silence the phone)",
                (false, false) => "no",
            },
        ));
        self.asks.insert(
            session.into(),
            Asking {
                ask,
                id,
                custom: custom.clone(),
                alerted,
                answered_by: None,
                dismissed: false,
                asked_wall,
                about: about.clone(),
                cold,
                alert: alert.clone(),
                remind_at,
            },
        );
        if cold {
            // the first gate alerts; one joining it updates the alert quietly
            let joined = self.asks.values().filter(|other| other.cold).count() > 1;
            return self.cold_push(joined);
        }
        if was_cold {
            // the gathered alert loses this one
            self.cold_push(true);
        }
        if on_screen {
            return;
        }
        if let Some(alert) = alert {
            self.push_all(&alert, &custom, about.as_ref());
        }
    }

    /// the next ask reminder due, if any
    pub(super) fn reminders_deadline(&self) -> Option<Instant> {
        self.asks.values().filter_map(|asking| asking.remind_at).min()
    }

    /// each ask whose reminder is due: every phone alerted once more
    pub(super) fn reminders_due(&mut self, now: Instant) {
        let due: Vec<SessionId> = self
            .asks
            .iter()
            .filter(|(_, asking)| asking.remind_at.is_some_and(|at| now >= at))
            .map(|(session, _)| session.clone())
            .collect();
        for session in due {
            self.remind(&session);
        }
    }

    /// the session's open ask, reminded: its alert again, to every phone,
    /// which then count as alerted for its end; never twice, and never once
    /// it was dismissed (a `reminded` entry only for a reminder that went)
    fn remind(&mut self, session: &str) {
        let on_screen = self.phone_on_screen(session);
        let phones: Vec<String> = self.devices.iter().map(|d| d.token.clone()).collect();
        let pushes_on = self.pusher.is_some();
        let Some(asking) = self.asks.get_mut(session) else {
            return;
        };
        asking.remind_at = None;
        if asking.dismissed || !pushes_on || phones.is_empty() {
            return;
        }
        let Some(alert) = asking.alert.clone() else {
            return;
        };
        for phone in &phones {
            if !asking.alerted.contains(phone) {
                asking.alerted.push(phone.clone());
            }
        }
        let (custom, about) = (asking.custom.clone(), asking.about.clone());
        if let Some(about) = &about {
            let entry = about.entry(
                "reminded",
                vec![
                    ("pushed", json!(phones.len())),
                    ("on_screen", json!(on_screen)),
                ],
            );
            self.audit.append(about.who.clone(), "notification", entry);
        }
        self.push_all(&alert, &custom, about.as_ref());
    }

    /// an ask's audit key and author, as it begins; none with the log off
    /// or before an agent's conversation is known
    fn ask_about(&self, session: &str, ask: Ask, wire_id: Option<String>) -> Option<About> {
        if !self.audit.is_on() {
            return None;
        }
        let who = match ask {
            Ask::Holding => Who::new(None, None, &self.settings.root.display().to_string()),
            _ => self.audit_who(session)?,
        };
        Some(About {
            ask: wire_id,
            ask_kind: ask.audit_kind(),
            who,
        })
    }

    /// an ask's `ended` entry, and its line in the log; the session's last
    /// ask is now this one (while the session lives, for `audit-notified`)
    pub(super) fn audit_ask_ended(&mut self, session: &str, asking: &Asking) {
        let how = match asking.answered_by {
            Some(false) => "answered on the Mac",
            Some(true) => "answered on the iPhone",
            None if asking.dismissed => "dismissed",
            None => "ended",
        };
        let waited_time = asking.asked_wall.elapsed();
        (self.ask_log)(&format!(
            "ask: {session} {} {} {how}, after {:.1}s",
            asking.ask.audit_kind(),
            asking.wire_id().unwrap_or("-"),
            waited_time.as_secs_f64(),
        ));
        if self.sessions.contains_key(session) {
            if let Some(id) = asking.wire_id() {
                self.last_asks.insert(session.into(), id.to_owned());
            }
        } else {
            self.last_asks.remove(session);
        }
        let Some(about) = &asking.about else {
            return;
        };
        let (outcome, place) = match asking.answered_by {
            Some(true) => ("answered", json!("phone")),
            Some(false) => ("answered", json!("mac")),
            None => ("withdrawn", Value::Null),
        };
        let waited = u64::try_from(waited_time.as_millis()).unwrap_or(u64::MAX);
        let entry = about.entry(
            "ended",
            vec![
                ("outcome", json!(outcome)),
                ("where", place),
                ("waited_ms", json!(waited)),
                ("clock", json!("wall")),
            ],
        );
        self.audit.append(about.who.clone(), "notification", entry);
    }

    /// the session asks no more (answered, or gone): the badges go down,
    /// and the alert is replaced where it can be
    pub(super) fn ask_ended(&mut self, session: &str) {
        let Some(asking) = self.asks.remove(session) else {
            if !self.sessions.contains_key(session) {
                self.last_asks.remove(session);
            }
            return;
        };
        self.audit_ask_ended(session, &asking);
        let about = asking.about;
        let mut custom = asking.custom;
        custom["ended"] = true.into();
        if asking.dismissed {
            // its alerts already say "Dismissed": the badge alone
            return self.push_all(&Message::Background, &custom, about.as_ref());
        }
        let text = match asking.answered_by {
            Some(false) => "Answered on the Mac",
            Some(true) => "Answered on the iPhone",
            None => "Ended",
        };
        if asking.cold && self.asks.values().any(|other| other.cold) {
            // the gathered alert stays, for the gates left
            return self.cold_push(true);
        }
        // the last cold gate: the gathered alert may have gone to phones
        // this gate's own alert never reached, so its end goes to all
        let (collapse, alerted) = if asking.cold {
            (
                COLD_COLLAPSE,
                self.devices.iter().map(|d| d.token.clone()).collect(),
            )
        } else {
            (session, asking.alerted)
        };
        let messages = self.end_messages(collapse, &alerted, text, None);
        self.push_each(messages, &custom, about.as_ref());
    }

    /// each phone's end push: the quiet alert `text` to a phone that
    /// offers it and was `alerted` (bar `except`), else a background push
    pub(super) fn end_messages(
        &self,
        session: &str,
        alerted: &[String],
        text: &str,
        except: Option<&str>,
    ) -> Vec<(Device, Message)> {
        self.devices
            .iter()
            .map(|device| {
                let quiet = device.offers(push::ENDED_ALERT)
                    && alerted.contains(&device.token)
                    && except != Some(device.token.as_str());
                let message = if quiet {
                    Message::Quiet {
                        text: text.into(),
                        collapse_id: session.into(),
                    }
                } else {
                    Message::Background
                };
                (device.clone(), message)
            })
            .collect()
    }

    /// how a push went: a token APNs calls gone is forgotten (`access`
    /// `forgotten` `gone`); a refusal is a log line, naming the
    /// ask it was about and the phone by its short form
    pub(super) fn pushed(&mut self, token: &str, outcome: Outcome, about: Option<About>) {
        let ask = about
            .as_ref()
            .map(|about| {
                let key = about.ask.as_deref().unwrap_or(about.ask_kind);
                format!(" (ask {key})")
            })
            .unwrap_or_default();
        let device = push::short(token);
        match outcome {
            Outcome::Sent => {}
            Outcome::Gone => {
                tracing::info!("APNs says phone {device} is gone{ask}; forgetting it");
                let known = self.devices.iter().any(|device| device.token == token);
                self.devices.retain(|device| device.token != token);
                self.remember();
                if known {
                    self.audit_phone("forgotten", token, Some("gone"));
                }
            }
            Outcome::Failed(why) => {
                tracing::warn!("can't push to phone {device}{ask}: {why}");
            }
        }
    }

    /// an `access` entry for a phone: `paired`, or `forgotten` and why; the
    /// token only in its short form
    fn audit_phone(&self, event: &str, token: &str, why: Option<&str>) {
        if !self.audit.is_on() {
            return;
        }
        let mut entry = fields(vec![
            ("event", json!(event)),
            ("device", json!(push::short(token))),
            ("why", why.map_or(Value::Null, |why| json!(why))),
        ]);
        if event == "paired" {
            // the registering client's name: none yet, so null, kept
            entry.insert("client_name".into(), Value::Null);
        }
        self.audit.append(
            self.harness_who(),
            microprotocol_util::audit::KIND_ACCESS,
            entry,
        );
    }

    /// one push to every phone
    pub(super) fn push_all(&mut self, message: &Message, custom: &Value, about: Option<&About>) {
        let messages = self
            .devices
            .iter()
            .map(|device| (device.clone(), message.clone()))
            .collect();
        self.push_each(messages, custom, about);
    }

    /// each phone its own push, with the badge: the asks not dismissed
    pub(super) fn push_each(
        &mut self,
        messages: Vec<(Device, Message)>,
        custom: &Value,
        about: Option<&About>,
    ) {
        let badge = self.asks.values().filter(|a| !a.dismissed).count();
        let Some(pusher) = self.pusher.as_mut() else {
            return;
        };
        let thread_id = if self.settings.anonymous {
            "anonymous".to_owned()
        } else {
            self.settings.root.display().to_string()
        };
        for (device, message) in messages {
            let tx = self.tx.clone();
            let token = device.token.clone();
            let about = about.cloned();
            pusher.push(
                Push {
                    device,
                    message,
                    badge,
                    thread_id: thread_id.clone(),
                    custom: custom.clone(),
                },
                Box::new(move |outcome| {
                    let _ = tx.send(HubMsg::Pushed {
                        token,
                        outcome,
                        about,
                    });
                }),
            );
        }
    }

    /// what the app needs to find the harness from a notification
    pub(super) fn harness_custom(&self) -> Value {
        let mut harness = json!({});
        if self.settings.anonymous {
            harness["anonymous"] = true.into();
        } else {
            harness["root"] = self.settings.root.display().to_string().into();
        }
        if let Some(id) = self.settings.host.as_ref().and_then(|host| host.id.clone()) {
            harness["host"] = id.into();
        }
        json!({ "harness": harness })
    }

    /// what the app needs to open the session from the notification
    pub(super) fn custom(&self, session: &str, summary: Option<&Value>) -> Value {
        let live = &self.sessions[session];
        let mut custom = self.harness_custom();
        custom["session"] = session.into();
        custom["kind"] = live.kind.clone().into();
        custom["location"] = live.location.clone().into();
        if let Some(conversation) = summary.and_then(|summary| summary.get("conversation")) {
            custom["conversation"] = conversation.clone();
        }
        custom
    }

    /// the session as a notification names it: its conversation's title,
    /// else its folder's name
    pub(super) fn name(&self, session: &str, summary: Option<&Value>) -> String {
        if let Some(title) = summary
            .and_then(|summary| summary.get("title"))
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
        {
            return title.to_owned();
        }
        let location = &self.sessions[session].location;
        Path::new(location)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(location)
            .to_owned()
    }
}

/// an approval's alert: the session, then the tool and its headline
/// (`tabs needs your approval: run-shell `cargo build``), the headline cut
/// to [`HEADLINE`] characters
/// an approval's `choices` and `default`, from its summary's `pending`, on
/// its push's custom part (absent when it offers none)
pub(super) fn add_choices(custom: &mut Value, summary: Option<&Value>) {
    let Some(pending) = summary.and_then(|summary| summary.get("pending")) else {
        return;
    };
    for key in ["choices", "default"] {
        if let Some(value) = pending.get(key) {
            custom[key] = value.clone();
        }
    }
}

fn approval_text(name: &str, asked: Option<&Asked>) -> String {
    if let Some(question) = asked
        .filter(|asked| push_category(&asked.choices) == Some(YES_NO_CATEGORY))
        .and_then(|asked| asked.subject.as_deref())
        .and_then(|subject| subject.strip_prefix(YES_NO_TOOL))
        .and_then(|rest| rest.strip_prefix(": "))
    {
        return format!("{name} asks: {}", cut_to(question, QUESTION_HEADLINE));
    }
    let asks = format!("{name} needs your approval");
    let Some(subject) = asked
        .and_then(|asked| asked.subject.as_deref())
        .map(str::trim)
        .filter(|subject| !subject.is_empty())
    else {
        return asks;
    };
    let Some((tool, headline)) = subject
        .split_once(": ")
        .map(|(tool, headline)| (tool.trim(), headline.trim()))
        .filter(|(tool, headline)| !tool.is_empty() && !headline.is_empty())
    else {
        return format!("{asks}: {}", cut(subject));
    };
    format!("{asks}: {tool} `{}`", cut(headline))
}

/// `text` on one line, cut to [`HEADLINE`] characters (an ellipsis ends
/// what was cut)
fn cut(text: &str) -> String {
    cut_to(text, HEADLINE)
}

/// `text` on one line, cut to `limit` characters
fn cut_to(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= limit {
        return line;
    }
    let kept: String = line.chars().take(limit - 1).collect();
    format!("{}…", kept.trim_end())
}
