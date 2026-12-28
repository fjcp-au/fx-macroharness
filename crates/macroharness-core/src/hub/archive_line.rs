//! `archive-conversation` from an agent's MICA (item 232635, the
//! `agent-archive` tool): it asks to archive an agent of its own
//! microspace, and is answered by one `tool-answer`. The harness decides:
//! the line names no path, only an agent.
//!
//! - **Named exactly:** by name, stamp or `CODE/NAME`; never by a prefix
//! - **Checked in order:** another microspace, no match or more than one,
//!   starred, the mail recipient, about to resume (`hub::resuming`),
//!   working or running with no stop (`stopped`), then `archive_refusal`'s
//!   own (held elsewhere, a copy, being deleted, moved, renamed or
//!   archived)
//! - **A stopped agent with a session:** marked being archived, brought
//!   down as a Stop does (its stop mark kept), then archived once its
//!   session has ended (`archive_after_session`); a failed archive sets the
//!   stop mark again, by the caller
//! - **Mail:** the agent's own kept mail is moved to the microbox's
//!   `archive/` first, as the timer does (`hub::auto_archive`); the mail it
//!   never handled stays, and is routed on to the mail recipient
//! - **`by`:** the caller's `CODE/STAMP`, taken from its session
//! - **The answer:** `detail` says what went where; `result` is the
//!   `conversation-archived` reply

use std::path::PathBuf;

use microharness_convos::{names, Entry};
use microprotocol::agents::StopState;
use serde_json::{json, Value};

use super::archive::{ArchiveReply, LineReply};
use super::*;
use macroharness_spaces::agents;

/// the line's name in its answer
pub(super) const LINE: &str = "archive-conversation";

impl Hub {
    /// the line, checked: the archive then runs (a stopped agent's session
    /// first ends), and its answer comes when it is over; or why not
    pub(super) fn archive_line(
        &mut self,
        session: &str,
        home: &(String, String),
        by: &str,
        req: &str,
        agent: &str,
    ) -> Result<(), String> {
        let (location, asked) = self.named_location(agent, Some(home))?;
        if location != home.0 {
            return Err("only an agent of your own microspace".into());
        }
        let (location, dir) = self.locate(&location)?;
        let convos = self.convos(&location, &dir);
        let entry = exact_agent(&convos, asked)?;
        let code = self.code_of(&location);
        let address = agents::address_in(&convos, &code, &entry.stamp)
            .unwrap_or_else(|| format!("{code}/{}", entry.short));
        if entry.starred {
            return Err(format!("{address} is starred: the human keeps it"));
        }
        if self.mail_recipient_is(&location, &entry) {
            return Err(format!(
                "{address} is the mail recipient: name another recipient first with mail-recipient"
            ));
        }
        if self.resume_holds(&location, &entry.stamp) {
            return Err(format!("{address} is about to resume"));
        }
        let running = self.session_on(&location, &entry.stamp);
        if let Some(target) = &running {
            let stopped = self
                .stop_at(&location, &entry.stamp)
                .is_some_and(|stop| stop.state == StopState::Stopped);
            let going = self.sessions.get(target).is_some_and(|live| live.down.is_some());
            if target == session || !stopped || going {
                return Err(format!(
                    "{address} is running: stop it first with stop-agent-after-turn"
                ));
            }
        }
        let stamp = self.archive_refusal_with(&location, &convos, &entry.id, running.is_some())?;
        let line = LineReply {
            session: session.to_owned(),
            req: req.to_owned(),
            address,
            by: by.to_owned(),
            ended: running.is_some(),
            kept: 0,
            waiting: 0,
            to: None,
        };
        let reply = ArchiveReply::line(location, entry.id, stamp, line);
        match running {
            None => self.archive_line_go(dir, reply),
            Some(target) => {
                // no start takes the agent while it comes down
                self.archiving.insert(reply.mark());
                self.archive_after.insert(target.clone(), (dir, reply));
                self.agent_down_for_archive(target);
            }
        }
        Ok(())
    }

    /// the agent has no session: its own kept mail is moved first, then
    /// MICA archives it
    pub(super) fn archive_line_go(&mut self, dir: PathBuf, mut reply: ArchiveReply) {
        let kept = self.kept_mail(&reply.location, &reply.id, &reply.stamp);
        let ids: Vec<String> = kept
            .into_iter()
            .filter(|(_, own)| *own)
            .map(|(id, _)| id)
            .collect();
        let waiting = self.mail_count_for(&reply.location, &reply.stamp).saturating_sub(ids.len());
        let to = self.mail_recipient_address(&reply.location);
        let mut by = String::new();
        if let Some(line) = reply.line.as_mut() {
            line.kept = ids.len();
            line.waiting = waiting;
            line.to = to;
            by.clone_from(&line.by);
        }
        if ids.is_empty() {
            self.archive_run(dir, reply, &by);
        } else {
            self.kept_mail_archive(dir, reply, ids);
        }
    }

    /// a session has ended: the archive that waited for it runs if it was
    /// stopped and its MICA exited, else it is dropped and answered
    pub(super) fn archive_after_session(&mut self, session: &str, reason: EndReason, exited: bool) {
        let Some((dir, reply)) = self.archive_after.remove(session) else {
            return;
        };
        if reason == EndReason::Stopped && exited {
            return self.archive_line_go(dir, reply);
        }
        self.archiving.remove(&reply.mark());
        if let Some(line) = reply.line {
            let message = "its session ended another way, so it was not archived".to_owned();
            self.archive_line_done(line, &reply.location, &reply.stamp, Err(message), Value::Null);
        }
    }

    /// the archive is over (`verdict`: where it went, or why not): the
    /// caller is answered; a failure after the session ended leaves the
    /// agent stopped
    pub(super) fn archive_line_done(
        &mut self,
        line: LineReply,
        location: &str,
        stamp: &str,
        verdict: Result<String, String>,
        value: Value,
    ) {
        let answer = match verdict {
            Ok(archived) => {
                let mut detail = format!("archived {} to {archived}", line.address);
                if line.kept > 0 {
                    detail.push_str(&format!(
                        "; {} archived with it",
                        plural(line.kept, "kept mail")
                    ));
                }
                if line.waiting > 0 {
                    let to = line.to.as_deref().unwrap_or("the mail recipient");
                    detail.push_str(&format!(
                        "; {} go to {to}",
                        plural(line.waiting, "waiting mail")
                    ));
                }
                Ok((detail, value))
            }
            Err(message) => {
                let left = if line.ended {
                    self.stop_restored(location, stamp, &line.by);
                    ", and the agent is left stopped"
                } else {
                    ""
                };
                Err(format!("the archive of {} failed{left}: {message}", line.address))
            }
        };
        if let Some(who) = self.audit_who(&line.session) {
            let outcome = match &answer {
                Ok(_) => json!("archived"),
                Err(message) => json!(message),
            };
            self.audit.append(
                who,
                microprotocol_util::audit::KIND_HARNESS,
                super::auditing::fields(vec![
                    ("event", json!("archive-conversation")),
                    ("by", json!(line.by)),
                    ("target", json!(line.address)),
                    ("outcome", outcome),
                    ("via", json!("agent")),
                ]),
            );
        }
        tracing::info!(
            "{LINE} of {} by {}: {}",
            line.address,
            line.by,
            answer.as_ref().map_or_else(|detail| detail.as_str(), |(detail, _)| detail.as_str())
        );
        self.answer(&line.session, &line.req, LINE, answer);
    }

    /// the mail recipient the microspace's inbox names is this agent
    fn mail_recipient_is(&self, location: &str, entry: &Entry) -> bool {
        self.mail
            .inboxes
            .iter()
            .filter(|inbox| self.location_of(&inbox.path).as_deref() == Some(location))
            .filter_map(|inbox| inbox.recipient.as_deref())
            .any(|recipient| self.is_recipient(location, recipient, &entry.id))
    }

    /// the mail recipient's address, when the microspace names one
    fn mail_recipient_address(&self, location: &str) -> Option<String> {
        let recipient = self
            .mail
            .inboxes
            .iter()
            .filter(|inbox| self.location_of(&inbox.path).as_deref() == Some(location))
            .find_map(|inbox| inbox.recipient.clone())?;
        let (_, dir) = self.locate(location).ok()?;
        let convos = self.convos(location, &dir);
        let code = self.code_of(location);
        let stamp = macroharness_spaces::conversations::stamp_in(&convos, &recipient);
        Some(agents::address_in(&convos, &code, &stamp).unwrap_or(recipient))
    }

    /// the messages routed to the agent of `stamp`, kept or not
    pub(super) fn mail_count_for(&self, location: &str, stamp: &str) -> usize {
        self.mail
            .messages
            .iter()
            .filter(|(key, _)| {
                key.microspace == location && self.mail.stamp_of(key).as_deref() == Some(stamp)
            })
            .map(|(_, ids)| ids.len())
            .sum()
    }
}

/// the one agent that `asked` names exactly: its id (directory name), its
/// stamp, or its name as typed or its slug; a copy only by its id
fn exact_agent(convos: &std::path::Path, asked: &str) -> Result<Entry, String> {
    if asked.is_empty() {
        return Err("name the agent to archive".into());
    }
    let slug = names::slug(asked);
    let listed = conversations::list_in(convos);
    let mut found: Vec<Entry> = listed
        .into_iter()
        .filter(|entry| {
            entry.id == asked
                || (!entry.copy
                    && (entry.stamp == asked
                        || (!slug.is_empty()
                            && (entry.slug.as_deref() == Some(slug.as_str())
                                || entry
                                    .name
                                    .as_deref()
                                    .is_some_and(|typed| names::slug(typed) == slug)))))
        })
        .collect();
    found.dedup_by(|a, b| a.id == b.id);
    match found.len() {
        0 => Err(format!("not found: no agent {asked} here")),
        1 => Ok(found.remove(0)),
        _ => Err("ambiguous: name it by its stamp".into()),
    }
}

/// `1 kept mail`, `2 kept mails`
fn plural(count: usize, what: &str) -> String {
    format!("{count} {what}{}", if count == 1 { "" } else { "s" })
}
