//! The on-idle queue: lines waiting to be submitted to an agent the next
//! time its `prompt` gate opens (MICA idle or away), each as if a watcher
//! had typed it. A watcher's own lines go first (the human's words before the
//! harness's), then mail's and the scheduled prompts' runs; within a source,
//! oldest first. The leading run of a watcher's plain lines goes together,
//! as one line; a `$` line (one with a `shell`), mail's and a schedule's
//! each go alone. A watcher's entry may be withdrawn by any watcher, by its
//! id; mail's and a schedule's only by the harness.

use std::collections::VecDeque;

use serde::Serialize;
use serde_json::{Map, Value};

use macroharness_wire::kind::ClientId;

/// the harness itself, as the watcher submitting an entry (no client has
/// this id)
pub const HARNESS_CLIENT: ClientId = 0;

/// who queued an entry
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// a watcher, with `queue`
    Watcher,
    /// mail prompting
    Mail,
    /// a scheduled prompt's run
    Schedule,
}

/// one line waiting for the agent's `prompt`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// `q1`, `q2`, ...: unique within the session, never reused
    pub id: String,
    pub source: Source,
    /// the client that queued a watcher's entry (for display)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientId>,
    pub text: String,
    /// the line's other fields (`shell`, `editor_context`, ...), sent as
    /// they came; never shown in the summary
    #[serde(skip)]
    pub rest: Map<String, Value>,
    /// a reminder's run: the reminder's id
    #[serde(skip)]
    pub schedule: Option<String>,
    /// a reminder's call result: the reminder's id; kept apart from `schedule`, so a result
    /// is never taken for a run waiting
    #[serde(skip)]
    pub call: Option<String>,
}

/// one agent session's queue, in the order its entries go
#[derive(Debug, Default)]
pub struct Queue {
    entries: VecDeque<Entry>,
    last: u64,
}

impl Queue {
    /// add a line behind the others of its source (a watcher's ahead of
    /// every mail entry); its id
    pub fn push(&mut self, source: Source, client: Option<ClientId>, text: &str) -> String {
        self.push_line(source, client, text, Map::new())
    }

    /// `push`, with the line's other fields
    pub fn push_line(
        &mut self,
        source: Source,
        client: Option<ClientId>,
        text: &str,
        rest: Map<String, Value>,
    ) -> String {
        self.last += 1;
        let id = format!("q{}", self.last);
        let entry = Entry {
            id: id.clone(),
            source,
            client,
            text: text.into(),
            rest,
            schedule: None,
            call: None,
        };
        let at = match source {
            Source::Watcher => self
                .entries
                .iter()
                .position(|entry| entry.source != Source::Watcher)
                .unwrap_or(self.entries.len()),
            Source::Mail | Source::Schedule => self.entries.len(),
        };
        self.entries.insert(at, entry);
        id
    }

    /// add a reminder's run, by the reminder's id, behind the others; its
    /// line carries the id as `reminder`; its entry's id
    pub fn push_schedule(&mut self, schedule: &str, text: &str) -> String {
        let id = self.push(Source::Schedule, None, text);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.schedule = Some(schedule.into());
            entry.rest.insert(REMINDER.into(), Value::String(schedule.into()));
        }
        id
    }

    /// add a reminder's call result, replacing every older result of the reminder still
    /// waiting; its line has no `reminder` field (the run was marked ran); the new entry's id
    /// and how many older ones it replaced
    pub fn replace_call_result(&mut self, reminder: &str, text: &str) -> (String, usize) {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry.call.as_deref() != Some(reminder));
        let replaced = before - self.entries.len();
        let id = self.push(Source::Schedule, None, text);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.call = Some(reminder.into());
        }
        (id, replaced)
    }

    /// whether a run of the schedule is waiting
    pub fn has_schedule(&self, schedule: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.schedule.as_deref() == Some(schedule))
    }

    /// the ids of the reminders with a run waiting, in their order (a
    /// session that ends with them: they fire again)
    pub fn schedules(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|entry| entry.schedule.clone())
            .collect()
    }

    /// take back the runs waiting of the schedules `gone` says are gone
    /// (cancelled, or their agent deleted); whether there were any
    pub fn withdraw_schedules(&mut self, gone: impl Fn(&str) -> bool) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|entry| {
                let id = entry.schedule.as_deref().or(entry.call.as_deref());
                !id.is_some_and(&gone)
            });
        self.entries.len() != before
    }

    /// add a watcher's line to its last entry (joined with a blank line),
    /// keeping that entry's id and place, and taking the new line's other
    /// fields; a new entry, as `push_line`, when the last watcher entry is a
    /// `$` line, when there is none, or when this line is a `$` line; the
    /// entry's id
    pub fn append(
        &mut self,
        client: Option<ClientId>,
        text: &str,
        rest: Map<String, Value>,
    ) -> String {
        let last = self
            .entries
            .iter_mut()
            .rev()
            .find(|entry| entry.source == Source::Watcher)
            .filter(|entry| plain(entry) && !has_shell(&rest));
        match last {
            Some(entry) => {
                entry.text = format!("{}{JOIN}{text}", entry.text);
                entry.rest = rest;
                entry.id.clone()
            }
            None => self.push_line(Source::Watcher, client, text, rest),
        }
    }

    /// whether the source has an entry waiting
    pub fn has(&self, source: Source) -> bool {
        self.entries.iter().any(|entry| entry.source == source)
    }

    /// change the text of the source's entry, keeping its place; whether
    /// there is one
    pub fn retext(&mut self, source: Source, text: &str) -> bool {
        match self.entries.iter_mut().find(|entry| entry.source == source) {
            Some(entry) => {
                entry.text = text.into();
                true
            }
            None => false,
        }
    }

    /// take back the source's entries; whether there were any
    pub fn withdraw(&mut self, source: Source) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.source != source);
        self.entries.len() != before
    }

    /// remove and return the source's entries, in their order (a restart
    /// carries a watcher's and a reminder's runs to the new session)
    pub fn take(&mut self, source: Source) -> Vec<Entry> {
        let (taken, kept): (VecDeque<Entry>, VecDeque<Entry>) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|entry| entry.source == source);
        self.entries = kept;
        taken.into()
    }

    /// the texts of the source's entries, in their order (the remembered
    /// agents keep a watcher's across a relaunch)
    pub fn texts(&self, source: Source) -> Vec<String> {
        self.entries
            .iter()
            .filter(|entry| entry.source == source)
            .map(|entry| entry.text.clone())
            .collect()
    }

    /// take back a watcher's entry, by its id; why not, if it can't be
    pub fn unqueue(&mut self, id: &str) -> Result<(), String> {
        let at = self
            .entries
            .iter()
            .position(|entry| entry.id == id)
            .ok_or_else(|| format!("no queued entry {id}"))?;
        match self.entries[at].source {
            Source::Watcher => {}
            Source::Mail => return Err(format!("{id} is mail's, not a watcher's")),
            Source::Schedule => return Err(format!("{id} is a schedule's, not a watcher's")),
        }
        self.entries.remove(at);
        Ok(())
    }

    /// the next entry, to submit now
    pub fn pop(&mut self) -> Option<Entry> {
        self.entries.pop_front()
    }

    /// the source's first entry, wherever it is (a limited agent's mail
    /// nudge, which goes as a probe ahead of a schedule's run)
    pub fn pop_first(&mut self, source: Source) -> Option<Entry> {
        let at = self.entries.iter().position(|entry| entry.source == source)?;
        self.entries.remove(at)
    }

    /// the entries to submit now together: the leading run of a watcher's
    /// plain lines (no `shell`), or else the next entry alone (a `$` line,
    /// mail's, or a schedule's)
    pub fn pop_batch(&mut self) -> Vec<Entry> {
        let Some(first) = self.entries.pop_front() else {
            return Vec::new();
        };
        let joins = first.source == Source::Watcher && plain(&first);
        let mut batch = vec![first];
        while joins
            && self
                .entries
                .front()
                .is_some_and(|entry| entry.source == Source::Watcher && plain(entry))
        {
            batch.extend(self.entries.pop_front());
        }
        batch
    }

    /// `pop_batch`, as the one entry it submits: the texts joined with a
    /// blank line, the first entry's id, source and client, the last's other
    /// fields (its `editor_context`)
    pub fn pop_joined(&mut self) -> Option<Entry> {
        let mut batch = self.pop_batch().into_iter();
        let mut joined = batch.next()?;
        for entry in batch {
            joined.text = format!("{}{JOIN}{}", joined.text, entry.text);
            joined.rest = entry.rest;
        }
        Some(joined)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// the entries in the order they go, for the summary's `queued`
    pub fn to_json(&self) -> Value {
        serde_json::to_value(&self.entries).expect("plain data")
    }
}

/// a line's field naming its shell: a `$` line, which goes alone
const SHELL: &str = "shell";

/// between lines that go together
const JOIN: &str = "\n\n";
/// a reminder's run's field naming the reminder
const REMINDER: &str = "reminder";

/// a line with no `shell`, which may go with its neighbours
fn plain(entry: &Entry) -> bool {
    !has_shell(&entry.rest)
}

/// whether a line's fields name a shell (a `null` one names none)
fn has_shell(rest: &Map<String, Value>) -> bool {
    rest.get(SHELL).is_some_and(|shell| !shell.is_null())
}

#[cfg(test)]
mod tests;
