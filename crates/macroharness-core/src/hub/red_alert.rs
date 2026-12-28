//! the Red Alert record (142614, 090533): `/red-alert` stops every agent of this hub
//! at once; while the record is there, urgent mail has no gap
//! (`mail::Timing::urgent_gap` counts as zero) and every client is told
//! (`Outbound::RedAlert`).
//!
//! - **The file:** `<home>/.local/state/fx-agents/red-alert.toml`, with `topic`, `started`
//!   (RFC 3339), `by` and `builds`: mitp's `microprotocol::red_alert` reads and writes it
//!   (whole file, under a lock); `<home>` is from the password database, never from `HOME`
//! - **On:** the file parses with a non-empty `topic`; anything else is off
//! - **Read:** at most once a second, from the timer and where an urgent line is decided;
//!   clients get the message on connect and on each change
//! - **Who writes it:** the hub that takes the human's line or a client's `red-alert` request, a
//!   MICA's `red-alert` request, or `build-queue` (`builds`); the other hub only reacts
//! - **Turning on** (a new `started`, from any writer, or a hub that starts with it on): every
//!   agent session of this hub is marked stopped (`by` human, `cause` `red-alert`) and comes
//!   down, and every running reminder call is killed (`stop_red_alert`, `agent_down_red_alert`)
//! - **Nothing starts while it is on:** an agent start that isn't the human's confirmed one marks
//!   its agent and is refused; a new agent is refused `StartRefusal::RedAlert`
//! - **The human lets agents go:** one by one (the existing routes), or all at once (`let-all-go`,
//!   which lifts only `red-alert` marks); `off` ends the alert and lets nobody go
//! - **Audited:** `red-alert-declared`, `red-alert-retitled` and `red-alert-ended` (each with
//!   `started` and `topic`), `agent-stop` and `agent-carry-on` with `via` `red-alert`

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use macroharness_spaces::{conversations, convo_delete};
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::{Outbound, RedAlert, RedAlertAction};
use microprotocol::agents::{Stop, StopState, STOP_CAUSE_RED_ALERT};
use microprotocol::red_alert::{self as record, Line};
use microprotocol::ui_events::{Event as UiEvent, Request as AgentRequest};
use microprotocol_util::audit::KIND_HARNESS;
use microprotocol_util::clock::LocalTime;
use microprotocol_util::process;
use serde_json::{json, Value};

use super::starting::microspace_of;
use super::{agent, auditing, Hub};

/// the least time between two looks at the record
const EVERY: Duration = Duration::from_secs(1);

/// who a front end's declaration is by
const FELIX: &str = microprotocol::agents::STARTER_FELIX;

/// the record's one fixed path, from the password database
pub fn record_path() -> Option<PathBuf> {
    record::record_path()
}

/// the alert the file at `path` holds, with no `held` yet; none when it is off, missing,
/// unreadable or garbled
pub fn read(path: &Path) -> Option<RedAlert> {
    let alert = record::read_at(path)?;
    Some(RedAlert {
        topic: alert.topic.trim().to_owned(),
        started: alert.started,
        by: alert.by,
        builds: alert.builds,
        held: Vec::new(),
    })
}

/// `HH:MM+11:00` from an RFC 3339 or `ymd_hms_offset` time; the text as it is when it has
/// no such shape
fn short_time(started: &str) -> String {
    let Some((_, time)) = started.split_once(['T', ' ']) else {
        return started.to_owned();
    };
    match (time.get(..5), time.len() >= 14, time.get(time.len().saturating_sub(6)..)) {
        (Some(clock), true, Some(offset)) => format!("{clock}{offset}"),
        _ => started.to_owned(),
    }
}

/// what the hub keeps of the alert
#[derive(Default)]
pub(super) struct RedAlertState {
    /// the alert as last read
    pub(super) last: Option<RedAlert>,
    /// when the record was last read
    pub(super) at: Option<Instant>,
    /// a start of the human's, confirmed, is on its way through the start gate
    pub(super) confirmed: bool,
    /// an agent's own declaration is being answered: its engage waits until it is sent
    deferring: bool,
    /// an engage waited for the answer
    engage_later: bool,
}

impl Hub {
    /// the alert now (read again once a second at most); tells every client of a change,
    /// takes every session down when it turns on, and lets the urgent mail held back by the
    /// gap go
    pub(super) fn red_alert_now(&mut self, now: Instant) -> Option<RedAlert> {
        let Some(path) = self.settings.red_alert_file.clone() else {
            return None;
        };
        if self
            .red_alert
            .at
            .is_some_and(|at| now.saturating_duration_since(at) < EVERY)
        {
            return self.red_alert.last.clone();
        }
        self.red_alert.at = Some(now);
        let found = read(&path).map(|mut alert| {
            alert.held = self.red_alert_held();
            alert
        });
        if found != self.red_alert.last {
            let before = std::mem::replace(&mut self.red_alert.last, found.clone());
            tracing::info!("red alert: {found:?}");
            self.clients.send_all(&Outbound::RedAlert {
                alert: found.clone(),
            });
            let turned_on = match (&before, &found) {
                (None, Some(_)) => true,
                (Some(old), Some(new)) => old.started != new.started,
                _ => false,
            };
            if before.is_none() && found.is_some() {
                // urgent mail waiting out the gap is told at once
                let sessions: Vec<String> = self.sessions.keys().cloned().collect();
                for session in sessions {
                    self.urgent_mail(&session);
                }
            }
            if turned_on {
                self.red_alert_engage();
            }
        }
        found
    }

    /// the agents holding a `red-alert` mark here, by address
    fn red_alert_held(&self) -> Vec<String> {
        let mut held: Vec<String> = self
            .stopping
            .marks
            .iter()
            .filter(|(_, stop)| stop.cause == STOP_CAUSE_RED_ALERT)
            .map(|(key, _)| self.stop_address(key))
            .collect();
        held.sort();
        held
    }

    /// the alert has turned on: every agent session ends with its turn, tools, shells and
    /// reminder runs, and its agent keeps a stop mark
    fn red_alert_engage(&mut self) {
        if self.red_alert.deferring {
            self.red_alert.engage_later = true;
            return;
        }
        let table = process::snapshot();
        let sessions: Vec<(String, Option<u32>)> = self
            .sessions
            .iter()
            .filter(|(_, live)| live.kind == agent::KIND && live.viewing.is_none())
            .map(|(id, live)| (id.clone(), live.instance.pid()))
            .collect();
        for (session, pid) in sessions {
            if let Some(key) = self.stop_key(&session) {
                self.red_alert_mark(&key);
            }
            let tree = pid
                .and_then(|pid| i32::try_from(pid).ok())
                .map(|pid| process::descendants(&table, pid))
                .unwrap_or_default();
            self.agent_down_red_alert(session, tree);
        }
        self.schedules.runner.stop_all();
    }

    /// the agent on `key` is marked stopped by the alert, unless a mark of any kind is on it
    /// already (then a pending one is stopped); audited
    fn red_alert_mark(&mut self, key: &(String, String)) {
        let stop = self.stopping.marks.entry(key.clone()).or_insert_with(|| Stop {
            state: StopState::Stopped,
            by: FELIX.to_owned(),
            at: LocalTime::now().ymd_hms_offset(),
            cause: STOP_CAUSE_RED_ALERT.to_owned(),
        });
        stop.state = StopState::Stopped;
        self.stops_changed(key, "marked stopped by the Red Alert");
        let address = self.stop_address(key);
        self.audit_red(&[
            ("event", json!("agent-stop")),
            ("target", json!(address)),
            ("by", json!(FELIX)),
            ("via", json!("red-alert")),
        ]);
    }

    /// an audit row by the harness
    fn audit_red(&self, fields: &[(&'static str, Value)]) {
        if !self.audit.is_on() {
            return;
        }
        self.audit.append(
            self.harness_who(),
            KIND_HARNESS,
            auditing::fields(fields.to_vec()),
        );
    }

    /// the audit row of a declaration or an end
    fn audit_red_alert(&self, event: &str, alert: &RedAlert, by: &str, via: &str) {
        self.audit_red(&[
            ("event", json!(event)),
            ("by", json!(by)),
            ("via", json!(via)),
            ("started", json!(alert.started)),
            ("topic", json!(alert.topic)),
        ]);
    }

    /// declare, retitle, end, ask after or let go of the alert; whether it worked, and what to
    /// tell
    pub(super) fn red_alert_run(
        &mut self,
        action: RedAlertAction,
        topic: &str,
        by: &str,
        via: &str,
    ) -> (bool, String) {
        let now = Instant::now();
        let Some(path) = self.settings.red_alert_file.clone() else {
            return (false, "this harness keeps no Red Alert record".to_owned());
        };
        // a look that is never older than the request
        self.red_alert.at = None;
        let on = self.red_alert_now(now);
        match action {
            RedAlertAction::Status => match on {
                None => (true, "No Red Alert is on".to_owned()),
                Some(alert) => (
                    true,
                    format!(
                        "Red Alert on since {}: {}, {} agents held, builds {}",
                        short_time(&alert.started),
                        alert.topic,
                        alert.held.len(),
                        alert.builds.unwrap_or(0)
                    ),
                ),
            },
            RedAlertAction::Declare => {
                let topic = match topic.trim() {
                    "" => "red alert",
                    text => text,
                };
                let started = LocalTime::now().ymd_hms_offset().replacen(' ', "T", 1);
                match record::declare_at(&path, topic, by, &started) {
                    Ok(alert) => {
                        let shown = RedAlert {
                            topic: alert.topic.clone(),
                            started: alert.started.clone(),
                            by: alert.by,
                            builds: alert.builds,
                            held: Vec::new(),
                        };
                        let event = if on.is_some() {
                            "red-alert-retitled"
                        } else {
                            "red-alert-declared"
                        };
                        self.audit_red_alert(event, &shown, by, via);
                        // this hub acts at once, on its own look
                        self.red_alert.at = None;
                        self.red_alert_now(now);
                        let what = if on.is_some() { "retitled" } else { "declared" };
                        (true, format!("Red Alert {what}: {}", alert.topic))
                    }
                    Err(err) => (false, format!("the Red Alert record could not be written: {err}")),
                }
            }
            RedAlertAction::Off => match record::off_at(&path) {
                Ok(None) => (true, "No Red Alert is on".to_owned()),
                Ok(Some(was)) => {
                    let shown = RedAlert {
                        topic: was.topic,
                        started: was.started,
                        by: was.by,
                        builds: was.builds,
                        held: Vec::new(),
                    };
                    self.audit_red_alert("red-alert-ended", &shown, by, via);
                    self.red_alert.at = None;
                    self.red_alert_now(now);
                    (
                        true,
                        format!(
                            "Red Alert ended: {} agents still held",
                            self.red_alert_held().len()
                        ),
                    )
                }
                Err(err) => (false, format!("the Red Alert record could not be removed: {err}")),
            },
            RedAlertAction::LetAllGo => {
                let gone = self.red_alert_let_all_go(via);
                (true, format!("Let {gone} agents go"))
            }
        }
    }

    /// every `red-alert` mark lifted, as the human's carry-on lifts one; how many
    fn red_alert_let_all_go(&mut self, via: &str) -> usize {
        let keys: Vec<(String, String)> = self
            .stopping
            .marks
            .iter()
            .filter(|(_, stop)| stop.cause == STOP_CAUSE_RED_ALERT)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &keys {
            self.stopping.marks.remove(key);
            self.stops_changed(key, "lifted: the human let all go");
            self.fails_reset(&key.0, &key.1);
            let address = self.stop_address(key);
            self.audit_red(&[
                ("event", json!("agent-carry-on")),
                ("target", json!(address)),
                ("by", json!(FELIX)),
                ("via", json!(via)),
            ]);
            match self.session_on(&key.0, &key.1) {
                Some(session) => self.stop_released(&session, key),
                None => self.mail_carry_on(&key.0, &key.1),
            }
        }
        keys.len()
    }

    /// a client's `red-alert` request, answered with `red-alert-answer`
    pub(super) fn red_alert_request(
        &mut self,
        client: ClientId,
        req: Option<String>,
        action: RedAlertAction,
        topic: &str,
    ) {
        let (ok, detail) = self.red_alert_run(action, topic, FELIX, "request");
        self.clients
            .send(client, Outbound::RedAlertAnswer { req, ok, detail });
    }

    /// The human's line, typed to an agent with no `origin`: when it is the command, the hub takes it
    /// (it goes to no agent and queues for none, and lifts no stop), and answers in the pane it
    /// was typed in; whether it was the command
    pub(super) fn red_alert_take(&mut self, client: ClientId, text: &str) -> bool {
        let Some(line) = record::parse_line(text) else {
            return false;
        };
        let (action, topic) = match line {
            Line::Declare { topic } => (RedAlertAction::Declare, topic),
            Line::Status => (RedAlertAction::Status, String::new()),
            Line::Off => (RedAlertAction::Off, String::new()),
        };
        let (ok, detail) = self.red_alert_run(action, &topic, FELIX, "typed");
        self.clients
            .send(client, Outbound::RedAlertAnswer { req: None, ok, detail });
        true
    }

    /// a MICA's `red-alert` request (`declare` only), answered with `stop-answer`; whether the
    /// line was one
    pub(super) fn red_alert_from_agent(&mut self, session: &str, payload: &Value) -> bool {
        let Ok(UiEvent::RedAlert { req, topic }) = serde_json::from_value::<UiEvent>(payload.clone())
        else {
            // malformed past its `req`: nothing to answer
            return true;
        };
        let Some(live) = self.sessions.get(session) else {
            return true;
        };
        let home = microspace_of(live);
        let by = match self.stop_key(session) {
            Some(key) => self.stop_address(&key),
            None => home,
        };
        // the answer goes before the engage, which closes this agent's own input
        self.red_alert.deferring = true;
        let (ok, detail) = self.red_alert_run(RedAlertAction::Declare, &topic, &by, "agent");
        self.tell_agent(session, &AgentRequest::StopAnswer { req, ok, detail });
        self.red_alert.deferring = false;
        if std::mem::take(&mut self.red_alert.engage_later) {
            self.red_alert_engage();
        }
        true
    }

    /// the start gate for a start that has no client to refuse: while an alert is on and the
    /// start isn't the human's confirmed one, the agent on `key` is marked and the start held
    pub(super) fn red_alert_hold(&mut self, key: &(String, String)) -> bool {
        if self.red_alert_now(Instant::now()).is_none() || self.red_alert.confirmed {
            return false;
        }
        if !self.stopping.marks.contains_key(key) {
            self.red_alert_mark(key);
        }
        true
    }

    /// the start gate: while an alert is on, an agent start that isn't the human's confirmed one
    /// marks its agent (so its mail and reminders are held) and is refused with why
    pub(super) fn red_alert_gate_start(&mut self, location: &str, payload: &Value) -> Option<String> {
        self.red_alert_now(Instant::now())?;
        if self.red_alert.confirmed {
            return None;
        }
        if let Some(key) = self.start_agent_key(location, payload) {
            if !self.stopping.marks.contains_key(&key) {
                self.red_alert_mark(&key);
            }
        }
        Some("a Red Alert is on: no agent starts until the human lets it go".to_owned())
    }

    /// the (microspace, stamp) of the agent a `start` names (its payload's `conversation`);
    /// none for a new agent
    fn start_agent_key(&self, location: &str, payload: &Value) -> Option<(String, String)> {
        let asked = payload
            .get("conversation")
            .and_then(Value::as_str)
            .filter(|asked| *asked != "-")?;
        let (location, dir) = self.locate(location).ok()?;
        let convos = self.convos(&location, &dir);
        let id = convo_delete::resolve(&convos, asked).ok()?;
        Some((location, conversations::stamp_in(&convos, &id)))
    }

    /// the timer's look at the record
    pub(super) fn red_alert_tick(&mut self, now: Instant) {
        self.red_alert_now(now);
    }

    /// the message a client gets as it connects: only while an alert is on
    /// (a client that hears nothing takes it as off)
    pub(super) fn red_alert_replay(&self) -> Option<Outbound> {
        self.red_alert.last.clone().map(|alert| Outbound::RedAlert {
            alert: Some(alert),
        })
    }

    /// when the record is next looked at: a second after the last look, so
    /// that a quiet hub still sees a change within a second; none when no
    /// record is set
    pub(super) fn red_alert_due(&self) -> Option<Instant> {
        self.settings.red_alert_file.as_ref()?;
        Some(
            self.red_alert
                .at
                .map_or_else(Instant::now, |at| at + EVERY),
        )
    }
}
