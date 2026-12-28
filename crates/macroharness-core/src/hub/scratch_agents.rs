//! Scratch agents never typed in (the suite's design repo's
//! `docs/2026-12-02-one-scratch-place-design.md`): archived by MICA's own
//! `--archive-agent` (`convo_archive`, `by` `auto`), as an empty note is
//! deleted; which ones, `scratch::never_typed` and `scratch::stale` say.
//!
//! - **As a session ends:** a folder agent's session in the one scratch
//!   microspace is followed; once its instance has exited (its last
//!   `meta.json` write in), the agent is archived if no human ever typed in
//!   it, at once, with no grace
//! - **Not on** a restart, the harness's own stop, or a deleted
//!   conversation: the start's sweep has the first two
//! - **At the start:** every such agent quiet for a day (`NOTE_GRACE`)
//! - **Never** one a session holds, here or in another harness
//!   (`archive_refusal`, and MICA takes its lock), or one being deleted,
//!   renamed or archived already
//! - **One at a time,** each checked again as its turn comes; the outcome
//!   is logged, quietly when the agent was started meanwhile (`locked`)

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::archive::{ArchiveReply, BY_AUTO};
use super::*;
use macroharness_spaces::convo_archive::{Archived, Refused};
use macroharness_spaces::scratch;
use macroharness_wire::walked;

/// an agent to archive: `(location, dir, stamp)`
type Queued = (String, PathBuf, String);

/// the agents followed and queued
#[derive(Debug, Default)]
pub(super) struct ScratchAgents {
    /// the ending sessions' agents, by the instance's key
    closing: BTreeMap<String, Queued>,
    /// the agents to archive, in turn
    queue: VecDeque<Queued>,
    /// one of them is being archived
    busy: bool,
}

/// a path as the no-follow walk reaches it, else as given
fn real(path: &Path) -> PathBuf {
    walked::real(path).unwrap_or_else(|_| path.to_path_buf())
}

impl Hub {
    /// the one scratch microspace, as `(location, dir)`: none when it isn't
    /// made yet
    fn one_scratch(&self) -> Option<(String, PathBuf)> {
        let one = self.settings.scratch.join(scratch::FOLDER);
        if !walked::is_dir(&one.join(".microspace")) {
            return None;
        }
        self.locate(&one.to_string_lossy()).ok()
    }

    /// a session is ending (its instance's `key`): a folder agent's in the
    /// one scratch microspace is followed to its exit; a switch to another
    /// agent is an ordinary end, so one never typed in is archived
    pub(super) fn scratch_agent_closing(&mut self, key: &str, live: &Session, reason: EndReason) {
        if matches!(
            reason,
            EndReason::Shutdown
                | EndReason::Restarting
                | EndReason::ConversationDeleted
                | EndReason::Idle
        ) {
            return;
        }
        let Some(stamp) = Self::agent_stamp(live) else {
            return;
        };
        let Some((location, dir)) = self.one_scratch() else {
            return;
        };
        let Ok((_, at)) = self.locate(&live.location) else {
            return;
        };
        if real(&at) == real(&dir) {
            self.scratch_agents
                .closing
                .insert(key.into(), (location, dir, stamp));
        }
    }

    /// an ending instance has exited (`key`): its scratch agent is archived
    /// if never typed in
    pub(super) fn scratch_agent_gone(&mut self, key: &str) {
        if let Some(queued) = self.scratch_agents.closing.remove(key) {
            self.scratch_agents.queue.push_back(queued);
            self.scratch_agent_next();
        }
    }

    /// at the start: every scratch agent never typed in, quiet for a day
    pub(super) fn sweep_scratch_agents(&mut self) {
        let Some((location, dir)) = self.one_scratch() else {
            return;
        };
        let listed = conversations::list_in(&self.convos(&location, &dir));
        for entry in scratch::stale(listed, SystemTime::now()) {
            self.scratch_agents
                .queue
                .push_back((location.clone(), dir.clone(), entry.stamp));
        }
        self.scratch_agent_next();
    }

    /// archive the next queued agent that passes the checks again, unless
    /// one is being archived
    pub(super) fn scratch_agent_next(&mut self) {
        if self.scratch_agents.busy {
            return;
        }
        while let Some((location, dir, stamp)) = self.scratch_agents.queue.pop_front() {
            let convos = self.convos(&location, &dir);
            let Some(entry) = conversations::entry_by_stamp(&convos, &stamp) else {
                continue;
            };
            if entry.held || !scratch::never_typed(&entry) {
                continue;
            }
            if self.archive_refusal(&location, &convos, &entry.id).is_err() {
                continue;
            }
            self.scratch_agents.busy = true;
            self.archive_run(dir, ArchiveReply::scratch(location, entry.id, stamp), BY_AUTO);
            return;
        }
    }

    /// MICA's archive of a scratch agent is over: logged, unless the agent
    /// was started meanwhile (`convo_archived` then starts the next)
    pub(super) fn scratch_agent_archived(
        &mut self,
        location: &str,
        id: &str,
        result: &Result<Archived, Refused>,
    ) {
        self.scratch_agents.busy = false;
        let line = match result {
            Ok(done) => Some(format!(
                "scratch archive: {location}: {id}, never typed in, archived to {}",
                done.archived
            )),
            Err(refused) if refused.locked() => None,
            Err(refused) => Some(format!("scratch archive: {location}: {}", refused.message)),
        };
        if let Some(line) = line {
            (self.sweeping.log)(&line);
        }
    }
}
