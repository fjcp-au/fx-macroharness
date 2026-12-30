//! Stopping an agent after its turn (fx-microprotocol's `docs/agent-stop.md`;
//! the design is the suite's design `2026-11-29-agent-states-design.md`).
//!
//! - **The mark:** `stop-after-turn` marks the agent `pending`, or `stopped`
//!   at once when it is at its prompt, limited or inactive; a
//!   pending one is stopped when it next reaches its prompt
//! - **Kept by (microspace, stamp),** in the state file's `stops`, so it
//!   outlives a relaunch; an agent restarted in another microspace, its
//!   package moved there, takes its mark with it
//! - **While stopped, nothing starts a turn:** `submit_if_idle` sends
//!   nothing, mail raises no session for
//!   it, the pacer counts it as wanting no slot, and the resume queue skips it
//! - **Lifted by** `carry-on`, a line a watcher queues after the stop (a `$`
//!   shell line too), a watcher's `line` that answers the agent's `prompt`
//!   gate (`Hub::input`), the human's confirmed start, Stop Now and a deleted
//!   conversation; an agent that exits keeps its mark
//! - **Never lifted by a guess** (111728): a stopped agent seen in a turn
//!   with no such act (a command another agent sent, a turn MICA started
//!   itself, a summary that lagged) goes back to `pending` and stops again
//!   at its prompt
//! - **Who may:** The human's front end either; an agent may stop any agent, and
//!   carry on only one whose `by` is its own; `by` comes from the asking
//!   session, never from the request; the human's stop over an agent's makes the
//!   mark his
//! - **Audited:** `agent-stop` and `agent-carry-on`, with who asked; a
//!   mark that goes without a carry-on (a Stop, Stop Now, a deleted
//!   conversation) is `agent-stop-dropped`, and one that moves
//!   `agent-stop-moved`, each with why (113104 part 3: so a lost mark can
//!   be traced)
//! - **Read at the start:** each mark the state file had is a log line
//! - **Each change to a mark** (`stops_changed`) is a log line
//!   saying what changed, why and the agent's state, kept in the state
//!   file, and the tree looked at again: an agent no session runs shows its stop, or its carry-on, in
//!   its row and listing at once (113104)
//! - **The human's confirmed start** (101150): a `start` of an agent, a
//!   `restart-agent` or a successful `unpause` with `lift_stop` lifts the
//!   mark as his carry-on does, audited with the request; without it, a
//!   start keeps the stop, as before
//! - **The stopper is told** (101150): the human lifting an agent's stop, by
//!   any route, sends that agent a note (`run_notes`), owed until a
//!   session of it hears notes; the human's own stop gets none

use std::collections::BTreeMap;

use microprotocol::agents::{Stop, StopState};
use microprotocol::ui_events::{Event as UiEvent, Request as AgentRequest};
use microprotocol_util::audit::KIND_HARNESS;
use microprotocol_util::clock::LocalTime;
use serde_json::{json, Value};

use super::idle::{at_prompt, is_limited};
use super::starting::microspace_of;
use super::*;
use macroharness_sessions::viewer::RememberedStop;
use macroharness_spaces::{agents, conversations, convo_delete};

/// who a front end's request is by
const FELIX: &str = microprotocol::agents::STARTER_FELIX;

/// the log line for a change to the mark on `key`'s agent
pub(super) fn stop_line((microspace, stamp): &(String, String), what: &str) -> String {
    format!("stop: {microspace}'s agent {stamp} {what}")
}

/// the log line for a save of the state file that writes fewer
/// stop marks than it held (a second harness's save, say), if it does
pub(super) fn stops_shrink_line(held: usize, writes: usize) -> Option<String> {
    (writes < held).then(|| {
        format!("stop: the state file held {held} stop marks; this save writes {writes}")
    })
}

/// a mark's state, as the log says it
fn state_name(state: StopState) -> &'static str {
    if state == StopState::Pending {
        "pending"
    } else {
        "stopped"
    }
}

/// the stop marks, by (microspace, stamp)
#[derive(Default)]
pub(super) struct Stops {
    pub(super) marks: BTreeMap<(String, String), Stop>,
    /// the agent sessions whose MICA's `hello` names `stop-pending`
    pub(super) hears: std::collections::BTreeSet<String>,
    /// what each such session was last told is pending: (by, at)
    pub(super) told: BTreeMap<String, (String, String)>,
}

/// The human's request that lifts a stop with `lift_stop` (101150)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Confirmed {
    Start,
    Restart,
    Wake,
}

impl Confirmed {
    /// the request, as the audit names it
    fn word(self) -> &'static str {
        match self {
            Confirmed::Start => "start",
            Confirmed::Restart => "restart",
            Confirmed::Wake => "wake",
        }
    }

    /// what the human did, as the stopper's note says it
    fn did(self) -> &'static str {
        match self {
            Confirmed::Start => "started",
            Confirmed::Restart => "restarted",
            Confirmed::Wake => "woke",
        }
    }
}

/// what the human did, as the stopper's note says it, for a carry-on or a line
const CARRIED_ON: &str = "carried on";

/// who asks: a front end, or an agent's session
enum Asker<'a> {
    Human(ClientId),
    Agent {
        session: &'a str,
        /// its microspace and stamp
        home: (String, String),
        /// the starter's form, `CODE/STAMP`
        by: String,
    },
}

impl Hub {
    /// the marks as the state file had them
    pub(super) fn stops_load(&mut self) {
        self.stopping.marks = self
            .remembered
            .stops
            .iter()
            .map(|kept| ((kept.microspace.clone(), kept.stamp.clone()), kept.stop.clone()))
            .collect();
        for (key, stop) in &self.stopping.marks {
            let what = format!(
                "kept from the state file: {} by {} at {}",
                state_name(stop.state),
                stop.by,
                stop.at
            );
            tracing::info!("{}", stop_line(key, &what));
        }
        // a pending agent no session runs ended its turn with the harness
        let unrun: Vec<_> = self
            .stopping
            .marks
            .keys()
            .filter(|(microspace, stamp)| self.session_on(microspace, stamp).is_none())
            .cloned()
            .collect();
        for key in unrun {
            if let Some(stop) = self.stopping.marks.get_mut(&key) {
                if stop.state == StopState::Pending {
                    stop.state = StopState::Stopped;
                    let what = "stopped: no session runs it as the harness starts";
                    tracing::info!("{}", stop_line(&key, what));
                }
            }
        }
    }

    /// the marks, as the state file keeps them
    pub(super) fn stops_remembered(&self) -> Vec<RememberedStop> {
        self.stopping
            .marks
            .iter()
            .map(|((microspace, stamp), stop)| RememberedStop {
                microspace: microspace.clone(),
                stamp: stamp.clone(),
                stop: stop.clone(),
            })
            .collect()
    }

    /// a mark changed: said in the log, kept, and the tree looked at again
    /// (its listing shows the stop, whether a session runs the agent or not)
    pub(super) fn stops_changed(&mut self, key: &(String, String), what: &str) {
        let state = self.stop_agent_state(key);
        tracing::info!("{}", stop_line(key, &format!("{what} [agent: {state}]")));
        self.stop_pending_changed(key);
        self.nav_follow();
        // the alert's `held` list is read again at the next look
        self.red_alert.at = None;
        if self.settings.anonymous {
            return;
        }
        let mut remembered = self.remembered.clone();
        remembered.stops = self.stops_remembered();
        self.store(remembered);
    }

    /// the summary state of the agent's session, as the log says it
    /// (`working`, `approval`, `waiting`, `prompt`, `limited`), or `no session`
    fn stop_agent_state(&self, key: &(String, String)) -> String {
        let Some(live) = self
            .session_on(&key.0, &key.1)
            .and_then(|session| self.sessions.get(&session))
        else {
            return "no session".to_owned();
        };
        let Some(summary) = live.runtime.summary() else {
            return "no summary".to_owned();
        };
        if at_prompt(Some(summary.clone())) {
            return "prompt".to_owned();
        }
        summary
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned()
    }

    /// the stop on the agent of `stamp` in `microspace`, if any
    pub(super) fn stop_at(&self, microspace: &str, stamp: &str) -> Option<&Stop> {
        self.stopping
            .marks
            .get(&(microspace.to_owned(), stamp.to_owned()))
    }

    /// the (microspace, stamp) of a session's agent
    pub(super) fn stop_key(&self, session: &str) -> Option<(String, String)> {
        let live = self.sessions.get(session)?;
        Some((microspace_of(live), self.stamp_of(session)?))
    }

    /// the stop on a session's agent, if any
    pub(super) fn session_stop(&self, session: &str) -> Option<&Stop> {
        let key = self.stop_key(session)?;
        self.stopping.marks.get(&key)
    }

    /// the session's agent takes no line now: it is stopped, or was pending
    /// and is at its prompt (so becomes stopped now)
    pub(super) fn stop_holds(&mut self, session: &str) -> bool {
        let Some(key) = self.stop_key(session) else {
            return false;
        };
        let Some(state) = self.stopping.marks.get(&key).map(|stop| stop.state) else {
            return false;
        };
        if state == StopState::Pending && self.stop_idle(session) {
            self.stop_reached(session, &key);
            return true;
        }
        state == StopState::Stopped
    }

    /// the session's agent has no turn running: at its prompt, limited, or
    /// none (a file's view)
    pub(super) fn stop_idle(&self, session: &str) -> bool {
        let Some(live) = self.sessions.get(session) else {
            return true;
        };
        if live.viewing.is_some() {
            return true;
        }
        let summary = live.runtime.summary();
        is_limited(summary.as_ref()) || at_prompt(summary)
    }

    /// a pending stop reached its prompt: stopped, and its pacer hold dropped
    fn stop_reached(&mut self, session: &str, key: &(String, String)) {
        if let Some(stop) = self.stopping.marks.get_mut(key) {
            stop.state = StopState::Stopped;
        }
        self.stops_changed(key, "stopped at its prompt");
        self.pace_release(session);
        self.refresh(session);
    }

    /// after the agent's line: a pending stop at the prompt is stopped; a
    /// stopped agent seen in a turn goes back to pending, never lifted: only
    /// an explicit act of the human's lifts a stop (111728)
    pub(super) fn stop_seen(&mut self, session: &str) {
        let Some(key) = self.stop_key(session) else {
            return;
        };
        let Some(state) = self.stopping.marks.get(&key).map(|stop| stop.state) else {
            return;
        };
        match state {
            StopState::Pending if self.stop_idle(session) => self.stop_reached(session, &key),
            // in a turn with its `prompt` gate closed: one still open is an
            // agent the hub holds at its prompt, so "pending" would only
            // flip back at the next line
            StopState::Stopped if self.stop_mid_turn(session) && !self.stop_idle(session) => {
                if let Some(stop) = self.stopping.marks.get_mut(&key) {
                    stop.state = StopState::Pending;
                }
                let last = self.last_line_said(session);
                self.stops_changed(
                    &key,
                    &format!("back to pending: in a turn with no line from the human; {last}"),
                );
                self.refresh(session);
            }
            _ => {}
        }
    }

    /// the session's agent is in a turn
    fn stop_mid_turn(&self, session: &str) -> bool {
        let Some(live) = self.sessions.get(session) else {
            return false;
        };
        if live.viewing.is_some() {
            return false;
        }
        live.runtime
            .summary()
            .and_then(|summary| serde_json::from_value(summary.get("state")?.clone()).ok())
            .is_some_and(resuming::mid_turn)
    }

    /// the source of the last line the hub sent the session and how long
    /// ago, for the log
    fn last_line_said(&self, session: &str) -> String {
        let last = self
            .sessions
            .get(session)
            .and_then(|live| live.last_line.as_ref());
        match last {
            Some((source, at)) => {
                format!("last line sent: {source}, {}s ago", (self.pacing.clock)() - at)
            }
            None => "last line sent: none".to_owned(),
        }
    }

    /// a watcher queued or typed a line for the session: the human's word, so a
    /// stop lifts (the caller submits a queued one); `cause` says which
    pub(super) fn stop_typed(&mut self, session: &str, client: ClientId, cause: &str) {
        let Some(key) = self.stop_key(session) else {
            return;
        };
        if let Some(stop) = self.stopping.marks.remove(&key) {
            self.stop_note(&key, &stop, CARRIED_ON);
            self.stops_changed(&key, &format!("lifted: {cause}"));
            self.fails_reset(&key.0, &key.1);
            let address = self.address_of(session, &key.0, &key.1);
            self.audit_stop(&Asker::Human(client), "agent-carry-on", &address, FELIX);
            self.mail_carry_on(&key.0, &key.1);
            self.pacing_grant();
        }
    }

    /// Stop Now, or the agent's end: its mark goes (an agent ended by a Stop
    /// or a deleted conversation)
    pub(super) fn stop_gone(&mut self, live: &Session, reason: EndReason) {
        let Some(stamp) = resuming::stamp_of(live) else {
            return;
        };
        let ends = matches!(reason, EndReason::Stopped | EndReason::ConversationDeleted);
        if !ends || live.kind != agent::KIND {
            return;
        }
        let key = (live.location.clone(), stamp);
        if let Some(stop) = self.stopping.marks.remove(&key) {
            let why = match reason {
                EndReason::Stopped => "a Stop ended its session",
                _ => "its conversation was deleted",
            };
            self.stop_dropped(&key, &stop, why);
        }
    }

    /// a mark went without a carry-on: logged, kept and audited, with why
    fn stop_dropped(&mut self, key: &(String, String), stop: &Stop, why: &str) {
        self.stops_changed(key, &format!("dropped: {why}"));
        self.audit_mark(key, stop, "agent-stop-dropped", why);
    }

    /// an agent restarts in another microspace, its package moved there
    /// (`hub::moving`): its mark goes with it, so the human's stop holds there
    pub(super) fn stop_moved(&mut self, from: &str, to: &str, stamp: &str) {
        if from == to {
            return;
        }
        let Some(stop) = self.stopping.marks.remove(&(from.to_owned(), stamp.to_owned())) else {
            return;
        };
        let key = (to.to_owned(), stamp.to_owned());
        let why = format!("moved here from {from}");
        self.audit_mark(&key, &stop, "agent-stop-moved", &why);
        self.stopping.marks.insert(key.clone(), stop);
        self.stops_changed(&key, &why);
    }

    /// an inactive agent's conversation was deleted or archived (`why`):
    /// its mark goes
    pub(super) fn stop_deleted(&mut self, microspace: &str, stamp: &str, why: &str) {
        let key = (microspace.to_owned(), stamp.to_owned());
        if let Some(stop) = self.stopping.marks.remove(&key) {
            self.stop_dropped(&key, &stop, why);
        }
    }

    /// an archive failed after its agent's session ended (the end dropped
    /// the mark): the mark is set again, by whoever asked, so the next mail
    /// doesn't start the agent
    pub(super) fn stop_restored(&mut self, microspace: &str, stamp: &str, by: &str) {
        let key = (microspace.to_owned(), stamp.to_owned());
        let stop = Stop {
            state: StopState::Stopped,
            by: by.to_owned(),
            at: LocalTime::now().ymd_hms_offset(),
            cause: String::new(),
        };
        self.stopping.marks.insert(key.clone(), stop);
        self.stops_changed(&key, &format!("marked stopped by {by}: its archive failed"));
    }

    /// the agent comes down for good (Stop Now, or its package left the
    /// macrospace: `why`): its mark goes
    pub(super) fn stop_now(&mut self, session: &str, why: &str) {
        let Some(key) = self.stop_key(session) else {
            return;
        };
        if let Some(stop) = self.stopping.marks.remove(&key) {
            self.stop_dropped(&key, &stop, why);
            self.refresh(session);
        }
    }

    /// a MICA's `stop-after-turn` or `carry-on`, answered with
    /// `stop-answer`; whether the line was one
    pub(super) fn stops_take(&mut self, session: &str, payload: &Value) -> bool {
        let kind = payload.get("type").and_then(Value::as_str);
        if kind == Some("red-alert") {
            return self.red_alert_from_agent(session, payload);
        }
        if !matches!(kind, Some("stop-after-turn" | "carry-on")) {
            return false;
        }
        let (req, agent, stop) = match serde_json::from_value::<UiEvent>(payload.clone()) {
            Ok(UiEvent::StopAfterTurn { req, agent }) => (req, agent, true),
            Ok(UiEvent::CarryOn { req, agent }) => (req, agent, false),
            // malformed past its `req`: nothing to answer
            _ => return true,
        };
        let Some(live) = self.sessions.get(session) else {
            return true;
        };
        let home = microspace_of(live);
        let Some(stamp) = self.stamp_of(session) else {
            let detail = "this session has no agent stamp yet".to_owned();
            let answer = AgentRequest::StopAnswer { req, ok: false, detail };
            self.tell_agent(session, &answer);
            return true;
        };
        let by = format!("{}/{stamp}", self.code_of(&home));
        let asker = Asker::Agent {
            session,
            home: (home, stamp),
            by,
        };
        let (ok, detail) = match self.stop_request(asker, &agent, stop) {
            Ok(detail) => (true, detail),
            Err(detail) => (false, detail),
        };
        self.tell_agent(session, &AgentRequest::StopAnswer { req, ok, detail });
        true
    }

    /// a front end's `stop-after-turn` or `carry-on`: no answer; a refusal
    /// is logged
    pub(super) fn stop_from_client(&mut self, client: ClientId, agent: &str, stop: bool) -> Handled {
        if let Err(detail) = self.stop_request(Asker::Human(client), agent, stop) {
            let what = if stop { "stop-after-turn" } else { "carry-on" };
            tracing::warn!("a {what} for {agent} refused: {detail}");
        }
        Ok(())
    }

    /// a stop or carry-on, from either: what it did, or why it did nothing
    fn stop_request(&mut self, asker: Asker, agent: &str, stop: bool) -> Result<String, String> {
        let home = match &asker {
            Asker::Human(_) => None,
            Asker::Agent { home, .. } => Some(home),
        };
        let (location, stamp, address) = self.agent_named(agent, home)?;
        let key = (location, stamp);
        if stop {
            self.stop_mark(&asker, key, &address)
        } else {
            self.stop_lift(&asker, key, &address)
        }
    }

    fn stop_mark(
        &mut self,
        asker: &Asker,
        key: (String, String),
        address: &str,
    ) -> Result<String, String> {
        if let Some(stop) = self.stopping.marks.get_mut(&key) {
            let state = stop.state;
            // The human's stop over an agent's makes the mark his; an agent's
            // repeat keeps the first `by`
            let takes_over = !matches!(asker, Asker::Agent { .. }) && stop.by != FELIX;
            if takes_over {
                stop.by = FELIX.to_owned();
                stop.at = LocalTime::now().ymd_hms_offset();
                self.stops_changed(&key, "taken over by the human");
                self.audit_stop(asker, "agent-stop", address, FELIX);
                if let Some(session) = self.session_on(&key.0, &key.1) {
                    self.refresh(&session);
                }
            }
            let already = if takes_over { ", now by the human" } else { " already" };
            return Ok(match state {
                StopState::Stopped => format!("{address} is stopped{already}"),
                _ => format!("{address} stops after its turn{already}"),
            });
        }
        let by = match asker {
            Asker::Human(_) => FELIX.to_owned(),
            Asker::Agent { by, .. } => by.clone(),
        };
        let session = self.session_on(&key.0, &key.1);
        let idle = session.as_deref().is_none_or(|session| self.stop_idle(session));
        let state = if idle { StopState::Stopped } else { StopState::Pending };
        let stop = Stop {
            state,
            by: by.clone(),
            at: LocalTime::now().ymd_hms_offset(),
            cause: String::new(),
        };
        let what = format!("marked {} by {by}", if idle { "stopped" } else { "pending" });
        self.stopping.marks.insert(key.clone(), stop);
        self.stops_changed(&key, &what);
        self.audit_stop(asker, "agent-stop", address, &by);
        if let Some(session) = session {
            if idle {
                self.pace_release(&session);
            }
            self.refresh(&session);
        }
        Ok(if idle {
            format!("{address} is stopped")
        } else {
            format!("{address} stops when its turn ends")
        })
    }

    fn stop_lift(
        &mut self,
        asker: &Asker,
        key: (String, String),
        address: &str,
    ) -> Result<String, String> {
        let Some(stop) = self.stopping.marks.get(&key) else {
            return Err(format!("{address} has no stop to lift"));
        };
        let by = match asker {
            Asker::Human(_) => FELIX.to_owned(),
            Asker::Agent { by, .. } => {
                if stop.by != *by {
                    return Err(format!(
                        "{address} was stopped by {}: only the human or that agent may carry it on",
                        stop.by
                    ));
                }
                by.clone()
            }
        };
        let stop = stop.clone();
        self.stopping.marks.remove(&key);
        self.stops_changed(&key, &format!("lifted by {by}"));
        // The human's carry-on: the Failed wake count goes back to 0, and an
        // agent that set the stop is told
        if matches!(asker, Asker::Human(_)) {
            self.fails_reset(&key.0, &key.1);
            self.stop_note(&key, &stop, CARRIED_ON);
        }
        self.audit_stop(asker, "agent-carry-on", address, &by);
        match self.session_on(&key.0, &key.1) {
            Some(session) => self.stop_released(&session, &key),
            None => self.mail_carry_on(&key.0, &key.1),
        }
        Ok(format!("{address} carries on"))
    }

    /// the (microspace, stamp) of the agent a `start` names (its payload's
    /// `conversation`), if a stop is on it; none for a new agent
    pub(super) fn start_stop_key(&self, location: &str, payload: &Value) -> Option<(String, String)> {
        let asked = payload
            .get("conversation")
            .and_then(Value::as_str)
            .filter(|asked| *asked != "-")?;
        let (location, dir) = self.locate(location).ok()?;
        let convos = self.convos(&location, &dir);
        let id = convo_delete::resolve(&convos, asked).ok()?;
        let key = (location, conversations::stamp_in(&convos, &id));
        self.stopping.marks.contains_key(&key).then_some(key)
    }

    /// The human confirmed a start, restart or wake (`how`) of the agent on
    /// `key`: its mark goes, as his carry-on takes it, the Failed wake count
    /// back to 0, audited with the request; the caller raises its held
    /// mail; whether there was a mark
    pub(super) fn stop_lift_confirmed(
        &mut self,
        client: ClientId,
        key: &(String, String),
        how: Confirmed,
    ) -> bool {
        let Some(stop) = self.stopping.marks.remove(key) else {
            return false;
        };
        self.stop_note(key, &stop, how.did());
        self.stops_changed(key, &format!("lifted: the human's confirmed {}", how.word()));
        self.fails_reset(&key.0, &key.1);
        let address = self.stop_address(key);
        let asker = Asker::Human(client);
        self.audit_stop_by(&asker, "agent-carry-on", &address, FELIX, Some(how.word()));
        true
    }

    /// The human's confirmed wake (`how`) of the agent the session runs: its
    /// stop lifted, and what waited goes, as his carry-on
    pub(super) fn stop_lift_running(&mut self, client: ClientId, session: &str, how: Confirmed) {
        let Some(key) = self.stop_key(session) else {
            return;
        };
        self.stop_lift_on(client, session, &key, how);
    }

    /// `stop_lift_running` with the key known: a start's, from its payload
    /// (`start_stop_key`); the lift's summary goes at once, the first having
    /// gone with `session-started`
    pub(super) fn stop_lift_on(
        &mut self,
        client: ClientId,
        session: &str,
        key: &(String, String),
        how: Confirmed,
    ) {
        if self.stop_lift_confirmed(client, key, how) {
            self.stop_released(session, key);
        }
    }

    /// The human's confirmed restart: the stop on the session's agent lifted as
    /// the request arrives; its held mail goes to the session, which the
    /// new one replaces
    pub(super) fn stop_lift_restarting(&mut self, client: ClientId, session: &str) {
        let Some(key) = self.stop_key(session) else {
            return;
        };
        if self.stop_lift_confirmed(client, &key, Confirmed::Restart) {
            self.mail_carry_on(&key.0, &key.1);
            self.refresh(session);
        }
    }

    /// The human lifted `stop` from `key`'s agent (he `did` it): the agent that
    /// set it, if one did, is told (101150), now or once it can hear
    fn stop_note(&mut self, key: &(String, String), stop: &Stop, did: &str) {
        if stop.by == FELIX {
            return;
        }
        let Some(stopper) = self.stopper_key(&stop.by) else {
            tracing::info!("{}", stop_line(key, &format!("no note: its stopper {} isn't found", stop.by)));
            return;
        };
        let now = LocalTime::now().ymd_hms_offset();
        let text = run_notes::lift_note(did, &self.stop_address(key), &now, &stop.at);
        self.run_note_to(stopper, text);
    }

    /// the (microspace, stamp) of a stop's `by`, `CODE/STAMP`: the code is a
    /// microspace's mail address, or its folder's name when it has none
    fn stopper_key(&self, by: &str) -> Option<(String, String)> {
        let (code, stamp) = by.split_once('/')?;
        let microspace = self.location_of_code(code).or_else(|| {
            let (location, _) = self.locate(code).ok()?;
            (self.code_of(&location) == code).then_some(location)
        })?;
        Some((microspace, stamp.to_owned()))
    }

    /// the stop on a running agent lifted: what waited goes, the emergency
    /// switch first, through the pacer as usual
    pub(super) fn stop_released(&mut self, session: &str, key: &(String, String)) {
        self.submit_if_idle(session);
        self.mail_carry_on(&key.0, &key.1);
        self.refresh(session);
        self.pacing_grant();
    }

    fn audit_stop(&self, asker: &Asker, event: &str, agent: &str, by: &str) {
        self.audit_stop_by(asker, event, agent, by, None);
    }

    /// `audit_stop`, with the request of the human's that lifted it, if one did
    /// (`start`, `restart` or `wake`)
    fn audit_stop_by(
        &self,
        asker: &Asker,
        event: &str,
        agent: &str,
        by: &str,
        request: Option<&str>,
    ) {
        if !self.audit.is_on() {
            return;
        }
        let (who, via) = match asker {
            Asker::Human(client) => (Some(self.harness_who()), self.via_transcript(*client)),
            Asker::Agent { session, .. } => (self.audit_who(session), "agent"),
        };
        let Some(who) = who else {
            return;
        };
        let mut fields = vec![
            ("event", json!(event)),
            // `agent` is the log's own field (the writer), so the
            // agent stopped is the `target`
            ("target", json!(agent)),
            ("by", json!(by)),
            ("via", json!(via)),
        ];
        if let Some(request) = request {
            fields.push(("request", json!(request)));
        }
        self.audit.append(who, KIND_HARNESS, auditing::fields(fields));
    }

    /// a mark went or moved without anyone asking: `harness` `event`, by the
    /// harness, with the agent, the mark's `by` and why
    fn audit_mark(&self, key: &(String, String), stop: &Stop, event: &str, why: &str) {
        if !self.audit.is_on() {
            return;
        }
        self.audit.append(
            self.harness_who(),
            KIND_HARNESS,
            auditing::fields(vec![
                ("event", json!(event)),
                ("target", json!(self.stop_address(key))),
                ("by", json!(stop.by)),
                ("reason", json!(why)),
            ]),
        );
    }

    /// `CODE/NAME` of a mark's agent, a session running it or not;
    /// `CODE/STAMP` once its package is gone
    pub(super) fn stop_address(&self, (microspace, stamp): &(String, String)) -> String {
        let code = self.code_of(microspace);
        self.locate(microspace)
            .ok()
            .and_then(|(_, dir)| {
                agents::address_in(&conversations::directory(&dir), &code, stamp)
            })
            .unwrap_or_else(|| format!("{code}/{stamp}"))
    }
}
