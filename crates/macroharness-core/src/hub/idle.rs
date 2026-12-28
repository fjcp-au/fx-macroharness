//! The hub's side of the on-idle queue (`macroharness_prompts::idle`): a watcher's `queue`
//! and `unqueue`, and an agent session at its `prompt` gate getting its next
//! entry (a watcher's plain lines together, as one), as if a watcher had
//! typed it.

use microprotocol::agents::AgentState;
use serde_json::{json, Map, Value};

use super::{no_session, not_attached, pacing, Handled, Hub};
use macroharness_prompts::idle::{Entry, Source, HARNESS_CLIENT};
use macroharness_sessions::agent;
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::{Outbound, SessionId};

/// why a due mail nudge waits while the agent is busy or starting
const NOT_AT_PROMPT: &str = "it is not at its prompt";

impl Hub {
    /// a watcher's line for the agent's next `prompt`: queued (with
    /// `append`, added to the last watcher entry if it can be), replied to
    /// with its entry's id, and submitted at once if the `prompt` is open
    /// already
    pub(super) fn queue(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        text: &str,
        append: bool,
        mut rest: Map<String, Value>,
    ) -> Handled {
        // never a sent command's: the harness alone sets `origin` and `by`
        agent::drop_harness_fields(&mut rest);
        // a `$` line for `!` is a local client's alone, queued as typed
        let line = json!({"type":"line","text":text,"shell":rest.get("shell")});
        if let Some(what) = super::shells::host_shell(Some("line"), &line) {
            self.local_only(client, &req, what)?;
        }
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err(no_session(req, &session));
        };
        if !live.watchers.contains(&client) {
            return Err(not_attached(req, &session));
        }
        // The human's `/red-alert` line is the hub's, busy agent or idle, and queues for none
        // (090533)
        if live.kind == agent::KIND && live.viewing.is_none() && self.red_alert_take(client, text) {
            return Ok(());
        }
        let live = self.sessions.get_mut(&session).expect("just found");
        // a file's view runs no agent, so has no queue
        if live.kind != agent::KIND || live.viewing.is_some() {
            let message = format!("a {} session has no queue", live.kind);
            return Err(Outbound::error(req, Some(&session), message));
        }
        if let Some(down) = &live.down {
            return Err(Outbound::error(req, Some(&session), down.refusal()));
        }
        // an agent the human types to waits for no slot but the last
        live.typed_at = Some((self.pacing.clock)());
        let id = if append {
            live.queue.append(Some(client), text, rest)
        } else {
            live.queue
                .push_line(Source::Watcher, Some(client), text, rest)
        };
        self.clients.send(
            client,
            Outbound::Queued {
                req,
                session: session.clone(),
                id,
            },
        );
        // a line typed to an agent stopped after its turn carries it on
        self.stop_typed(&session, client, "The human queued a line to it");
        self.submit_if_idle(&session);
        self.refresh(&session);
        Ok(())
    }

    /// a watcher takes back a watcher's queued line (mail's is mail's own)
    pub(super) fn unqueue(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        id: String,
    ) -> Handled {
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err(no_session(req, &session));
        };
        if !live.watchers.contains(&client) {
            return Err(not_attached(req, &session));
        }
        if let Err(message) = live.queue.unqueue(&id) {
            return Err(Outbound::error(req, Some(&session), message));
        }
        self.clients.send(
            client,
            Outbound::Unqueued {
                req,
                session: session.clone(),
                id,
            },
        );
        self.refresh(&session);
        Ok(())
    }

    /// one info line when the session has a due mail nudge queued that
    /// `submit_if_idle` leaves unsent, and why (145316): again only when the
    /// reason changes, and not for "not at its prompt" while a turn runs (a
    /// debug line then); the reason is forgotten when the nudge goes or the
    /// mail is gone (`hub::mail`)
    fn unsent(&mut self, session: &str, reason: &str) {
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        if !live.queue.has(Source::Mail) || live.mail_unsent.as_deref() == Some(reason) {
            return;
        }
        live.mail_unsent = Some(reason.to_owned());
        let working = super::resuming::state_of(live) == Some(AgentState::Working);
        let who = self
            .mail_address(session)
            .unwrap_or_else(|| session.to_owned());
        let line = format!("the mail nudge for {who} is due but not sent: {reason}");
        if working && reason == NOT_AT_PROMPT {
            tracing::debug!("{line}");
        } else {
            tracing::info!("{line}");
        }
    }

    /// the session's next queued entry, if it is at its `prompt` gate now;
    /// a watcher's goes as that watcher's, if it still watches (so a `$`
    /// line's `shell` gate goes back to it), else as the harness's
    pub(super) fn submit_if_idle(&mut self, session: &str) {
        // its package moved to another microspace: it comes down first
        // (`hub::moving`)
        if self.move_if_idle(session) {
            self.unsent(session, "a move is pending");
            return;
        }
        // a command another agent sent it goes first, one a prompt: past a
        // stop, and the limit's and the pacer's holds (`hub::command`)
        if self.command_deliver(session) {
            return;
        }
        // an agent stopped after its turn is sent nothing else, the
        // emergency switch neither, till it carries on (`hub::stopping`)
        if self.stop_holds(session) {
            self.unsent(session, "stopped after its turn");
            return;
        }
        // mail archived since the nudge was queued (the agent's own end-of-turn
        // check) is no longer there to nudge for: withdrawn before the pacer's
        // and the limit's gates, so it takes no grant or probe (053319)
        if self.sessions.get(session).is_some_and(|live| live.queue.has(Source::Mail))
            && self.mail.drop_gone(session)
        {
            self.queue_mail(session);
        }
        // held by the pacer before this try: a grant if it goes now (105113)
        let pacer_held = self.pacing.holds(session);
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        if live.viewing.is_some() {
            self.unsent(session, "viewing a file");
            return;
        }
        // a switch to the emergency provider, or back, goes first: past the
        // limit's and the pacer's holds, which it is there to lift
        if self.emergency_deliver(session) {
            return;
        }
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        // a limited agent is sent none of the harness's lines (a task, a
        // carry-on) but a mail nudge, as a probe (`limit_probe`, which asks
        // the pacer itself): the rest wait for the lift; the human's go, as the
        // try after a top-up
        let limited = is_limited(live.runtime.summary().as_ref());
        // the harness's line waits for a slot of the pacer's (`hub::pacing`)
        if live.down.is_none()
            && !limited
            && at_prompt(live.runtime.summary())
            && pacing::wants(live)
            && !self.pace_admit(session)
        {
            self.unsent(session, "held by the pacer");
            return;
        }
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        // an agent started by another gets its task first, at its first prompt
        if live.down.is_none()
            && !limited
            && live.held_task.is_some()
            && at_prompt(live.runtime.summary())
        {
            let task = live.held_task.take().expect("just checked");
            let line = json!({
                "type": "line",
                "text": task,
                "origin": microprotocol::ui_events::ORIGIN_AGENT,
            });
            match live.runtime.input(HARNESS_CLIENT, &line) {
                Ok(forward) => {
                    live.watcher_line = false;
                    self.forward(session, forward);
                }
                Err(message) => {
                    tracing::warn!("task to {session}: {message}");
                    live.held_task = Some(task);
                }
            }
            self.unsent(session, "its task goes first");
            return;
        }
        // an agent resumed after a relaunch, or restarted mid-turn, gets the
        // neutral "carry on" line, as the harness's line, never the human's; after
        // the lines the human queued for it, which go first
        if live.down.is_none()
            && !limited
            && live.held_note.is_some()
            && !live.queue.has(Source::Watcher)
            && at_prompt(live.runtime.summary())
        {
            let note = live.held_note.take().expect("just checked");
            let line = json!({
                "type": "line",
                "text": note,
                "origin": microprotocol::ui_events::ORIGIN_HARNESS,
            });
            match live.runtime.input(HARNESS_CLIENT, &line) {
                Ok(forward) => {
                    live.watcher_line = false;
                    self.forward(session, forward);
                }
                Err(message) => {
                    tracing::warn!("resume line to {session}: {message}");
                    live.held_note = Some(note);
                }
            }
            self.unsent(session, "its carry-on line goes first");
            return;
        }
        if live.down.is_some() || live.queue.is_empty() || !at_prompt(live.runtime.summary()) {
            let reason = if live.down.is_some() {
                "it is going down"
            } else {
                NOT_AT_PROMPT
            };
            self.unsent(session, reason);
            return;
        }
        // a watcher's lines are always ahead of mail's; a limited agent's
        // mail goes only as a probe, and a schedule's run waits for the lift
        let probe = limited && !live.queue.has(Source::Watcher);
        if probe && (!live.queue.has(Source::Mail) || !self.limit_probe(session)) {
            self.unsent(session, "it is limited");
            return;
        }
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        let mut entry = if probe {
            live.queue.pop_first(Source::Mail).expect("just checked")
        } else {
            live.queue.pop_joined().expect("not empty")
        };
        // a nudge to a MICA that reads its mail itself carries the ids that
        // fit (`Mail::carry`), not all that waits
        let carried = match entry.source {
            Source::Mail => self.mail.carry(session),
            Source::Schedule | Source::Watcher => Vec::new(),
        };
        if !carried.is_empty() {
            entry.rest.insert(MAIL_IDS.into(), json!(carried));
        }
        let queuer = entry.client;
        let reminder = entry.schedule.clone().or_else(|| entry.call.clone());
        let (submitter, source, line) = entry_line(entry, &live.watchers);
        self.choose_queued(session, queuer, &line);
        let live = self.sessions.get_mut(session).expect("just found");
        match live.runtime.input(submitter, &line) {
            Ok(forward) => {
                live.watcher_line = source == Source::Watcher;
                self.forward(session, forward);
            }
            Err(message) => {
                tracing::warn!("queued line to {session}: {message}");
                return;
            }
        }
        // what woke the agent: one info line a turn (105113); a watcher's
        // line is no wake of its own
        if let Some(cause) = wake_cause(source, pacer_held) {
            let who = self
                .mail_address(session)
                .unwrap_or_else(|| session.to_owned());
            tracing::info!("{}", wake_cause_line(&who, cause, reminder.as_deref()));
        }
        match source {
            Source::Mail => self.mail_prompted(session, &carried),
            // a reminder's run: its agent's file moves it on (`reminders ran`); till then it
            // counts as lost only a while after it went
            Source::Schedule => {
                if let Some(reminder) = line.get("reminder").and_then(Value::as_str) {
                    self.schedules_sent(session, reminder);
                }
            }
            Source::Watcher => {}
        }
    }
}

/// a queued entry as the `line` MICA is sent, and who submits it: its
/// watcher, if it still watches (so a `$` line's `shell` gate goes back to
/// it), else the harness
pub(super) fn entry_line(
    entry: Entry,
    watchers: &std::collections::BTreeSet<ClientId>,
) -> (ClientId, Source, Value) {
    let submitter = entry
        .client
        .filter(|client| watchers.contains(client))
        .unwrap_or(HARNESS_CLIENT);
    let mut line = entry.rest;
    if entry.source == Source::Watcher {
        agent::drop_harness_fields(&mut line);
    }
    line.insert("type".into(), json!("line"));
    line.insert("text".into(), json!(entry.text));
    // the harness's own nudge, or a schedule's run: MICA records it as not
    // typed
    let origin = match entry.source {
        Source::Mail => Some(microprotocol::ui_events::ORIGIN_MAIL),
        Source::Schedule => Some(microprotocol::ui_events::ORIGIN_SCHEDULE),
        Source::Watcher => None,
    };
    if let Some(origin) = origin {
        line.insert("origin".into(), json!(origin));
    }
    (submitter, entry.source, Value::Object(line))
}

/// a mail nudge's field: the ids of the messages it carries
const MAIL_IDS: &str = "mail_ids";

/// the summary says a usage limit stopped the agent, at its prompt
pub(super) fn is_limited(summary: Option<&Value>) -> bool {
    summary.is_some_and(|summary| summary.get("state") == Some(&json!("limited")))
}

/// the summary's open, unanswered gate is the `prompt` (MICA idle or away)
pub(super) fn at_prompt(summary: Option<Value>) -> bool {
    summary.is_some_and(|summary| summary.get("gate") == Some(&json!("prompt")))
}

/// the log's `wake_cause` line; a `reminder` cause names the reminder (000327)
pub(super) fn wake_cause_line(who: &str, cause: &str, reminder: Option<&str>) -> String {
    match (reminder, cause) {
        (Some(id), "reminder") => format!("wake_cause {who}: reminder {id}"),
        _ => format!("wake_cause {who}: {cause}"),
    }
}

/// what woke the agent, for the log's `wake_cause` line (105113): `grant` when the pacer had held
/// the line and now lets it go (whatever the source), else `mail` (a limit probe too) or
/// `reminder`; a watcher's line is no wake of its own
pub(super) fn wake_cause(source: Source, pacer_held: bool) -> Option<&'static str> {
    match source {
        Source::Watcher => None,
        _ if pacer_held => Some("grant"),
        Source::Mail => Some("mail"),
        Source::Schedule => Some("reminder"),
    }
}
