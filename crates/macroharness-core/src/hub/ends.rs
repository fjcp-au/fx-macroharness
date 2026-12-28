//! An agent's last end, and its Failed wake count (the suite's design repo's
//! `docs/2026-12-01-agent-states-design.md`, "The `conversations` items"
//! and "Failed and mail").
//!
//! - **The last end:** a session that ends by itself is `exited` (code 0)
//!   or `failed` (another code, or a signal); Stop Now, a close or a
//!   shutdown writes nothing; a start clears it
//! - **Kept by (microspace, stamp),** in the state file's `ends`, so an off
//!   agent's row still says it after a relaunch
//! - **The fail count:** each start for mail of a `failed` agent adds one;
//!   at [`MAX_FAILS`] mail starts it no more (its mail waits as `no-agent`)
//! - **Back to 0** when a turn of the agent ends, or when the human starts,
//!   restarts or carries it on; the human's own start is never counted

use std::collections::{BTreeMap, BTreeSet};

use macroharness_sessions::viewer::{End, RememberedEnd};
use microprotocol::agents::{AgentStatus, StopState};

use super::starting::microspace_of;
use super::*;

/// the starts for mail of a failed agent, in a row, after which mail
/// starts it no more
pub(super) const MAX_FAILS: u32 = 10;

/// an agent's last end and its fail count
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Kept {
    end: Option<End>,
    fails: u32,
}

/// the ends, by (microspace, stamp)
#[derive(Default)]
pub(super) struct Ends {
    kept: BTreeMap<(String, String), Kept>,
    /// the agent sessions the human started, until their conversation is known
    by_human: BTreeSet<SessionId>,
}

impl Hub {
    /// the ends as the state file had them
    pub(super) fn ends_load(&mut self) {
        self.ends.kept = self
            .remembered
            .ends
            .iter()
            .map(|kept| {
                let key = (kept.microspace.clone(), kept.stamp.clone());
                let value = Kept {
                    end: kept.end,
                    fails: kept.fails,
                };
                (key, value)
            })
            .collect();
    }

    /// the ends, as the state file keeps them
    pub(super) fn ends_remembered(&self) -> Vec<RememberedEnd> {
        self.ends
            .kept
            .iter()
            .map(|((microspace, stamp), kept)| RememberedEnd {
                microspace: microspace.clone(),
                stamp: stamp.clone(),
                end: kept.end,
                fails: kept.fails,
            })
            .collect()
    }

    /// change the agent's entry; stored when it changed, and dropped when
    /// it holds nothing
    fn ends_change(&mut self, microspace: &str, stamp: &str, change: impl FnOnce(&mut Kept)) {
        let key = (microspace.to_owned(), stamp.to_owned());
        let was = self.ends.kept.get(&key).copied().unwrap_or_default();
        let mut now = was;
        change(&mut now);
        if now == was {
            return;
        }
        if now == Kept::default() {
            self.ends.kept.remove(&key);
        } else {
            self.ends.kept.insert(key, now);
        }
        if self.settings.anonymous {
            return;
        }
        let mut remembered = self.remembered.clone();
        remembered.ends = self.ends_remembered();
        self.store(remembered);
    }

    /// the last end of the agent of `stamp` in `microspace`, if kept
    pub(super) fn end_at(&self, microspace: &str, stamp: &str) -> Option<End> {
        self.ends
            .kept
            .get(&(microspace.to_owned(), stamp.to_owned()))
            .and_then(|kept| kept.end)
    }

    /// an agent's session ended by itself, with `code`
    pub(super) fn end_seen(&mut self, microspace: &str, stamp: &str, code: Option<i32>) {
        let end = if code == Some(0) {
            End::Exited
        } else {
            End::Failed
        };
        self.ends_change(microspace, stamp, |kept| kept.end = Some(end));
    }

    /// an agent session ended by itself: its end is kept
    pub(super) fn ends_exited(&mut self, session: &str, live: &Session, code: Option<i32>) {
        self.ends.by_human.remove(session);
        if live.kind != agent::KIND || live.viewing.is_some() {
            return;
        }
        if let Some(stamp) = resuming::stamp_of(live) {
            self.end_seen(&live.location, &stamp, code);
        }
    }

    /// an agent session the human started: its count goes back to 0 once its
    /// conversation is known
    pub(super) fn ends_by_human(&mut self, session: &str) {
        self.ends.by_human.insert(session.to_owned());
    }

    /// a folder agent session's conversation is first known: its start
    /// clears its last end, and the human's start its count too
    pub(super) fn ends_known(&mut self, session: &str, stamp: &str) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let microspace = microspace_of(live);
        let by_human = self.ends.by_human.remove(session);
        self.ends_change(&microspace, stamp, |kept| {
            kept.end = None;
            if by_human {
                kept.fails = 0;
            }
        });
    }

    /// the count of the agent of `stamp` in `microspace` goes back to 0
    pub(super) fn fails_reset(&mut self, microspace: &str, stamp: &str) {
        self.ends_change(microspace, stamp, |kept| kept.fails = 0);
    }

    /// a turn of the session's agent ended, or the human restarted it: its
    /// count goes back to 0
    pub(super) fn fails_reset_session(&mut self, session: &str) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let microspace = microspace_of(live);
        if let Some(stamp) = self.stamp_of(session) {
            self.fails_reset(&microspace, &stamp);
        }
    }

    /// mail is about to start the agent: a failed one's start is counted;
    /// whether it may start (false: it failed [`MAX_FAILS`] times in a row)
    pub(super) fn fails_count(&mut self, microspace: &str, stamp: &str) -> bool {
        let key = (microspace.to_owned(), stamp.to_owned());
        let kept = self.ends.kept.get(&key).copied().unwrap_or_default();
        if kept.end != Some(End::Failed) {
            return true;
        }
        if kept.fails >= MAX_FAILS {
            return false;
        }
        self.ends_change(microspace, stamp, |kept| kept.fails += 1);
        true
    }

    /// a session ended by the harness (a stop, a close, a shutdown): it
    /// writes no end; a deleted conversation's entry goes
    pub(super) fn ends_gone(&mut self, session: &str, live: &Session, reason: EndReason) {
        self.ends.by_human.remove(session);
        if reason != EndReason::ConversationDeleted {
            return;
        }
        if live.viewing.is_some() {
            return;
        }
        if let Some(stamp) = resuming::stamp_of(live) {
            self.ends_deleted(&live.location, &stamp);
        }
    }

    /// an agent's conversation was deleted: its entry goes
    pub(super) fn ends_deleted(&mut self, microspace: &str, stamp: &str) {
        self.ends_change(microspace, stamp, |kept| *kept = Kept::default());
    }

    /// the status of an agent no session here runs, the first that holds:
    /// active elsewhere, failed, stopped (with mail or not), exited, else
    /// inactive
    pub(super) fn off_status(
        &self,
        microspace: &str,
        stamp: &str,
        active_elsewhere: bool,
        mail: usize,
    ) -> AgentStatus {
        if active_elsewhere {
            return AgentStatus::ActiveElsewhere;
        }
        let end = self.end_at(microspace, stamp);
        if end == Some(End::Failed) {
            return AgentStatus::Failed;
        }
        if self
            .stop_at(microspace, stamp)
            .is_some_and(|stop| stop.state == StopState::Stopped)
        {
            return if mail > 0 {
                AgentStatus::StoppedHasMail
            } else {
                AgentStatus::Stopped
            };
        }
        match end {
            Some(End::Exited) => AgentStatus::Exited,
            _ => AgentStatus::Inactive,
        }
    }
}
