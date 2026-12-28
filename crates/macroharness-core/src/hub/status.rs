//! an agent's `status` on its summary: the Level 3 state's token, worked
//! out once here by the agent-states design's table (the first match wins)
//! from the summary's other fields, so every app draws the same

use microprotocol::agents::AgentStatus;
use microprotocol::ui_events::STEP_COMPACTING;
use serde_json::{Map, Value};

/// the status of a running session's agent from its summary's fields;
/// `restarted`: the session is a restart's new one (a front end's or
/// MICA's own `/restart`), so it is Restarting until MICA's first `state`
pub(super) fn status_of(fields: &Map<String, Value>, restarted: bool) -> AgentStatus {
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let inner = |key: &str, field: &str| {
        fields
            .get(key)
            .and_then(|value| value.get(field))
            .and_then(Value::as_str)
    };
    let stop = inner("stop", "state");
    let state = text("state");
    match text("agent_ending") {
        Some("stopped") => return AgentStatus::Exiting,
        Some("restarting") => return AgentStatus::Restarting,
        _ => {}
    }
    let Some(state) = state else {
        return if restarted {
            AgentStatus::Restarting
        } else {
            AgentStatus::Starting
        };
    };
    match state {
        "approval" => AgentStatus::NeedsApproval,
        "waiting" => AgentStatus::HasQuestion,
        "idle" | "paused" | "limited" if stop == Some("stopped") => {
            if fields.get("mail").and_then(Value::as_u64).unwrap_or(0) > 0 {
                AgentStatus::StoppedHasMail
            } else {
                AgentStatus::Stopped
            }
        }
        // a window-limited agent whose try waits for a slot (180610)
        "limited" if text("held") == Some("pace") => AgentStatus::PausedByPacer,
        "limited" => match inner("limit", "kind") {
            Some("window") => AgentStatus::PausedTillReset,
            _ => AgentStatus::PausedForCredit,
        },
        "idle" if text("held") == Some("pace") => AgentStatus::PausedByPacer,
        "paused" => AgentStatus::Asleep,
        "idle" => AgentStatus::Idle,
        // working, or a newer activity maha reads as working
        _ if stop == Some("pending") => AgentStatus::StopsAfterTurn,
        // MICA's `title` says a compaction runs (its `step`, copied in)
        _ if text("step") == Some(STEP_COMPACTING) => AgentStatus::Compacting,
        _ if fields.get("tool").and_then(Value::as_bool) == Some(true) => {
            AgentStatus::WaitingOnWorker
        }
        _ => AgentStatus::WaitingOnAi,
    }
}

/// a summary limited by a window: the one limited row that may say `held`
/// (180610); a credit limit waits for credit, never a slot
pub(super) fn held_limited(fields: &Map<String, Value>) -> bool {
    fields.get("state").and_then(Value::as_str) == Some("limited")
        && fields
            .get("limit")
            .and_then(|limit| limit.get("kind"))
            .and_then(Value::as_str)
            == Some("window")
}

/// [`status_of`] as the summary's value
pub(super) fn status_value(fields: &Map<String, Value>, restarted: bool) -> Value {
    serde_json::to_value(status_of(fields, restarted)).expect("plain data")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status(fields: Value) -> AgentStatus {
        status_of(fields.as_object().expect("an object"), false)
    }

    #[test]
    fn an_ending_wins_over_every_state() {
        let fields = json!({"state": "approval", "agent_ending": "stopped"});
        assert_eq!(status(fields), AgentStatus::Exiting);
        let fields = json!({"state": "working", "agent_ending": "restarting"});
        assert_eq!(status(fields), AgentStatus::Restarting);
    }

    #[test]
    fn no_state_is_starting_or_after_a_restart_restarting() {
        assert_eq!(status(json!({})), AgentStatus::Starting);
        assert_eq!(status_of(&Map::new(), true), AgentStatus::Restarting);
        // once MICA tells a state, the restart is over
        let fields = json!({"state": "idle"});
        let fields = fields.as_object().expect("an object");
        assert_eq!(status_of(fields, true), AgentStatus::Idle);
    }

    #[test]
    fn a_gate_wins_over_a_pending_stop() {
        let pending = json!({"state": "pending", "at": "x"});
        let fields = json!({"state": "approval", "stop": pending});
        assert_eq!(status(fields), AgentStatus::NeedsApproval);
        let fields = json!({"state": "waiting", "stop": pending});
        assert_eq!(status(fields), AgentStatus::HasQuestion);
    }

    #[test]
    fn working_is_stopping_then_worker_then_ai() {
        let pending = json!({"state": "pending", "at": "x"});
        let fields = json!({"state": "working", "tool": true, "stop": pending});
        assert_eq!(status(fields), AgentStatus::StopsAfterTurn);
        let fields = json!({"state": "working", "tool": true});
        assert_eq!(status(fields), AgentStatus::WaitingOnWorker);
        assert_eq!(status(json!({"state": "working"})), AgentStatus::WaitingOnAi);
        // a newer activity is read as working
        assert_eq!(status(json!({"state": "dreaming"})), AgentStatus::WaitingOnAi);
    }

    #[test]
    fn a_compaction_is_compacting_after_a_pending_stop_before_a_tool() {
        let pending = json!({"state": "pending", "at": "x"});
        let fields = json!({"state": "working", "step": "compacting", "stop": pending});
        assert_eq!(status(fields), AgentStatus::StopsAfterTurn);
        let fields = json!({"state": "working", "step": "compacting", "tool": true});
        assert_eq!(status(fields), AgentStatus::Compacting);
        assert_eq!(status(json!({"state": "working", "step": "compacting"})), AgentStatus::Compacting);
        // a step this harness doesn't know is read as working
        assert_eq!(status(json!({"state": "working", "step": "musing"})), AgentStatus::WaitingOnAi);
        // a gate still wins
        assert_eq!(status(json!({"state": "approval", "step": "compacting"})), AgentStatus::NeedsApproval);
    }

    #[test]
    fn a_stop_says_stopped_with_or_without_mail() {
        let stopped = json!({"state": "stopped", "at": "x"});
        let fields = json!({"state": "idle", "stop": stopped, "held": "pace"});
        assert_eq!(status(fields), AgentStatus::Stopped);
        let fields = json!({"state": "limited", "stop": stopped, "mail": 2});
        assert_eq!(status(fields), AgentStatus::StoppedHasMail);
    }

    #[test]
    fn a_limit_is_by_its_kind() {
        let fields = json!({"state": "limited", "limit": {"kind": "window"}});
        assert_eq!(status(fields), AgentStatus::PausedTillReset);
        let fields = json!({"state": "limited", "limit": {"kind": "credit"}});
        assert_eq!(status(fields), AgentStatus::PausedForCredit);
        assert_eq!(status(json!({"state": "limited"})), AgentStatus::PausedForCredit);
    }

    #[test]
    fn a_window_limit_held_for_a_slot_is_paused_by_pacer() {
        let fields = json!({"state": "limited", "limit": {"kind": "window"}, "held": "pace"});
        assert_eq!(status(fields), AgentStatus::PausedByPacer);
        // a stop still wins
        let stopped = json!({"state": "stopped", "at": "x"});
        let fields = json!({"state": "limited", "limit": {"kind": "window"}, "held": "pace", "stop": stopped});
        assert_eq!(status(fields), AgentStatus::Stopped);
    }

    #[test]
    fn only_a_window_limit_may_be_held() {
        let held = |fields: Value| held_limited(fields.as_object().expect("an object"));
        assert!(held(json!({"state": "limited", "limit": {"kind": "window"}})));
        assert!(!held(json!({"state": "limited", "limit": {"kind": "credit"}})));
        assert!(!held(json!({"state": "limited"})));
        assert!(!held(json!({"state": "idle", "limit": {"kind": "window"}})));
    }

    #[test]
    fn idle_is_held_asleep_or_idle() {
        let fields = json!({"state": "idle", "held": "pace"});
        assert_eq!(status(fields), AgentStatus::PausedByPacer);
        assert_eq!(status(json!({"state": "paused"})), AgentStatus::Asleep);
        assert_eq!(status(json!({"state": "idle"})), AgentStatus::Idle);
    }
}
