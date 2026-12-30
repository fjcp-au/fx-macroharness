//! Telling a running agent that its stop is pending (fx-microprotocol's
//! `docs/agent-stop.md`, "Reaching a running agent"; item 033259).
//!
//! - **The line:** `stop-pending { by, at, active }`, sent only to a MICA whose
//!   `hello` names `stop-pending`; an older MICA is sent nothing
//! - **Active** while the agent's mark is `pending`; **withdrawn** (`active:
//!   false`) when the mark is lifted or reaches `stopped`
//! - **Kept per session:** what each session was last told, so a line goes
//!   only on a change, and a new session of a pending agent (a reconnect) is
//!   told as soon as its `hello` and its stamp are known
//! - **No answer:** the line gets none; the state file's mark is the record

use microprotocol::agents::StopState;
use microprotocol::ui_events::{Request, HELLO_FEATURE_STOP_PENDING};
use serde_json::Value;

use super::Hub;

impl Hub {
    /// an agent's output line: a `hello` says whether its MICA hears
    /// `stop-pending`; a pending stop is told at once
    pub(super) fn stop_pending_hello(&mut self, session: &str, payload: &Value) {
        if payload.get("type").and_then(Value::as_str) != Some("hello") {
            return;
        }
        let hears = payload
            .get("features")
            .and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|named| named == HELLO_FEATURE_STOP_PENDING));
        if hears {
            self.stopping.hears.insert(session.into());
        } else {
            self.stopping.hears.remove(session);
            self.stopping.told.remove(session);
        }
        self.stop_pending_sync(session);
    }

    /// a session is gone: it is told nothing more
    pub(super) fn stop_pending_gone(&mut self, session: &str) {
        self.stopping.hears.remove(session);
        self.stopping.told.remove(session);
    }

    /// the session's MICA told what its agent's mark says now: a pending mark
    /// is sent when new or changed, and withdrawn when it is no longer pending
    pub(super) fn stop_pending_sync(&mut self, session: &str) {
        if !self.stopping.hears.contains(session) {
            return;
        }
        let pending = self.stop_key(session).and_then(|key| {
            let stop = self.stopping.marks.get(&key)?;
            (stop.state == StopState::Pending).then(|| (stop.by.clone(), stop.at.clone()))
        });
        let told = self.stopping.told.get(session).cloned();
        match (pending, told) {
            (Some(now), Some(then)) if now == then => {}
            (Some((by, at)), _) => {
                self.stopping.told.insert(session.to_owned(), (by.clone(), at.clone()));
                self.tell_agent(session, &Request::StopPending { by, at, active: true });
            }
            (None, Some((by, at))) => {
                self.stopping.told.remove(session);
                self.tell_agent(session, &Request::StopPending { by, at, active: false });
            }
            (None, None) => {}
        }
    }

    /// the mark on `key`'s agent changed: its session, if one runs it, is told
    pub(super) fn stop_pending_changed(&mut self, key: &(String, String)) {
        if let Some(session) = self.session_on(&key.0, &key.1) {
            self.stop_pending_sync(&session);
        }
    }
}
