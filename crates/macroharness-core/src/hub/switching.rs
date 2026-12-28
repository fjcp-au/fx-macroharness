//! `switch-requested`: MICA's `/agent X` or `/agent-new` under a harness
//! that offers it (item 122009; the design is the suite's design repo's
//! `2026-12-03-switch-agent-new-harness-design.md`, "maha"). MICA has saved,
//! let go of its lock and exits; the harness starts the agent it names in a
//! new agent session, as a restart does on the same agent:
//!
//! - **The new session:** at the same location, on the target's stamp, with
//!   no `cwd` (the agent starts in its own home); announced with
//!   `session-started`, and Starting, not Restarting, till its first state
//! - **What moves to it:** the watchers (`attached` with no `req`, then the
//!   catch-up) and the lines the human queued
//! - **The old session:** shown exiting (the harness sets its summary's
//!   `agent_ending` to `stopped` itself, so it holds whether or not MICA
//!   sets one), then ended `switching`, naming the new one; with no new one
//!   (it didn't start), it just ends
//! - **What stays with the old agent, and ends with it:** all else a restart
//!   moves. Its posted mail is held, marked `stopped`, till a new message
//!   for it starts it again (`by_mail` is not moved); its held task and
//!   note go, and the new agent gets no carry-on; a start not yet
//!   up is refused, never answered with the new agent; its shells end, an
//!   emergency switch it held and a move it carried are dropped, and its
//!   stop mark stays on its own stamp. Nothing is marked `restarted`
//! - **Booked as a stop:** the audit log has the old agent `ended`, reason
//!   `switching`, and the new agent's start as any start; resuming keeps
//!   the old agent stopped, with no cut; a scratch agent never typed in is
//!   archived (`end_with` does each, by the end reason)
//! - **A stop beats a switch,** as it beats a restart: the exit ends the
//!   session Stopped

use serde_json::Value;

use super::{Down, Hub, Spawned, Then};
use macroharness_prompts::idle::Source;
use macroharness_sessions::agent;
use macroharness_wire::wire::{EndReason, Outbound};

impl Hub {
    /// an agent's MICA sent `switch-requested` (`payload`), its last line
    pub(super) fn switch_requested(&mut self, session: &str, payload: &Value) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        if live
            .down
            .as_ref()
            .is_some_and(|down| down.then == Then::Stop)
        {
            return;
        }
        // no agent named: its exit ends the session, as any exit does
        let Some(target) = payload
            .get("agent")
            .and_then(Value::as_str)
            .filter(|target| !target.is_empty())
        else {
            return;
        };
        let target = target.to_owned();
        self.switch_down(session);
        self.switch_to(session, &target);
    }

    /// the old agent is shown exiting, not restarting, till its session
    /// ends: the summary's `agent_ending` comes from `down`, over any MICA
    /// sent
    fn switch_down(&mut self, session: &str) {
        let timeout = self.settings.stop_timeout;
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        live.down = Some(Down::new(Then::Stop, timeout));
        let Some(summary) = self.summary_of(session, &self.sessions[session]) else {
            return;
        };
        self.clients.send_all(&Outbound::SessionUpdated {
            session: session.into(),
            summary,
        });
    }

    /// a new agent session on `target` takes the place of `session`, whose
    /// MICA is exiting
    fn switch_to(&mut self, session: &str, target: &str) {
        let Some(old) = self.sessions.get(session) else {
            return;
        };
        let location = old.location.clone();
        let watchers = old.watchers.clone();
        let mut payload = serde_json::Map::new();
        payload.insert("conversation".into(), target.into());
        let started = self.spawn_session(None, agent::KIND, &location, &Value::Object(payload));
        self.starting_switched(session);
        let Ok(Spawned::New { session: new, .. }) = started else {
            self.end_with(session, EndReason::Switching, None, None);
            return;
        };
        let carried = self
            .sessions
            .get_mut(session)
            .map(|old| old.queue.take(Source::Watcher))
            .unwrap_or_default();
        let live = self.sessions.get_mut(&new).expect("just spawned");
        live.watchers = watchers.clone();
        live.conversation = Some(target.to_owned());
        for entry in carried {
            live.queue
                .push_line(Source::Watcher, entry.client, &entry.text, entry.rest);
        }
        self.remember();
        self.announce_started(&new);
        self.end_with(session, EndReason::Switching, Some(new.clone()), None);
        for client in watchers {
            self.catch_up(client, None, &new);
        }
        if self.settings.mail_prompts {
            self.reroute();
        }
    }
}
