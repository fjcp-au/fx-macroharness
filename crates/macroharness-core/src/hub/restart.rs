//! Restarting and stopping an agent from a front end (`restart-agent`,
//! `stop-agent`), whatever the session:
//!
//! - **An agent session** (a folder's agent or a file's): either closes MICA's input (an open gate
//!   reads that as its answer, a turn is cut), and the session stays, its
//!   summary saying `agent_ending` (`exiting` or `restarting` in `status`),
//!   until MICA's exit is seen. Then, for a stop, the session ends
//!   `stopped` (`session-ending` and `session-ended` together); for a
//!   restart, a new agent session starts on the same conversation and cwd,
//!   the watchers moved to it: the old session ends `restarting` with
//!   `replaced_by`, as for MICA's own `/restart`. The new MICA starts only
//!   after the old one has gone, so the two never hold the conversation at
//!   once. Until then the session takes no line; the latest request wins
//! - **A file's view:** refused, as it runs no agent
//!
//! A MICA that outlasts the stop timeout is killed.

use std::time::Instant;

use super::{no_session, Down, Handled, Hub, Then};
use macroharness_sessions::agent;
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::{AgentWas, EndReason, Outbound, SessionId};

/// kills each process of `tree` (a snapshot) still alive as the same process (a reused pid is
/// left alone)
pub(super) fn kill_tree(tree: &[microprotocol_util::process::Proc]) {
    if tree.is_empty() {
        return;
    }
    let alive = microprotocol_util::process::still_alive(tree, &microprotocol_util::process::snapshot());
    for process in alive {
        // SAFETY: a plain signal to a pid the snapshot named, whose start time matched
        unsafe {
            libc::kill(process.pid, libc::SIGKILL);
        }
    }
}

impl Hub {
    /// a `restart-agent` request; with `lift_stop` (the human confirmed it),
    /// a stop on the agent lifts as it arrives (101150)
    pub(super) fn restart_agent(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        lift_stop: bool,
    ) -> Handled {
        self.take_agent_down(client, req, session.clone(), Then::Restart)?;
        if lift_stop {
            self.stop_lift_restarting(client, &session);
        }
        Ok(())
    }

    /// a `restart-agent` or `stop-agent` request
    pub(super) fn take_agent_down(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        then: Then,
    ) -> Handled {
        let Some(live) = self.sessions.get(&session) else {
            return Err(no_session(req, &session));
        };
        if live.viewing.is_some() {
            let message = "a file's view runs no agent: send it to its agent's session";
            return Err(Outbound::error(req, Some(&session), message));
        }
        if live.kind != agent::KIND {
            let message = format!(
                "only an agent session has an agent (this one is {})",
                live.kind
            );
            return Err(Outbound::error(req, Some(&session), message));
        }
        self.folder_agent_down(client, req, session, then);
        Ok(())
    }

    /// the agent session's MICA comes down; once it has exited, its session
    /// ends for a stop, or a new session takes its place for a restart
    /// (`agent_exited`)
    pub(super) fn folder_agent_down(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        then: Then,
    ) {
        self.agent_down(Some(client), req, session, then, true, false);
    }

    /// a stopped agent's MICA comes down for its archive (`archive-conversation`
    /// from an agent): no client is told, and its stop mark stays until its
    /// session ends
    pub(super) fn agent_down_for_archive(&mut self, session: SessionId) {
        self.agent_down(None, None, session, Then::Stop, false, false);
    }

    /// a Red Alert takes an agent's MICA down, with no stop lifted and no client told;
    /// `tree` is what ran below MICA, killed past the stop timeout if it still lives
    pub(super) fn agent_down_red_alert(
        &mut self,
        session: SessionId,
        tree: Vec<microprotocol_util::process::Proc>,
    ) {
        self.agent_down(None, None, session.clone(), Then::Stop, false, false);
        if let Some(down) = self.sessions.get_mut(&session).and_then(|live| live.down.as_mut()) {
            down.tree = tree;
        }
    }

    /// an idle agent's MICA comes down (`hub::idle_end`): as for an archive,
    /// but no stop time is noted for its mail and the session ends `idle`
    pub(super) fn agent_down_idle(&mut self, session: SessionId) {
        self.agent_down(None, None, session, Then::Stop, false, true);
    }

    /// `folder_agent_down`, for a client or none; `lifts` is whether a stop
    /// lifts as the agent comes down; `idle` is the idle end's
    fn agent_down(
        &mut self,
        client: Option<ClientId>,
        req: Option<String>,
        session: SessionId,
        then: Then,
        lifts: bool,
        idle: bool,
    ) {
        // Stop Now lifts a stop after its turn
        if then == Then::Stop && lifts {
            self.stop_now(&session, "Stop Now");
        }
        let timeout = self.settings.stop_timeout;
        let live = self.sessions.get_mut(&session).expect("just found");
        let mut resolved = None;
        let was = live.down.as_ref().map(|down| down.then);
        match live.down.as_mut() {
            Some(down) => down.then = then,
            None => {
                for line in live.runtime.closing() {
                    live.instance.send(line);
                }
                live.instance.close();
                resolved = live.runtime.close_gate();
                let mut down = Down::new(then, timeout);
                down.idle = idle;
                live.down = Some(down);
            }
        }
        let out = match then {
            Then::Restart => Outbound::AgentRestarting {
                req,
                session: session.clone(),
                was: AgentWas::Awake,
            },
            Then::Stop => Outbound::AgentStopping {
                req,
                session: session.clone(),
                was: AgentWas::Awake,
            },
        };
        if let Some(client) = client {
            self.clients.send(client, out);
        }
        // the mail: a Stop Now notes its time now, and holds what comes
        // while MICA exits; a restart after it lets that mail go to it
        match (was, then) {
            (Some(Then::Stop), Then::Restart) => self.mail_stop_undone(&session),
            (Some(Then::Stop), Then::Stop) | (_, Then::Restart) => {}
            // an idle end is an exit's: its mail is held, then routed afresh
            (_, Then::Stop) if idle => {}
            (_, Then::Stop) => self.mail_stop_now(&session),
        }
        if let Some((gate, to)) = resolved {
            let live = &self.sessions[&session];
            let out = Outbound::GateResolved {
                session: session.clone(),
                gate,
            };
            self.clients.send_route(&live.watchers, &to, &out);
        }
        self.refresh(&session);
    }

    /// a folder agent's MICA told to come down has exited: its session ends
    /// `stopped`, or a new one takes its place; so does one that asked for
    /// its own restart (`restart-requested`), a cut when it was mid-turn
    pub(super) fn agent_exited(&mut self, session: &str, code: Option<i32>) {
        let down = self.sessions[session].down.as_ref();
        let then = down.map(|down| down.then);
        let asked = down.and_then(|down| down.asked);
        let idle = down.is_some_and(|down| down.idle);
        // MICA is gone: what it left of a Red Alert's tree goes too
        if let Some(down) = down {
            kill_tree(&down.tree);
        }
        // its package moved: it starts where the package is, or stops
        if self.moved_exit(session, then, code) {
            return;
        }
        match then {
            Some(Then::Stop) if idle => self.end_with(session, EndReason::Idle, None, Some(code)),
            Some(Then::Stop) => self.end_with(session, EndReason::Stopped, None, Some(code)),
            // MICA's own restart
            _ if asked.is_some() => self.restart(session, Some(code), asked == Some(true)),
            _ => {
                // The human's restart: the Failed wake count goes back to 0
                self.fails_reset_session(session);
                self.restart(session, Some(code), false)
            }
        }
    }

    /// an agent told to come down that outlasts the stop timeout is killed
    pub(super) fn kill_overdue_agents(&mut self, now: Instant) {
        for live in self.sessions.values_mut() {
            let Some(down) = live.down.as_mut() else {
                continue;
            };
            if down.killed || now < down.kill_at {
                continue;
            }
            down.killed = true;
            live.instance.kill();
            // a shell is a session of its own, so the group kill misses it: each process of the
            // snapshot still alive as the same process is killed
            kill_tree(&down.tree);
        }
    }
}
