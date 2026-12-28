//! `output-ticks`: which agent sessions wrote, for the clients that ask
//! (FXIsoscope, to spin a working agent's cog)
//!
//! - **The ask:** `watch-output-ticks`, answered `watching-output-ticks`;
//!   it lasts as long as the client's id (a resumed stream keeps it, a new
//!   `hello` is a new client that must ask again)
//! - **What counts:** a line of an agent session's MICA (a folder's or a
//!   file's) that reaches its runtime, the history lines aside: the lines
//!   `stamp_output` stamps
//! - **Workers count too:** a shell's output names the shell's worker
//!   (`workers_wrote`)
//! - **The tick:** at most once per `Settings::output_ticks`, naming every
//!   session that wrote since the last one, still running, and every
//!   worker that wrote; it may name no session, but never goes with both
//!   lists empty, and only to the clients that asked
//! - **Not kept:** nothing is held while no client asks, and the network's
//!   resume log never numbers a tick (`net::sort`)

use std::collections::BTreeSet;
use std::time::Instant;

use serde_json::Value;

use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::{Outbound, SessionId};

use super::Hub;

/// the lines that are history, not output: `stamp_output` skips them too
const HISTORY: &[&str] = &["history-begin", "history", "history-done"];

#[derive(Default)]
pub(super) struct Ticks {
    /// the sessions that wrote since the last tick
    pending: BTreeSet<SessionId>,
    /// the workers that wrote since the last tick
    workers: BTreeSet<String>,
    /// when the next tick goes: set by the first line after a tick
    due: Option<Instant>,
}

impl Ticks {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.due
    }
}

impl Hub {
    /// `client` asks for ticks: told so, and sent them from now on
    pub(super) fn watch_ticks(&mut self, client: ClientId, req: Option<String>) {
        if let Some(entry) = self.clients.0.get_mut(&client) {
            entry.ticks = true;
        }
        self.clients
            .send(client, Outbound::WatchingOutputTicks { req });
    }

    /// a line of the agent session `session`'s MICA, on its way to the
    /// runtime: noted for the next tick, unless it is history or nobody asks
    pub(super) fn output_seen(&mut self, session: &str, payload: &Value) {
        let kind = payload.get("type").and_then(Value::as_str);
        if kind.is_some_and(|kind| HISTORY.contains(&kind)) {
            return;
        }
        if !self.clients.0.values().any(|client| client.ticks) {
            return;
        }
        self.ticks.pending.insert(session.to_owned());
        self.tick_soon();
    }

    /// the workers whose shells wrote output: noted for the next tick,
    /// unless nobody asks
    pub(super) fn workers_wrote(&mut self, ids: Vec<String>) {
        if ids.is_empty() || !self.clients.0.values().any(|client| client.ticks) {
            return;
        }
        self.ticks.workers.extend(ids);
        self.tick_soon();
    }

    /// the next tick's time, if none is set yet
    fn tick_soon(&mut self) {
        let interval = self.settings.output_ticks;
        self.ticks.due.get_or_insert_with(|| Instant::now() + interval);
    }

    /// the tick, once it is due: to every client that asked
    pub(super) fn ticks_due(&mut self, now: Instant) {
        if !self.ticks.due.is_some_and(|due| now >= due) {
            return;
        }
        self.ticks.due = None;
        let mut sessions = std::mem::take(&mut self.ticks.pending);
        sessions.retain(|session| self.sessions.contains_key(session));
        let workers = std::mem::take(&mut self.ticks.workers);
        if sessions.is_empty() && workers.is_empty() {
            return;
        }
        let out = Outbound::OutputTicks {
            sessions: sessions.into_iter().collect(),
            workers: workers.into_iter().collect(),
        };
        let asked = self
            .clients
            .0
            .iter()
            .filter(|(_, client)| client.ticks)
            .map(|(id, _)| id);
        self.clients.send_each(asked, &out);
    }
}
