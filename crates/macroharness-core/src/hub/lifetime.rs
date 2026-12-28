//! The hub's own end, for a headless harness that nobody uses
//! (`Settings::idle_exit`, `--idle-exit`): it shuts down once it has had
//! nothing to serve for that long.
//!
//! - **Something to serve** is any one of:
//!   - a client, connected or lost within its grace (the grace is how long
//!     a dropped link keeps the harness up for it)
//!   - an agent session mid-turn (its summary's `state` is `working`)
//!   - a terminal session with a command running (its summary's `running`)
//! - **Not something to serve:** a viewer or an editor with no watcher (the
//!   next harness opens each again), the mover, the audit trail, and an agent
//!   that waits for an answer no one is there to give
//! - **The idle time** starts at the last moment any of them was so, and is
//!   looked at whenever the hub wakes (after a message, and at its own deadline)

use std::time::Instant;

use serde_json::Value;

use super::Hub;
use macroharness_sessions::agent;
use macroharness_terminal::terminal;

impl Hub {
    /// whether anything is left to serve (see the module's list)
    fn has_work(&self) -> bool {
        if !self.clients.0.is_empty() {
            return true;
        }
        self.sessions
            .values()
            .any(|live| serving(&live.kind, live.runtime.summary().as_ref()))
    }

    /// whether the hub has been idle for `Settings::idle_exit`, as of `now`;
    /// never when it has none
    pub(super) fn idle_expired(&mut self, now: Instant) -> bool {
        let Some(limit) = self.settings.idle_exit else {
            return false;
        };
        if self.has_work() {
            self.idle_since = None;
            return false;
        }
        let since = *self.idle_since.get_or_insert(now);
        now >= since + limit
    }

    /// when the idle time runs out, if it has started
    pub(super) fn idle_deadline(&self) -> Option<Instant> {
        Some(self.idle_since? + self.settings.idle_exit?)
    }
}

/// whether a session of `kind`, with this summary, is something to serve: an
/// agent mid-turn, or a terminal with a command running
pub(super) fn serving(kind: &str, summary: Option<&Value>) -> bool {
    let field = |name: &str| summary.map(|summary| &summary[name]);
    match kind {
        agent::KIND => field("state").is_some_and(|state| state == "working"),
        terminal::KIND => field("running").is_some_and(|running| running.as_bool() == Some(true)),
        _ => false,
    }
}
