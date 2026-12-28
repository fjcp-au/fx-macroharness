//! The idle end (the suite's design repo's 105853 design): the automatic archive's
//! first step. An agent another agent started, not kept awake, that has sat
//! idle for `end-idle-after-minutes` is ended, with no model call and no
//! mail; it stays on disk, and mail starts it again. The retire sweep
//! archives it later.
//!
//! - **When:** at each look of the automatic archive (`archive_look`), before
//!   its own checks; off with `end-idle-after-minutes = 0` or
//!   `auto-archive = false`
//! - **The clock:** the wall clock less the book entry's `changed`, so a
//!   Mac's sleep counts and a relaunch keeps it; a clock set back ends
//!   nothing
//! - **Which:** an agent session whose `starter` names an agent (never
//!   `human`, none, or not yet read), not kept awake, not starred, not the
//!   mail recipient, whose book entry is `idle` or `paused`
//! - **Refused** (logged once per agent and reason): mid-turn, at a question
//!   or an approval; limited; coming down, being put to sleep or with lines
//!   queued; a shell command running; mail routed to it (kept mail too); a
//!   reminder pending; about to resume; being archived, moved, renamed or
//!   deleted
//! - **How:** as for an archive (`agent_down_idle`): MICA's input closes, and
//!   the session ends `idle`; no stop mark and no stop time, no `ended`
//!   mark, no book entry, so mail starts it again

use std::collections::{BTreeMap, BTreeSet};

use super::auto_archive::epoch_now;
use super::resuming::{self, epoch_of};
use super::*;
use microprotocol::agents::STARTER_FELIX;
use microprotocol::agents::AgentState;

/// the idle end's own state
#[derive(Debug, Default)]
pub(super) struct IdleEnd {
    /// the refusals already logged: `(session, why)`
    noted: BTreeSet<(String, &'static str)>,
    /// the minutes each agent being ended had been idle, for its audit
    /// entry (`audit_ending`)
    pub(super) minutes: BTreeMap<String, u64>,
}

impl Hub {
    /// end every agent that has been idle long enough and is not refused
    pub(super) fn idle_end_look(&mut self) {
        let after = self.settings.end_idle_after;
        // an anonymous harness keeps no book
        if after.is_zero() || self.settings.anonymous {
            return;
        }
        let now = epoch_now();
        let sessions: Vec<SessionId> = self.sessions.keys().cloned().collect();
        self.idle_end.noted.retain(|(session, _)| sessions.contains(session));
        for session in sessions {
            let Some(minutes) = self.idle_for(&session, now, after) else {
                continue;
            };
            match self.idle_refusal(&session) {
                Ok(()) => {
                    let place = self.idle_place(&session);
                    (self.sweeping.log)(&format!(
                        "idle end: {place}: ended after {minutes} minutes idle"
                    ));
                    self.idle_end.minutes.insert(session.clone(), minutes);
                    self.agent_down_idle(session);
                }
                Err(why) => {
                    if self.idle_end.noted.insert((session.clone(), why)) {
                        let place = self.idle_place(&session);
                        (self.sweeping.log)(&format!("idle end: {place}: not ended: {why}"));
                    }
                }
            }
        }
    }

    /// `location: stamp` of a session, for the log
    fn idle_place(&self, session: &str) -> String {
        self.sessions.get(session).map_or_else(String::new, |live| {
            format!(
                "{}: {}",
                live.location,
                resuming::stamp_of(live).unwrap_or_default()
            )
        })
    }

    /// the whole minutes the agent has been idle, when it is one the idle
    /// end may take and has been idle for `after`
    fn idle_for(&self, session: &str, now: i64, after: Duration) -> Option<u64> {
        let live = self.sessions.get(session)?;
        if live.kind != agent::KIND || live.viewing.is_some() {
            return None;
        }
        let (_, fields) = live.agent_fields.as_ref()?;
        let starter = fields.starter.as_deref()?;
        if starter == STARTER_FELIX || !starter.contains('/') || fields.stay_awake {
            return None;
        }
        let stamp = resuming::stamp_of(live)?;
        let entry = self
            .remembered
            .agents
            .iter()
            .find(|entry| entry.microspace == live.location && entry.stamp == stamp)?;
        if !matches!(entry.state, AgentState::Idle | AgentState::Paused) {
            return None;
        }
        let since = epoch_of(entry.changed.as_deref()?)?;
        let age = u64::try_from(now.checked_sub(since)?).ok()?;
        (age >= after.as_secs()).then_some(age / 60)
    }

    /// why an agent that is due is not ended now
    fn idle_refusal(&self, session: &str) -> Result<(), &'static str> {
        let live = &self.sessions[session];
        let (_, fields) = live.agent_fields.as_ref().expect("checked");
        let stamp = resuming::stamp_of(live).expect("checked");
        let location = live.location.as_str();
        let summary = live.runtime.summary();
        let state = resuming::state_of(live);
        if state == Some(AgentState::Limited) {
            return Err("limited: the resume queue owns it");
        }
        if !matches!(state, Some(AgentState::Idle | AgentState::Paused))
            || !super::idle::at_prompt(summary)
        {
            return Err("mid-turn, at a question or at an approval");
        }
        if live.down.is_some() {
            return Err("coming down already");
        }
        if live.pausing.is_some() {
            return Err("being put to sleep");
        }
        if !live.queue.is_empty() {
            return Err("lines queued");
        }
        let shell_busy = live
            .shells
            .as_ref()
            .is_some_and(|shells| shells.summary().iter().any(|shell| shell.busy || shell.command.is_some()));
        if shell_busy {
            return Err("a shell command is running");
        }
        if self.mail_count_for(location, &stamp) > 0 {
            return Err("mail is routed to it");
        }
        if self.reminders_pending(location, &stamp) {
            return Err("a reminder is pending");
        }
        if self.resume_holds(location, &stamp) {
            return Err("about to resume");
        }
        let by_id = |busy: &dyn Fn(&str, &str) -> bool| {
            live.conversation
                .as_deref()
                .is_some_and(|id| busy(location, id))
        };
        if self.archive_after.contains_key(session)
            || self.renaming(location, &stamp)
            || self.moving.moving_now(session)
            || by_id(&|at, id| self.archiving_now(at, id))
            || by_id(&|at, id| self.deleting_now(at, id))
        {
            return Err("being archived, moved, renamed or deleted");
        }
        if fields.starred {
            return Err("starred");
        }
        if live.conversation.as_deref().is_some_and(|conversation| {
            self.mail
                .inboxes
                .iter()
                .filter(|inbox| self.location_of(&inbox.path).as_deref() == Some(location))
                .filter_map(|inbox| inbox.recipient.as_deref())
                .any(|recipient| self.is_recipient(location, recipient, conversation))
        }) {
            return Err("the mail recipient");
        }
        Ok(())
    }
}
