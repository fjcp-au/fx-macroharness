//! the harness's own audit entries (mitp `docs/audit-log.md`): an
//! `approval` for each approval a client answers, an `agent` for each
//! folder agent's start, resume, restart, stop and end, a `mail` for each
//! message the mover delivers, and a `harness` for its own start and the
//! resume queue's report (the `notification` entries are `hub::push`'s and
//! `hub::notified`'s). The keeper (`macroharness_sessions::audit::
//! AuditLog`) writes them in order, off the hub's thread
//!
//! - an approval's `ask` is the gate's serial, so it shares its ask's key
//!   with the ask's `notification` entries; its `call_id` is the gate's,
//!   when MICA sends one (mitp 5.19.0)
//! - an interrupt (⌃C) while an approval waits is a declined `approval`, so
//!   the ask's `ended` is `answered`; a session closed (`stop`) while it
//!   waits writes no `approval`, and its ask's `ended` is `withdrawn`, as
//!   for any agent that ends while it asks
//! - an approval that opens a pass has `grants` (mitp 6.9.0):
//!   `five-minutes` for `decide` `five-minutes`, or a transcript's `5` where
//!   the gate opens that pass; `read-pass` for `decide` `read-pass` or a
//!   transcript's `r`, with `pass_host` the gate's read-pass host
//! - a `mail` entry has `first_from_other` (`true`) only on the first
//!   message its recipient has from someone other than its starter
//!   (`hub::first_mail`)
//!
//! Defaults not confirmed by the human:
//! - an approval's `subject` is the tool's name as miha writes it
//!   (`tool_of`); text is capped by `audit::cap_text` (120 characters, the
//!   last an ellipsis)
//! - `decide` (by ask id: a notification's Approve or Deny, or a Mac card's
//!   button) is `via` `decide`; a `decision` line is `phone` from a remote
//!   client, `mac-transcript` from a local one; an interrupt is `declined`,
//!   and a `show` answers nothing
//! - `ended`'s `reason`: exit 0 of an agent another started is `end-agent`,
//!   any other exit 0 (or the last watcher leaving, or the conversation
//!   deleted) is `closed`, anything else `crashed`; a harness shutting down
//!   or restarting an agent writes no `ended`
//! - `first-message` carries the start's task, its first line, as `text`
//!
//! An entry's `agent` is `CODE/NAME` as macromail resolves it (arch,
//! 2026-11-22, agreed with miha): the slug of the name typed, else the slug
//! in the folder's name, else the code alone

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use macroharness_sessions::agent;
use macroharness_spaces::{agents, conversations};
use macroharness_wire::kind::Asked;
use macroharness_wire::kind::{ClientId, Runtime};
use macroharness_wire::wire::{Decision, EndReason, SessionId};
use microprotocol::agents::Role;
use microprotocol::limits::CANCEL_CHOICE;
use microprotocol_util::audit::{cap_text, Who, KIND_HARNESS};
use serde::Serialize;

use super::{starting, Hub};

/// an agent the resume did not start, in `resume-queue`'s `held`,
/// `skipped` or `failed`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct ResumeEntry {
    /// the agent's `CODE/NAME` address, or `microspace/stamp` when it has none
    pub(super) agent: String,
    /// with `held`, why: a `resume::HoldReason`'s wire name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reason: Option<String>,
    /// with `failed`, why
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) detail: Option<String>,
}

/// a text's first line, trimmed, as `first-message` keeps a task
fn first_line(text: &str) -> &str {
    text.trim_start().lines().next().unwrap_or("").trim_end()
}

/// the `agent` entry a session's first announcement writes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fresh {
    Started,
    Resumed,
}

/// an `agent` session's state for the audit log, kept by the hub
#[derive(Debug, Default)]
pub(super) struct Auditing {
    /// agent sessions whose first announcement writes an entry
    pub(super) fresh: BTreeMap<SessionId, Fresh>,
}

/// an approval answer, from the reply MICA is sent: approved, declined, or
/// none (a `show`, which only shows the call)
pub(super) fn approval_answer(payload: &Value) -> Option<bool> {
    if agent::is_interrupt(payload) {
        return Some(false);
    }
    let answer = payload.get("answer").and_then(Value::as_str).unwrap_or("");
    let word = answer
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match word.as_str() {
        "show" | "s" => None,
        "y" | "yes" | "r" | "5" => Some(true),
        _ => Some(false),
    }
}

/// the choice an answer names at a gate with choices, as miha's
/// `approve_choice` reads it: a choice's id is itself, `y` is the gate's
/// default, and anything else (a hang-up and `n` too) is `cancel`; none at a
/// gate without choices, and none for an interrupt
pub(super) fn approval_choice(payload: &Value, asked: &Asked) -> Option<String> {
    if asked.choices.is_empty() || agent::is_interrupt(payload) {
        return None;
    }
    let answer = payload.get("answer").and_then(Value::as_str).unwrap_or("");
    let word = answer
        .split_once(':')
        .map_or(answer, |(head, _)| head)
        .trim()
        .to_lowercase();
    if asked.choices.iter().any(|id| *id == word) {
        return Some(word);
    }
    if word == "y" {
        return asked.default.clone();
    }
    Some(CANCEL_CHOICE.to_owned())
}

/// the choice a `decide` without a `choice` stands for at a gate with
/// choices (an older app's Approve or Deny): the gate's default, or `cancel`
fn decided_choice(asked: &Asked, approved: bool) -> Option<String> {
    if asked.choices.is_empty() {
        None
    } else if approved {
        asked.default.clone()
    } else {
        Some(CANCEL_CHOICE.to_owned())
    }
}

/// the pass an approved answer opens (`grants`): `5` the five-minute pass,
/// where the gate opens it (`asked.five_minutes`); `r` the read pass, where
/// the gate offers one
pub(super) fn approval_grant(payload: &Value, asked: &Asked) -> Option<&'static str> {
    let answer = payload.get("answer").and_then(Value::as_str).unwrap_or("");
    let word = answer.split(':').next().unwrap_or("").trim();
    match word {
        "5" if asked.five_minutes => Some(GRANT_FIVE_MINUTES),
        "r" | "R" if asked.pass_host.is_some() => Some(GRANT_READ_PASS),
        _ => None,
    }
}

/// `grants` for the five-minute pass
pub(super) const GRANT_FIVE_MINUTES: &str = "five-minutes";
/// `grants` for a Chrome read pass
pub(super) const GRANT_READ_PASS: &str = "read-pass";

/// the tool an approval's gate names, as miha names it: MICA's gate says
/// `unsandboxed run-shell: ls` (or `unsandboxed run-unsafe-script NAME
/// ARGS`, with no `: `), which is `run-shell-unsandboxed`, its arguments
/// dropped; a gate that says `{tool}-unsandboxed: …` (Chrome's) is its
/// tool; anything else is its text to the first `: `, capped
pub(super) fn tool_of(subject: &str) -> String {
    let head = subject
        .split_once(": ")
        .map_or(subject, |(tool, _)| tool)
        .trim();
    match head.strip_prefix("unsandboxed ") {
        Some(rest) => match rest.split_whitespace().next() {
            Some(tool) => cap_text(&format!("{tool}-unsandboxed")),
            None => cap_text(head),
        },
        None => cap_text(head),
    }
}

/// `ended`'s reason, from how the agent's process went
pub(super) fn end_reason(code: Option<i32>, started_by_another: bool) -> &'static str {
    match code {
        Some(0) if started_by_another => "end-agent",
        Some(0) => "closed",
        _ => "crashed",
    }
}

/// an entry's fields, the nulls left out
pub(super) fn fields(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs
        .into_iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn role_name(role: Option<Role>) -> Value {
    role.and_then(|role| serde_json::to_value(role).ok())
        .unwrap_or(Value::Null)
}

impl Hub {
    /// who an agent session's entries are by: its address, conversation and
    /// microspace (absolute); none before its conversation is known
    pub(super) fn audit_who(&self, session: &str) -> Option<Who> {
        if !self.audit.is_on() {
            return None;
        }
        let live = self.sessions.get(session)?;
        let stamp = self.stamp_of(session)?;
        let location = starting::microspace_of(live);
        let (_, dir) = self.locate(&location).ok()?;
        let address = agents::audit_address_in(
            &conversations::directory(&dir),
            &self.code_of(&location),
            &stamp,
        );
        Some(Who::new(
            Some(&address),
            Some(&stamp),
            &dir.display().to_string(),
        ))
    }

    /// the gate open in a session, if it asks (an approval or a question:
    /// the gate it resolves says which)
    pub(super) fn audit_asked(runtime: &dyn Runtime) -> Option<Asked> {
        runtime.asking()
    }

    /// a client answered an approval in a transcript (`decision`, or ⌃C)
    pub(super) fn audit_answered(
        &self,
        session: &str,
        client: ClientId,
        asked: Option<Asked>,
        gate: Option<&str>,
        payload: &Value,
    ) {
        let (Some(asked), Some("approve")) = (asked, gate) else {
            return;
        };
        let Some(approved) = approval_answer(payload) else {
            return;
        };
        let grant = approval_grant(payload, &asked);
        // at a gate with choices only `cancel` declines
        let choice = approval_choice(payload, &asked);
        let approved = choice.as_deref().map_or(approved, |id| id != CANCEL_CHOICE);
        self.audit_approval(
            session,
            &asked,
            approved,
            (self.via_transcript(client), client),
            (grant, choice.as_deref()),
        );
    }

    /// how a client's own answer came: `phone` from a remote client,
    /// `mac-transcript` from a local one
    pub(super) fn via_transcript(&self, client: ClientId) -> &'static str {
        let remote = self.clients.0.get(&client).is_some_and(|c| c.remote);
        if remote {
            "phone"
        } else {
            "mac-transcript"
        }
    }

    /// an approval answered by its ask id (`decide`)
    pub(super) fn audit_decided(
        &self,
        session: &str,
        client: ClientId,
        asked: Option<Asked>,
        decision: Decision,
        choice: Option<&str>,
    ) {
        if let Some(asked) = asked {
            let grant = match decision {
                Decision::FiveMinutes => Some(GRANT_FIVE_MINUTES),
                Decision::ReadPass => Some(GRANT_READ_PASS),
                Decision::Approve | Decision::Deny => None,
            };
            let approved = match choice {
                Some(id) => id != CANCEL_CHOICE,
                None => decision != Decision::Deny,
            };
            let choice = choice.map(str::to_owned).or_else(|| decided_choice(&asked, approved));
            self.audit_approval(
                session,
                &asked,
                approved,
                ("decide", client),
                (grant, choice.as_deref()),
            );
        }
    }

    fn audit_approval(
        &self,
        session: &str,
        asked: &Asked,
        approved: bool,
        (via, client): (&str, ClientId),
        (grant, choice): (Option<&str>, Option<&str>),
    ) {
        let Some(who) = self.audit_who(session) else {
            return;
        };
        let answered = self.answered_by(client);
        let answer = if approved { "approved" } else { "declined" };
        let subject = asked.subject.as_deref().unwrap_or_default();
        self.audit.append(
            who,
            "approval",
            fields(vec![
                ("subject", json!(tool_of(subject))),
                ("answer", json!(answer)),
                ("choice", choice.map_or(Value::Null, |id| json!(cap_text(id)))),
                ("via", json!(via)),
                ("ask", json!(asked.id)),
                (
                    "call_id",
                    asked.call_id.as_ref().map_or(Value::Null, |id| json!(id)),
                ),
                ("grants", grant.map_or(Value::Null, |grant| json!(grant))),
                (
                    "pass_host",
                    match (grant, &asked.pass_host) {
                        (Some(GRANT_READ_PASS), Some(host)) => json!(cap_text(host)),
                        _ => Value::Null,
                    },
                ),
                ("client", json!(answered.kind())),
                ("client_id", json!(answered.client)),
                ("remote", json!(answered.remote)),
            ]),
        );
    }

    /// the harness's entries are by the macrospace, with no agent
    pub(super) fn harness_who(&self) -> Who {
        Who::new(None, None, &self.settings.root.display().to_string())
    }

    /// the harness starts: `harness` `started`
    pub(super) fn audit_harness_started(&self) {
        if !self.audit.is_on() {
            return;
        }
        self.audit.append(
            self.harness_who(),
            KIND_HARNESS,
            fields(vec![
                ("event", json!("started")),
                ("version", json!(env!("CARGO_PKG_VERSION"))),
                ("pid", json!(std::process::id())),
                ("anonymous", json!(self.settings.anonymous)),
            ]),
        );
    }

    /// a run of the hub's chore `what` ended (a tmp sweep): `harness`
    /// `chore`, with `ok` and a one-line `detail` (mitp's
    /// `audit::chore_fields`); routine when `ok`, notable when not
    pub(super) fn audit_chore(&self, what: &str, ok: bool, detail: &str) {
        if !self.audit.is_on() {
            return;
        }
        let detail = macroharness_sessions::audit::chore_detail(detail);
        let fields = microprotocol::audit::chore_fields(what, ok, &detail);
        self.audit.append(self.harness_who(), KIND_HARNESS, fields);
    }

    /// a `prepare-cold` run ended: `harness` `prepare-cold`, with the counts
    pub(super) fn audit_prepare_cold(
        &self,
        compacted: u32,
        skipped: &BTreeMap<String, u32>,
        failed: u32,
        going: u32,
        not_asked: u32,
    ) {
        if !self.audit.is_on() {
            return;
        }
        self.audit.append(
            self.harness_who(),
            KIND_HARNESS,
            fields(vec![
                ("event", json!("prepare-cold")),
                ("compacted", json!(compacted)),
                ("skipped", json!(skipped)),
                ("failed", json!(failed)),
                ("going", json!(going)),
                ("not_asked", json!(not_asked)),
            ]),
        );
    }

    /// the resume queue settled: `harness` `resume-queue`, with who was
    /// resumed, held, skipped or failed
    pub(super) fn audit_resume_queue(
        &self,
        mode: &str,
        resumed: &[String],
        held: &[ResumeEntry],
        skipped: &[ResumeEntry],
        failed: &[ResumeEntry],
    ) {
        if !self.audit.is_on() {
            return;
        }
        self.audit.append(
            self.harness_who(),
            KIND_HARNESS,
            fields(vec![
                ("event", json!("resume-queue")),
                ("mode", json!(mode)),
                ("resumed", json!(resumed)),
                ("held", json!(held)),
                ("skipped", json!(skipped)),
                ("failed", json!(failed)),
            ]),
        );
    }

    /// an agent's remembered shells: `harness` `shells-dropped` (the
    /// migration found no package for them, `hub::shells_import`), naming
    /// each label and command; `agent` is its stamp
    pub(super) fn audit_shells(
        &self,
        event: &str,
        agent: &str,
        shells: &[microprotocol::resume::RememberedShell],
    ) {
        let each: Vec<(&str, &str)> = shells
            .iter()
            .map(|shell| (shell.label.as_str(), shell.command.as_str()))
            .collect();
        self.audit_shell_pairs(event, agent, &each);
    }

    /// `agent` goes in the entry's envelope (`Who::agent`): the writer
    /// reserves an `agent` field, which mitp's `shells_fields` (v8.6.0)
    /// still puts in, so it is taken out
    fn audit_shell_pairs(&self, event: &str, agent: &str, each: &[(&str, &str)]) {
        if !self.audit.is_on() || each.is_empty() {
            return;
        }
        let mut fields = microprotocol::audit::shells_fields(event, agent, each);
        fields.remove("agent");
        let who = Who::new(Some(agent), None, &self.settings.root.display().to_string());
        self.audit.append(who, KIND_HARNESS, fields);
    }

    /// a conversation was renamed, whether a session runs it or none does:
    /// its old and new directory names (its address is the new one already)
    pub(super) fn audit_renamed(&self, location: &str, stamp: &str, old: &str, new: &str) {
        if !self.audit.is_on() {
            return;
        }
        let Ok((_, dir)) = self.locate(location) else {
            return;
        };
        let address = agents::audit_address_in(
            &conversations::directory(&dir),
            &self.code_of(location),
            stamp,
        );
        let who = Who::new(Some(&address), Some(stamp), &dir.display().to_string());
        self.audit_agent(
            who,
            "renamed",
            fields(vec![("from", json!(old)), ("to", json!(new))]),
        );
    }

    fn audit_agent(&self, who: Who, event: &str, mut more: Map<String, Value>) {
        let mut entry = Map::new();
        entry.insert("event".into(), json!(event));
        entry.append(&mut more);
        self.audit.append(who, "agent", entry);
    }

    /// an agent session was spawned: its first announcement is a start, or
    /// a resume when it was spawned on a conversation
    pub(super) fn audit_spawned(&mut self, session: &str, payload: &Value) {
        if !self.audit.is_on() {
            return;
        }
        let fresh = if payload
            .get("conversation")
            .and_then(Value::as_str)
            .is_some()
        {
            Fresh::Resumed
        } else {
            Fresh::Started
        };
        self.auditing.fresh.insert(session.into(), fresh);
    }

    /// an agent session's conversation is known: its start or resume, once
    /// (a start for another is written by `audit_started_for`)
    pub(super) fn audit_announced(&mut self, session: &str) {
        if self.starting.contains_key(session) {
            self.auditing.fresh.remove(session);
            return;
        }
        let Some(fresh) = self.auditing.fresh.remove(session) else {
            return;
        };
        let Some(who) = self.audit_who(session) else {
            return;
        };
        let more = match fresh {
            Fresh::Resumed => Map::new(),
            Fresh::Started => {
                let live = &self.sessions[session];
                let summary = live.runtime.summary();
                let model = summary
                    .as_ref()
                    .and_then(|summary| summary.get("model").cloned())
                    .filter(Value::is_string)
                    .unwrap_or(Value::Null);
                let (starter, role) = live
                    .agent_fields
                    .as_ref()
                    .map(|(_, fields)| (fields.starter.clone(), fields.role.clone()))
                    .unwrap_or_default();
                fields(vec![
                    ("by", json!(starter.unwrap_or_else(|| microprotocol::agents::STARTER_FELIX.into()))),
                    ("role", role_name(role)),
                    ("model", model),
                ])
            }
        };
        let event = match fresh {
            Fresh::Started => "started",
            Fresh::Resumed => "resumed",
        };
        self.audit_agent(who, event, more);
    }

    /// an agent started for another is up: `started`, then its task as
    /// `first-message`
    pub(super) fn audit_started_for(
        &self,
        who: Who,
        starter: &str,
        role: Role,
        model: &str,
        task: &str,
    ) {
        if !self.audit.is_on() {
            return;
        }
        let model = if model.is_empty() {
            Value::Null
        } else {
            json!(model)
        };
        self.audit_agent(
            who.clone(),
            "started",
            fields(vec![
                ("by", json!(starter)),
                ("role", role_name(Some(role))),
                ("model", model),
            ]),
        );
        self.audit_agent(
            who,
            "first-message",
            fields(vec![("text", json!(cap_text(first_line(task))))]),
        );
    }

    /// a front end's restart: the new session's announcement writes nothing
    pub(super) fn audit_restarted(&mut self, old: &str, new: &str) {
        self.auditing.fresh.remove(new);
        if let Some(who) = self.audit_who(old) {
            self.audit_agent(who, "restarted", Map::new());
        }
    }

    /// an agent session is going, for `reason` (`code`: its exit, if seen);
    /// call before the session is removed
    pub(super) fn audit_ending(
        &mut self,
        session: &str,
        reason: EndReason,
        code: Option<Option<i32>>,
    ) {
        self.auditing.fresh.remove(session);
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        if live.kind != agent::KIND || live.viewing.is_some() {
            return;
        }
        let started_by_another = live
            .agent_fields
            .as_ref()
            .is_some_and(|(_, fields)| fields.starter.is_some());
        let (event, why) = match reason {
            EndReason::Stopped => ("stopped", None),
            EndReason::LastWatcherLeft | EndReason::ConversationDeleted => {
                ("ended", Some("closed"))
            }
            EndReason::Exited => (
                "ended",
                Some(end_reason(code.flatten(), started_by_another)),
            ),
            // the new agent's start is its own entry; no `restarted`
            EndReason::Switching => ("ended", Some("switching")),
            EndReason::Idle => ("ended", Some("idle")),
            _ => return,
        };
        let Some(who) = self.audit_who(session) else {
            return;
        };
        let mut more = why.map_or_else(Map::new, |why| fields(vec![("reason", json!(why))]));
        if reason == EndReason::Idle {
            let minutes = self.idle_end.minutes.remove(session);
            more.extend(fields(vec![("idle_minutes", json!(minutes))]));
        }
        self.audit_agent(who, event, more);
    }

    /// a mover's line: a `delivered` is a `mail` entry, by the harness
    pub(super) fn audit_mail(&mut self, payload: &Value) {
        if !self.audit.is_on() || payload.get("type").and_then(Value::as_str) != Some("delivered") {
            return;
        }
        let pick = |key: &str| payload.get(key).cloned().unwrap_or(Value::Null);
        let urgent = payload
            .get("urgent")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let first = self.first_from_other(payload).then_some(json!(true));
        self.audit.append(
            self.harness_who(),
            "mail",
            fields(vec![
                ("from", pick("from")),
                ("to", pick("to")),
                ("id", pick("id")),
                (
                    "subject",
                    payload
                        .get("subject")
                        .and_then(Value::as_str)
                        .map_or(Value::Null, |subject| json!(cap_text(subject))),
                ),
                ("urgent", json!(urgent)),
                ("first_from_other", first.unwrap_or(Value::Null)),
            ]),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_answers() {
        let answer = |text: &str| approval_answer(&json!({"type": "decision", "answer": text}));
        assert_eq!(answer("y"), Some(true));
        assert_eq!(answer("Yes"), Some(true));
        assert_eq!(answer("r"), Some(true));
        assert_eq!(answer("5"), Some(true));
        assert_eq!(answer("y: go on"), Some(true));
        assert_eq!(answer("n"), Some(false));
        assert_eq!(answer("no: not that"), Some(false));
        assert_eq!(answer(""), Some(false));
        assert_eq!(answer("show"), None);
        assert_eq!(answer("s"), None);
        assert_eq!(approval_answer(&json!("interrupt")), Some(false));
    }

    #[test]
    fn subjects_name_the_tool() {
        // MICA's gates
        assert_eq!(
            tool_of("unsandboxed run-shell: brew upgrade"),
            "run-shell-unsandboxed"
        );
        assert_eq!(
            tool_of("unsandboxed run-unsafe-script deploy --secret=x"),
            "run-unsafe-script-unsandboxed"
        );
        // Chrome's
        assert_eq!(
            tool_of("chrome-open-unsandboxed: https://example.com"),
            "chrome-open-unsandboxed"
        );
        assert_eq!(tool_of("install-binaries"), "install-binaries");
        // a long text with no tool in it is capped
        let long = tool_of(&"x".repeat(500));
        assert_eq!(long.chars().count(), microprotocol_util::audit::TEXT_MAX);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn end_reasons() {
        assert_eq!(end_reason(Some(0), true), "end-agent");
        assert_eq!(end_reason(Some(0), false), "closed");
        assert_eq!(end_reason(Some(1), true), "crashed");
        assert_eq!(end_reason(None, false), "crashed");
    }
}
