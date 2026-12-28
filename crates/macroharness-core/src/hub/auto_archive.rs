//! The automatic archive (the suite's design repo's
//! `docs/2026-12-02-archive-done-agents-design.md`): a timer archives the
//! agents that ended (`end-agent`) an hour ago, and a daily sweep deletes
//! the ones archived long ago; MICA does both (`convo_archive`).
//!
//! - **The idle end** (`hub::idle_end`) is the look's first step
//! - **The timer:** every `archive_every` (10 minutes), over every
//!   microspace listed, it queues each agent `auto_archive::due` picks;
//!   off with `auto-archive = false`
//! - **One at a time:** each queued agent is checked again as its turn
//!   comes, and archived with `by` `auto` once the one before is over; a
//!   look while the queue runs adds nothing (the next look does)
//! - **Skipped:** an agent no longer due, with a stop mark, with mail
//!   waiting, or one `archive_refusal` refuses (a session runs it, its
//!   file is open, or it is being deleted, renamed or archived)
//! - **Mail waiting** is mail routed to its stamp that it never handled,
//!   or kept mail addressed to another agent
//! - **Kept mail** (read, left in the inbox, and addressed to the agent or
//!   to none) is moved to the microbox's `archive/` first
//!   (`fx-macromail archive --force`, a message at a time), with a
//!   `harness` `chore` audit entry, `what` `kept-mail`, naming the ids; so
//!   it is never routed on to the mail recipient. If any move fails, the
//!   agent waits for the next look
//! - **Known limit:** the kept marks are in memory only, so after the
//!   harness restarts, kept mail counts as waiting again, and the agent
//!   stays until it is handled
//! - **A refusal is quiet when the agent just started** (`locked`): its
//!   `ended` mark is gone by the next look; any other is logged
//! - **Clients aren't told:** the list shows the archive at its next
//!   listing (`microspaces-changed` follows when the mail recipient was
//!   cleared)
//! - **The sweep:** at the start and every `archive_sweep_every` (a day),
//!   `--sweep-archive DAYS` in every microspace, one sweep at a time;
//!   `archive-keep-days = 0` never sweeps; what it deleted, and what it
//!   could not, is logged

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use super::archive::{ArchiveReply, BY_AUTO};
use super::*;
use macroharness_prompts::mail::{Known, MailArchived};
use macroharness_spaces::auto_archive as due;
use macroharness_spaces::convo_archive::{Archived, Refused, Swept};

/// an agent the last look found due: `(location, dir, entry)`
type Due = (String, PathBuf, microharness_convos::Entry);

/// the timer's and the sweep's state
#[derive(Debug, Default)]
pub(super) struct AutoArchive {
    /// the next look for agents to archive
    at: Option<Instant>,
    /// the next sweep
    sweep_at: Option<Instant>,
    /// a sweep is running
    sweeping: bool,
    /// the agents the last look found due, not yet archived
    queue: VecDeque<Due>,
    /// one of them is being archived (its kept mail moved, or MICA's
    /// command running)
    busy: bool,
}

impl AutoArchive {
    /// the next time either is due
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.at.into_iter().chain(self.sweep_at).min()
    }
}

impl Hub {
    /// at the start: the first look a period from now, and a sweep now
    pub(super) fn auto_archive_start(&mut self, now: Instant) {
        self.auto_archive.at = self.archive_next(now);
        self.archive_sweep(now);
    }

    /// on each tick: whichever is due
    pub(super) fn auto_archive_due(&mut self, now: Instant) {
        if self.auto_archive.at.is_some_and(|at| now >= at) {
            self.archive_look(now);
        }
        if self.auto_archive.sweep_at.is_some_and(|at| now >= at) {
            self.archive_sweep(now);
        }
    }

    /// the next look: none when the timer is off
    fn archive_next(&self, now: Instant) -> Option<Instant> {
        let every = self.settings.archive_every;
        (self.settings.auto_archive && !every.is_zero()).then(|| now + every)
    }

    /// queue every agent that is due, in every microspace, and start the
    /// first; nothing while the last look's queue runs
    fn archive_look(&mut self, now: Instant) {
        self.auto_archive.at = self.archive_next(now);
        if !self.settings.auto_archive {
            return;
        }
        // the first step: idle agents end (a running archive queue doesn't skip it)
        self.idle_end_look();
        if self.auto_archive.busy || !self.auto_archive.queue.is_empty() {
            return;
        }
        for (location, dir) in self.archive_dirs() {
            let listed = conversations::list_in(&self.convos(&location, &dir));
            for entry in due::due(listed, epoch_now(), self.settings.archive_after) {
                self.auto_archive
                    .queue
                    .push_back((location.clone(), dir.clone(), entry));
            }
        }
        self.auto_archive_next();
    }

    /// the one before is over: archive the next queued agent that passes
    /// the checks again (things change while the one before runs)
    pub(super) fn auto_archive_next(&mut self) {
        self.auto_archive.busy = false;
        while let Some((location, dir, entry)) = self.auto_archive.queue.pop_front() {
            if due::due(vec![entry.clone()], epoch_now(), self.settings.archive_after).is_empty() {
                continue;
            }
            let convos = self.convos(&location, &dir);
            let Ok(stamp) = self.archive_refusal(&location, &convos, &entry.id) else {
                continue;
            };
            if self.stop_at(&location, &stamp).is_some()
                || self.mail_waits_for(&location, &stamp)
                // an agent with reminders is waiting for them
                || self.reminders_pending(&location, &stamp)
            {
                continue;
            }
            let kept = self.kept_mail(&location, &entry.id, &stamp);
            if kept.iter().any(|(_, own)| !own) {
                continue;
            }
            let ids: Vec<String> = kept.into_iter().map(|(id, _)| id).collect();
            let reply = ArchiveReply::auto(location, entry.id, stamp);
            self.auto_archive.busy = true;
            if ids.is_empty() {
                self.archive_run(dir, reply, BY_AUTO);
            } else {
                self.kept_mail_archive(dir, reply, ids);
            }
            return;
        }
    }

    /// every microspace (with a `.microspace/`: MICA archives only there),
    /// as `(location, dir)`
    fn archive_dirs(&self) -> Vec<(String, PathBuf)> {
        self.microspaces()
            .into_iter()
            .filter_map(|item| self.locate(&item.location).ok())
            .filter(|(_, dir)| walked::is_dir(&dir.join(".microspace")))
            .collect()
    }

    /// whether mail it hasn't handled waits for the agent of `stamp`
    pub(super) fn mail_waits_for(&self, location: &str, stamp: &str) -> bool {
        self.mail.messages.iter().any(|(key, ids)| {
            key.microspace == location
                && self.mail.stamp_of(key).as_deref() == Some(stamp)
                && ids
                    .iter()
                    .any(|id| !self.mail.kept.get(key).is_some_and(|kept| kept.contains(id)))
        })
    }

    /// the mail routed to the agent `id` (of `stamp`) that it read and
    /// kept, each with whether it is the agent's own: its `to-conversation`
    /// names the agent, or none does (another agent's is never moved)
    pub(super) fn kept_mail(&self, location: &str, id: &str, stamp: &str) -> Vec<(String, bool)> {
        let agent = Known {
            id: id.to_owned(),
            stamp: stamp.to_owned(),
        };
        let to_of = |message: &str| {
            self.mail
                .inboxes
                .iter()
                .filter(|inbox| self.location_of(&inbox.path).as_deref() == Some(location))
                .flat_map(|inbox| &inbox.messages)
                .find(|waiting| waiting.id == message)
                .and_then(|waiting| waiting.to.clone())
        };
        self.mail
            .messages
            .iter()
            .filter(|(key, _)| {
                key.microspace == location && self.mail.stamp_of(key).as_deref() == Some(stamp)
            })
            .flat_map(|(key, ids)| {
                ids.iter()
                    .filter(move |message| self.mail.kept.get(key).is_some_and(|kept| kept.contains(*message)))
            })
            .map(|message| {
                let own = to_of(message).is_none_or(|to| agent.answers(&to));
                (message.clone(), own)
            })
            .collect()
    }

    /// move the agent's kept mail to its microbox's `archive/`, off the
    /// hub's thread; it is marked being archived meanwhile, so no start
    /// takes it
    pub(super) fn kept_mail_archive(&mut self, dir: PathBuf, reply: ArchiveReply, ids: Vec<String>) {
        self.archiving.insert(reply.mark());
        let tx = self.tx.clone();
        let microbox = dir.clone();
        self.recipients.archive_mail(
            &microbox,
            ids,
            Box::new(move |moved| {
                let _ = tx.send(HubMsg::KeptMailArchived { dir, reply, moved });
            }),
        );
    }

    /// the kept mail's move is over: audited and logged; MICA's archive
    /// follows if every message moved and no new mail came for the agent
    /// meanwhile, else the agent waits for the next look and the next
    /// queued one goes
    pub(super) fn kept_mail_archived(&mut self, dir: PathBuf, reply: ArchiveReply, moved: MailArchived) {
        self.archiving.remove(&reply.mark());
        let done: Vec<&str> = moved
            .iter()
            .filter(|(_, result)| result.is_ok())
            .map(|(id, _)| id.as_str())
            .collect();
        let failed: Vec<String> = moved
            .iter()
            .filter_map(|(id, result)| {
                result.as_ref().err().map(|why| format!("can't archive {id}: {why}"))
            })
            .collect();
        let ok = failed.is_empty();
        let parts: Vec<String> = (!done.is_empty())
            .then(|| format!("archived {}", done.join(", ")))
            .into_iter()
            .chain(failed)
            .collect();
        let detail = format!("{}: {}: kept mail: {}", reply.location, reply.id, parts.join("; "));
        self.audit_chore("kept-mail", ok, &detail);
        (self.sweeping.log)(&format!("auto archive: {detail}"));
        // an agent's line: the archive follows whatever mail came meanwhile
        // (it is routed on), and a failed move is its answer
        if reply.line.is_some() {
            if ok {
                let by = reply.line.as_ref().map(|line| line.by.clone()).unwrap_or_default();
                self.archive_run(dir, reply, &by);
            } else if let Some(line) = reply.line {
                let message = format!("its kept mail wasn't archived: {}", parts.join("; "));
                self.archive_line_done(line, &reply.location, &reply.stamp, Err(message), Value::Null);
            }
            return;
        }
        if ok && self.mail_waits_for(&reply.location, &reply.stamp) {
            let detail = format!("{}: {}: mail came during the move, kept", reply.location, reply.id);
            (self.sweeping.log)(&format!("auto archive: {detail}"));
            self.auto_archive_next();
        } else if ok {
            self.archive_run(dir, reply, BY_AUTO);
        } else {
            self.auto_archive_next();
        }
    }

    /// sweep now, and set the next time; none when the days are 0, and
    /// none while one runs
    fn archive_sweep(&mut self, now: Instant) {
        self.auto_archive.sweep_at = None;
        let days = self.settings.archive_keep_days;
        if days == 0 {
            return;
        }
        let every = self.settings.archive_sweep_every;
        if !every.is_zero() {
            self.auto_archive.sweep_at = Some(now + every);
        }
        if self.auto_archive.sweeping {
            return;
        }
        let dirs: Vec<PathBuf> = self.archive_dirs().into_iter().map(|(_, dir)| dir).collect();
        if dirs.is_empty() {
            return;
        }
        self.auto_archive.sweeping = true;
        let tx = self.tx.clone();
        self.archiver.sweep(
            dirs,
            days,
            Box::new(move |swept| {
                let _ = tx.send(HubMsg::ArchiveSwept { swept });
            }),
        );
    }

    /// the sweep is over: what it did is logged
    pub(super) fn archive_swept(&mut self, swept: Vec<(PathBuf, Result<Swept, Refused>)>) {
        self.auto_archive.sweeping = false;
        let log = self.sweeping.log.clone();
        for (dir, result) in swept {
            let dir = dir.display();
            match result {
                Ok(swept) => {
                    for agent in swept.deleted {
                        log(&format!("archive sweep: {dir}: deleted {agent}"));
                    }
                    for (agent, message) in swept.failed {
                        log(&format!("archive sweep: {dir}: can't delete {agent}: {message}"));
                    }
                }
                Err(refused) => log(&format!("archive sweep: {dir}: {}", refused.message)),
            }
        }
    }

    /// the timer's archive is over: logged, unless the agent just started
    pub(super) fn auto_archived(&self, location: &str, id: &str, result: &Result<Archived, Refused>) {
        let line = match result {
            Ok(done) => format!("auto archive: {location}: {id} archived to {}", done.archived),
            Err(refused) if refused.locked() => return,
            Err(refused) => format!("auto archive: {location}: {}", refused.message),
        };
        (self.sweeping.log)(&line);
    }
}

/// now, in UTC epoch seconds
pub(super) fn epoch_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX))
}
