//! Pausing, from any client and with no attach: a terminal's paused label
//! (`label`, kept by the terminal's runtime), and an agent session paused as
//! The human would at its prompt (`pause`): blank Enters, one per returned
//! `prompt`, until MICA is `away` (at most `PAUSE_BLANKS`). A blank Enter
//! after a failed turn resends it, so anything but a title, a blank line, a
//! replay or the usage limits coming back stops the pause at once: at most
//! one retried turn, never a run of them. A watcher's own input stops it
//! too, and so does a queued line (its next prompt is that line's).
//!
//! Unpausing (`unpause`) sends a paused agent's MICA `{"type":"unpause"}`
//! at its `prompt` gate (fx-microprotocol's `docs/pause.md`): it starts no
//! turn and resends nothing; only a MICA whose `hello` names `unpause`
//! takes it, which the summary's `can_unpause` says.

use serde_json::{json, Value};

use super::stopping::Confirmed;
use super::{no_session, Handled, Hub};
use macroharness_prompts::idle::HARNESS_CLIENT;
use macroharness_sessions::agent;
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::{Outbound, SessionId};

/// the most blank Enters a pause sends: MICA is `away` after three empty
/// submissions in a row
pub const PAUSE_BLANKS: u8 = 3;

/// MICA's lines that leave a pause going: what it answers a blank Enter
/// with, and a replay some watcher asked for
const PAUSE_PASSES: &[&str] = &[
    "title",
    "blank-line",
    "history-begin",
    "history",
    "history-done",
    "usage-limits",
    "usage-spend",
];

impl Hub {
    /// a `label` request: the terminal's paused label set or cleared
    pub(super) fn label(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        paused: bool,
    ) -> Handled {
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err(no_session(req, &session));
        };
        if !live.runtime.label_paused(paused) {
            let message = format!(
                "only a terminal session has a paused label (this one is {})",
                live.kind
            );
            return Err(Outbound::error(req, Some(&session), message));
        }
        self.clients.send(
            client,
            Outbound::Labelled {
                req,
                session: session.clone(),
                paused,
            },
        );
        self.refresh(&session);
        Ok(())
    }

    /// a `pause` request: refused unless the agent is idle at its prompt,
    /// with nothing queued and no pause going, and not set to stay awake
    pub(super) fn pause(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
    ) -> Handled {
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err(no_session(req, &session));
        };
        let refusal = if live.kind != agent::KIND {
            Some(format!(
                "only an agent session pauses (this one is {}; a terminal's pause is its `label`)",
                live.kind
            ))
        } else if let Some(down) = &live.down {
            Some(format!("it is {}", down.then.doing()))
        } else if live.kept_awake() {
            Some("it stays awake".to_owned())
        } else if live.pausing.is_some() {
            Some("it is going to sleep already".to_owned())
        } else if !live.queue.is_empty() {
            Some("it has lines queued".to_owned())
        } else {
            let summary = live.runtime.summary().unwrap_or_default();
            let field = |name: &str| summary.get(name).and_then(Value::as_str);
            match (field("state"), field("gate")) {
                (Some("idle"), Some("prompt")) => None,
                (Some("paused"), _) => Some("it is asleep already".to_owned()),
                (state, _) => Some(format!(
                    "it isn't idle at its prompt (it is {})",
                    state.unwrap_or("starting")
                )),
            }
        };
        if let Some(message) = refusal {
            return Err(Outbound::error(req, Some(&session), message));
        }
        live.pausing = Some(PAUSE_BLANKS);
        self.clients.send(
            client,
            Outbound::Pausing {
                req,
                session: session.clone(),
            },
        );
        self.pause_blank(&session);
        Ok(())
    }

    /// an `unpause` request: refused unless the agent is paused at its
    /// prompt and its MICA takes `unpause`; a pause going stops; with
    /// `lift_stop` (the human confirmed it), a stop on the agent lifts once it
    /// succeeds (101150)
    pub(super) fn unpause(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        lift_stop: bool,
    ) -> Handled {
        self.unpause_only(client, req, session.clone())?;
        if lift_stop {
            self.stop_lift_running(client, &session, Confirmed::Wake);
        }
        Ok(())
    }

    /// `unpause`, its stop left as it is
    fn unpause_only(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
    ) -> Handled {
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err(no_session(req, &session));
        };
        let summary = live.runtime.summary().unwrap_or_default();
        let field = |name: &str| summary.get(name).and_then(Value::as_str);
        if live.kind == agent::KIND && live.pausing.is_some() && field("state") != Some("paused") {
            // a pause going, MICA not away yet: stopping it is the unpause
            live.pausing = None;
            self.clients.send(
                client,
                Outbound::Unpaused {
                    req,
                    session: session.clone(),
                },
            );
            self.refresh(&session);
            return Ok(());
        }
        let refusal = if live.kind != agent::KIND {
            Some(format!(
                "only an agent session unpauses (this one is {}; a terminal's pause is its `label`)",
                live.kind
            ))
        } else if let Some(down) = &live.down {
            Some(format!("it is {}", down.then.doing()))
        } else if field("state") != Some("paused") {
            Some(format!(
                "it isn't asleep (it is {})",
                field("state").unwrap_or("starting")
            ))
        } else if summary.get("can_unpause") != Some(&Value::Bool(true)) {
            Some(
                "this agent's MICA is too old to wake; send it a message or restart it"
                    .to_owned(),
            )
        } else if field("gate") != Some("prompt") {
            Some("it isn't at its prompt".to_owned())
        } else {
            None
        };
        if let Some(message) = refusal {
            return Err(Outbound::error(req, Some(&session), message));
        }
        live.pausing = None;
        let unpause = json!({"type": "unpause"});
        let forward = live
            .runtime
            .input(HARNESS_CLIENT, &unpause)
            .map_err(|message| Outbound::error(req.clone(), Some(&session), message))?;
        self.forward(&session, forward);
        self.clients.send(
            client,
            Outbound::Unpaused {
                req,
                session: session.clone(),
            },
        );
        self.refresh(&session);
        Ok(())
    }

    /// the pause's next blank Enter, as the harness's own line
    fn pause_blank(&mut self, session: &str) {
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        let left = live.pausing.unwrap_or_default();
        live.pausing = Some(left.saturating_sub(1));
        let blank = json!({"type": "line", "text": ""});
        match live.runtime.input(HARNESS_CLIENT, &blank) {
            Ok(forward) => self.forward(session, forward),
            Err(message) => {
                tracing::warn!("pausing {session}: {message}");
                live.pausing = None;
                self.refresh(session);
            }
        }
    }

    /// one line from MICA, while a pause goes: the next blank Enter at a
    /// returned `prompt`, or the pause over
    pub(super) fn pause_output(&mut self, session: &str, payload: &Value) {
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        let Some(left) = live.pausing else {
            return;
        };
        let kind = payload.get("type").and_then(Value::as_str).unwrap_or("");
        if PAUSE_PASSES.contains(&kind) {
            return;
        }
        if kind != "prompt" {
            live.pausing = None;
            return;
        }
        let away = live
            .runtime
            .summary()
            .is_some_and(|summary| summary.get("state") == Some(&json!("paused")));
        if away || left == 0 || !live.queue.is_empty() {
            live.pausing = None;
        } else {
            self.pause_blank(session);
        }
    }

    /// a watcher's own input to an agent (but a replay it asks for) stops
    /// a pause going: its next prompt is the watcher's
    pub(super) fn pause_interrupted(&mut self, session: &str, payload: &Value) {
        let replay = matches!(
            payload.get("type").and_then(Value::as_str),
            Some("replay" | "replay-more")
        );
        if let Some(live) = self.sessions.get_mut(session) {
            if !replay {
                live.pausing = None;
            }
        }
    }
}
