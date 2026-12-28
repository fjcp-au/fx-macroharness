//! `agent-command`: one agent sends others a slash command (`/provider`,
//! `/model` or `/tier`), for their own harness to run (fx-microprotocol's
//! `docs/agent-command.md`; the design is the suite's design repo's
//! `docs/2026-12-06-agent-slash-commands-design.md`).
//!
//! - **Only from a MICA's own session:** the request is taken from an agent
//!   session's line alone; a client's is not a request (the wire refuses
//!   it), so the asker is always the session, and `by` (its `CODE/STAMP`)
//!   is never taken from the request
//! - **Refused as a whole** (the answer's `detail`): a command that is not
//!   one of the set, or whose name is not one word; no agent named; the
//!   asker named (it runs the command itself)
//! - **Each agent named** (`CODE/NAME`, or `NAME` in the asker's microspace,
//!   found as for the emergency switch):
//!   - active here, its MICA offering `agent-command-target` in its `hello`:
//!     the line is held for its next prompt, `sent`
//!   - active here, its MICA not offering it: `too-old`, nothing sent
//!   - active here, but stopping or restarting: `refused`
//!   - held by another harness: `not-here`
//!   - run by no session: `not-active`, nothing sent (it starts on its own
//!     pins)
//! - **The held lines:**
//!   - one per kind: a second `/provider` before the prompt replaces the
//!     first, and leaves a held `/tier` or `/model` alone
//!   - sent one a prompt, in the order provider, tier, model
//!   - origin `harness`, with `by`
//!   - past a stop, the limit's hold and the pacer's hold
//!     (`Hub::submit_if_idle`)
//!   - they go on with the new session when the agent's session restarts;
//!     dropped, and logged, when it ends, or when the new session's MICA
//!     doesn't offer `agent-command-target`
//! - **Audited:** a `harness` entry `agent-command` for each agent named

use std::collections::{BTreeMap, BTreeSet};

use microprotocol::agents::{
    Command, CommandKind, CommandOutcome, CommandResult, HARNESS_FEATURE_AGENT_COMMAND_TARGET,
};
use microprotocol::ui_events::{Event as UiEvent, Request as AgentRequest, ORIGIN_HARNESS};
use microprotocol_util::audit::KIND_HARNESS;
use serde_json::json;

use super::idle::at_prompt;
use super::starting::microspace_of;
use super::*;
use macroharness_prompts::idle::HARNESS_CLIENT;

/// the whole request's refusal when it names no agent
const NO_AGENTS: &str = "name the agents to send it to";

/// the whole request's refusal when it names the asker
const ASKER_NAMED: &str = "the asker runs the command itself: leave it out";

/// the detail of an agent no session runs
const NOT_ACTIVE: &str = "switch it from its transcript, or with `--set-default-provider`";

/// the sent commands under way
#[derive(Default)]
pub(super) struct Commands {
    /// the sessions whose MICA offers `agent-command-target` in its `hello`
    targets: BTreeSet<SessionId>,
    /// each session's held lines, one per kind, by the order they run in
    held: BTreeMap<SessionId, BTreeMap<u8, Held>>,
}

/// a sent command's line, held for its agent's prompt
#[derive(Debug, Clone)]
struct Held {
    /// `/provider NAME`
    text: String,
    /// the asker's `CODE/STAMP`
    by: String,
}

/// where a kind's line runs among the held ones: provider, tier, then model
fn rank(kind: CommandKind) -> u8 {
    match kind {
        CommandKind::Provider => 0,
        CommandKind::Tier => 1,
        CommandKind::Model => 2,
        CommandKind::Other => 3,
    }
}

fn result(agent: &str, outcome: CommandOutcome, detail: &str) -> CommandResult {
    CommandResult {
        agent: agent.to_owned(),
        outcome,
        detail: detail.to_owned(),
    }
}

impl Hub {
    /// a MICA's `hello`: whether it can be sent a command
    pub(super) fn command_hello(&mut self, session: &str, payload: &Value) {
        if payload.get("type").and_then(Value::as_str) != Some("hello") {
            return;
        }
        let offers = payload
            .get("features")
            .and_then(Value::as_array)
            .is_some_and(|features| {
                features
                    .iter()
                    .any(|feature| feature.as_str() == Some(HARNESS_FEATURE_AGENT_COMMAND_TARGET))
            });
        if offers {
            self.commands.targets.insert(session.to_owned());
        } else {
            self.commands.targets.remove(session);
        }
    }

    /// a MICA's `agent-command`, answered with `agent-command-result`;
    /// whether the line was one
    pub(super) fn command_take(&mut self, session: &str, payload: &Value) -> bool {
        if payload.get("type").and_then(Value::as_str) != Some("agent-command") {
            return false;
        }
        let Ok(UiEvent::AgentCommand {
            req,
            agents,
            command,
        }) = serde_json::from_value::<UiEvent>(payload.clone())
        else {
            // malformed past its `req`: nothing to answer
            return true;
        };
        let answer = self.command_request(session, &agents, &command);
        let (results, detail) = match answer {
            Ok(results) => (results, String::new()),
            Err(detail) => (Vec::new(), detail),
        };
        self.tell_agent(
            session,
            &AgentRequest::AgentCommandResult {
                req,
                results,
                detail,
            },
        );
        true
    }

    /// each agent's result, or why the request was refused as a whole
    fn command_request(
        &mut self,
        session: &str,
        agents: &[String],
        command: &Command,
    ) -> Result<Vec<CommandResult>, String> {
        let Some(text) = command.line() else {
            return Err(match command.kind.word() {
                None => "only /provider, /model and /tier can be sent".to_owned(),
                Some(word) => format!("/{word} needs one name, or default"),
            });
        };
        if agents.is_empty() {
            return Err(NO_AGENTS.into());
        }
        let Some(live) = self.sessions.get(session) else {
            return Err("the asking session is gone".into());
        };
        let home = microspace_of(live);
        let Some(stamp) = self.stamp_of(session) else {
            return Err("this session has no agent stamp yet".into());
        };
        let by = format!("{}/{stamp}", self.code_of(&home));
        let home = (home, stamp);
        let mut found = Vec::with_capacity(agents.len());
        for name in agents {
            match self.emergency_target(name, Some(&home)) {
                Ok(target) => {
                    if target.location == home.0 && target.entry.stamp == home.1 {
                        return Err(ASKER_NAMED.into());
                    }
                    found.push(Ok(target));
                }
                Err(detail) => found.push(Err(result(name, CommandOutcome::Refused, &detail))),
            }
        }
        let held = Held { text, by };
        let rank = rank(command.kind);
        let results: Vec<CommandResult> = found
            .into_iter()
            .map(|found| match found {
                Ok(target) => self.command_one(&target, rank, &held),
                Err(refused) => refused,
            })
            .collect();
        self.audit_command(session, &held.by, command, &results);
        Ok(results)
    }

    /// a `harness` entry `agent-command` for each agent named, as for a
    /// stop: the asker (`by`), the `target`, the `command` and its `value`,
    /// and the `outcome`, the result's own (`sent`, held for its prompt or
    /// not, `too-old`, `not-here`, `not-active`, `refused`)
    fn audit_command(&self, session: &str, by: &str, command: &Command, results: &[CommandResult]) {
        let Some(who) = self.audit_who(session) else {
            return;
        };
        let kind = command.kind.word().unwrap_or_default();
        for result in results {
            let outcome = serde_json::to_value(result.outcome).unwrap_or_default();
            let fields = vec![
                ("event", json!("agent-command")),
                // `agent` is the log's own field (the writer)
                ("target", json!(result.agent)),
                ("by", json!(by)),
                ("via", json!("agent")),
                ("command", json!(kind)),
                ("value", json!(command.name)),
                ("outcome", outcome),
            ];
            self.audit
                .append(who.clone(), KIND_HARNESS, auditing::fields(fields));
        }
    }

    /// one agent's line held for its prompt, or why not
    fn command_one(&mut self, target: &emergency::Target, rank: u8, held: &Held) -> CommandResult {
        let agent = target.address.as_str();
        let Some(session) = self.session_on(&target.location, &target.entry.stamp) else {
            return if target.entry.held {
                let detail = "a session this harness doesn't run holds it: send it from there";
                result(agent, CommandOutcome::NotHere, detail)
            } else {
                result(agent, CommandOutcome::NotActive, NOT_ACTIVE)
            };
        };
        let down = self
            .sessions
            .get(&session)
            .is_none_or(|live| live.down.is_some());
        if down {
            let detail = "it is stopping or restarting: send it once it is up";
            return result(agent, CommandOutcome::Refused, detail);
        }
        if !self.commands.targets.contains(&session) {
            let detail = "its harness can't be sent a command: it needs a newer fx-microharness";
            return result(agent, CommandOutcome::TooOld, detail);
        }
        self.commands
            .held
            .entry(session.clone())
            .or_default()
            .insert(rank, held.clone());
        self.submit_if_idle(&session);
        let detail = if self.commands.held.contains_key(&session) {
            "it runs at its next prompt"
        } else {
            ""
        };
        result(agent, CommandOutcome::Sent, detail)
    }

    /// the session's first held command, sent if it is at its prompt (past
    /// a stop, the limit and the pacer); whether one went. A session whose
    /// MICA no longer offers `agent-command-target` (one restarted on an
    /// older MICA) is sent none: they are dropped, and logged, at its prompt
    /// (its `hello` came before)
    pub(super) fn command_deliver(&mut self, session: &str) -> bool {
        if !self.commands.held.contains_key(session) {
            return false;
        }
        if !self.commands.targets.contains(session) {
            let ready = self
                .sessions
                .get(session)
                .is_some_and(|live| at_prompt(live.runtime.summary()));
            if ready {
                self.command_drop(session, "its MICA can't be sent a command");
            }
            return false;
        }
        let Some(first) = self
            .commands
            .held
            .get(session)
            .and_then(|lines| lines.first_key_value())
            .map(|(rank, held)| (*rank, held.clone()))
        else {
            return false;
        };
        let (rank, held) = first;
        if !self.harness_line_to(session, &held.text, Some(&held.by)) {
            return false;
        }
        if let Some(lines) = self.commands.held.get_mut(session) {
            lines.remove(&rank);
            if lines.is_empty() {
                self.commands.held.remove(session);
            }
        }
        true
    }

    /// a harness-origin line (with its sender, `by`, when it has one) to the
    /// session, if it is up and at its prompt; whether it went. The
    /// emergency switch's line and a sent command's both go this way
    pub(super) fn harness_line_to(&mut self, session: &str, text: &str, by: Option<&str>) -> bool {
        let Some(live) = self.sessions.get_mut(session) else {
            return false;
        };
        if live.viewing.is_some() || live.down.is_some() || !at_prompt(live.runtime.summary()) {
            return false;
        }
        let mut line = json!({"type": "line", "text": text, "origin": ORIGIN_HARNESS});
        if let Some(by) = by {
            line["by"] = json!(by);
        }
        match live.runtime.input(HARNESS_CLIENT, &line) {
            Ok(forward) => {
                live.watcher_line = false;
                self.forward(session, forward);
                true
            }
            Err(message) => {
                tracing::warn!("harness line to {session}: {message}");
                false
            }
        }
    }

    /// a restarted session's held commands go on with the new session; its
    /// MICA says in its own `hello` whether it can be sent one
    pub(super) fn command_moved(&mut self, old: &str, new: &str) {
        if let Some(lines) = self.commands.held.remove(old) {
            self.commands.held.insert(new.to_owned(), lines);
        }
        self.commands.targets.remove(old);
    }

    /// a session is gone for good: its held commands are dropped, and logged
    pub(super) fn command_gone(&mut self, session: &str) {
        self.commands.targets.remove(session);
        self.command_drop(session, "it ended before its prompt");
    }

    /// the session's held commands dropped, each logged with `why`
    fn command_drop(&mut self, session: &str, why: &str) {
        for (_, held) in self.commands.held.remove(session).into_iter().flatten() {
            tracing::info!(
                "sent command {} by {} dropped: the session {session}: {why}",
                held.text,
                held.by
            );
        }
    }
}
