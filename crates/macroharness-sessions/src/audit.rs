//! The audit log, and the `audit` session that serves it. Spec:
//! fx-microprotocol's `docs/audit-log.md`; mitp's `microprotocol_util::audit`
//! writes, trims and verifies, and `microprotocol::audit` has the frames.
//!
//! - **The keeper** (`AuditLog`): a thread for the harness's whole life, not
//!   the session's. It writes maha's own entries (`approval`, `agent`,
//!   `mail`), and looks at the log every `POLL` for what miha and mito
//!   append; every whole line is fed once to one long-lived `Verifier`, and
//!   to the index, so nothing is read twice
//! - **The index:** per file, its first and last `seq` and the counts of its
//!   entries by kind, agent, microspace, category and outcome; a query skips
//!   a file none of whose entries can pass the filter's lists, or wholly at or
//!   above its `before`, and a verify reads only the files that hold a `seq`
//!   asked
//! - **Once a day** (and as the harness starts) it trims the files past
//!   `KEEP_DAYS` (`audit::trim`, which writes the `trimmed` entry first), and
//!   warns once on stderr when the log has grown past `WARN_BYTES`; with
//!   `Beside::chores` on, each trim, and each age-out of the old Reports
//!   folder beside it, writes a `harness` `chore` entry as it ends (`what`
//!   `audit-trim` or `report-age`, `ok`, a one-line `detail`)
//! - **The session:** served by the harness itself, at the macrospace root,
//!   with no process: its instance hands the watchers' queries to the keeper,
//!   and the keeper's answers and appends come back as its output, with the
//!   internal types `APPENDED` and `ANSWER`, which the runtime turns into the
//!   wire's frames for the watcher they are for
//! - **Caps:** `chain.breaks` is cut to `BREAKS_CAP` in what is served (the
//!   failures first, then the torn lines); an `audit-verify` of more than
//!   `SEQS_CAP` `seqs` is refused; a query's `limit` is clamped to 1..=1000
//!   (`Query::page_size`)
//! - **The seen mark** (`seen.json`, mitp 5.19.0): every chain carries
//!   `seen` and `unseen` (the notable entries above it, which the index
//!   keeps by `seq`); an `audit-seen` is clamped to the chain's head, then
//!   raised, and every watcher gets the new chain (internal type `MARKED`);
//!   with no `seen.json` yet, the mark starts at the head (`{"seen":0}` for
//!   an empty log), so nothing old counts as new. Another harness's raise is
//!   read at each poll
//! - **A notable entry a watcher's follow misses** (or a watcher with no
//!   follow) gets it a bare `audit-appended`: no entries, the fresh chain,
//!   so its badge stays true
//! - **`audit-notified`** is the hub's to resolve (it knows the sessions,
//!   the asks and the mail); one that reaches the runtime is refused
//! - **`audit-nano`** (mitp 6.1.0): the hub checks its shape and adds who
//!   sent it (`remote`), and the keeper writes it (`nano`: the cursor file,
//!   the dedupe, the cap); one that reaches the runtime is refused. The
//!   attach's `client_id` (`AuditLog::name_client`) gives that watcher's
//!   snapshot its `nano_seq`; with none, the snapshot has none
//! - **Alerts and crashes** (mitp 6.9.0): every new entry that `surfaced`
//!   says the hub surfaces (an `audit::is_alert` entry, an `agent` `ended`
//!   `crashed`), by any writer, goes to `Beside::sink` once, as it is read
//!   after the first verify (nothing old is surfaced again at a start; on a
//!   reread after a change under it, only the entries above the head read
//!   before; past `SURFACED_CAP` held at once, one log line);
//!   `AuditLog::is_alert_seq` says whether a `seq` names an alert of the
//!   chain, for `audit-notified` `what` `alert`, and every chain has
//!   `alerts` true
//! - **Scripts** (mitp 6.14.0): the keeper keeps every `sha` and
//!   `helpers_sha` each script name has run with (`script_seen`), rebuilt on
//!   a reread; a live `script-run` that is new, changed, has changed helpers
//!   or asks `notify` is surfaced too, its copy for the sink carrying the
//!   reason as `why` (`audit::WHY_*`)
//! - **Web reads** (mitp 7.6.0): a live `sandbox` `reported` with `notify`
//!   true (`is_notify_read`) is surfaced too

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use microprotocol::audit::{
    chore_fields, is_uuid, CHORE_AUDIT_TRIM, CHORE_REPORT_AGE, Appended, Attach, Event, Failure, Filter, Hashes, Input, Marked, NanoEntry, Page,
    Query, Refused, Snapshot,
};
use microprotocol_util::audit::{self as log, Break, BreakKind, Chain, Stamp, Verifier, Who};
use microprotocol_util::workdir;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use macroharness_process::{Events, Instance};
use macroharness_wire::kind::{Catchup, ClientId, Delivery, Forward, Outcome, Route, Runtime};

/// the kind's name on the wire
pub const KIND: &str = microprotocol::audit::KIND;

/// the location every audit session has: the macrospace root
pub const LOCATION: &str = microprotocol::audit::LOCATION;

/// how often the log is looked at for others' appends
pub const POLL: Duration = Duration::from_millis(500);

/// the most `breaks` a served `chain` carries
pub const BREAKS_CAP: usize = 100;

/// the most `seqs` one `audit-verify` may ask for
pub const SEQS_CAP: usize = 1000;

/// past this size the keeper warns, once
pub const WARN_BYTES: u64 = 500 * 1024 * 1024;

/// how often the old files are trimmed
pub const TRIM_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// the most appends held while the log can't be opened; past it the
/// newest are dropped, and that is said once
pub const HELD_CAP: usize = 10_000;

/// every version a script name has run with in the chain
#[derive(Debug, Default)]
struct Versions {
    shas: BTreeSet<String>,
    helpers: BTreeSet<String>,
}

/// why a `script-run` is surfaced, if it is (the stronger reason first:
/// `new`, `changed`, `helpers-changed`, then `notify`), checked against the
/// versions seen before it; then its versions are added to `scripts`. A run
/// with no `sha` is never new; the first `helpers_sha` of a name sets its
/// baseline
fn script_seen(scripts: &mut BTreeMap<String, Versions>, entry: &Value) -> Option<&'static str> {
    if entry["kind"] != "script-run" {
        return None;
    }
    let name = entry.get("script").and_then(Value::as_str)?;
    let sha = entry.get("sha").and_then(Value::as_str);
    let helpers = entry.get("helpers_sha").and_then(Value::as_str);
    let known = scripts.get(name);
    let why = match (known, sha) {
        (_, None) => None,
        (None, Some(_)) => Some(log::WHY_NEW),
        (Some(known), Some(sha)) if !known.shas.contains(sha) => Some(log::WHY_CHANGED),
        (Some(known), Some(_)) => helpers
            .filter(|h| !known.helpers.is_empty() && !known.helpers.contains(*h))
            .map(|_| log::WHY_HELPERS_CHANGED),
    };
    let why = why.or_else(|| (entry.get("notify") == Some(&Value::Bool(true))).then_some(log::WHY_NOTIFY));
    let versions = scripts.entry(name.to_owned()).or_default();
    versions.shas.extend(sha.map(str::to_owned));
    versions.helpers.extend(helpers.map(str::to_owned));
    why
}

/// an `agent` `ended` with `reason` `crashed`
pub fn is_crash(entry: &Value) -> bool {
    entry["kind"] == "agent" && entry["event"] == "ended" && entry["reason"] == "crashed"
}

/// whether an entry is a web read to push (mitp 7.6.0): a `sandbox`
/// `reported` with `notify` true, a read off the allow list in `notify` mode
pub fn is_notify_read(entry: &Value) -> bool {
    entry["kind"] == log::KIND_SANDBOX
        && entry["event"] == log::EVENT_REPORTED
        && entry["notify"] == true
}

/// the most surfaced entries held for the sink between two publishes
const SURFACED_CAP: usize = 1000;

/// where the keeper hands each surfaced entry (`surfaced`), on its thread
#[derive(Clone)]
pub struct Sink(pub Arc<dyn Fn(Value) + Send + Sync>);

impl std::fmt::Debug for Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sink")
    }
}

/// the keeper's line to its session: entries just appended
const APPENDED: &str = "maha-audit-appended";

/// the keeper's line to its session: a frame for one watcher
const ANSWER: &str = "maha-audit-answer";

/// the keeper's line to its session: the seen mark moved (or was raised
/// in vain): the chain, for every watcher
const MARKED: &str = "maha-audit-marked";

/// an audit session's start options: the phone's install id, if any
/// (`microprotocol::audit::Attach`, mitp 6.1.0)
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StartOptions {
    client_id: Option<String>,
}

/// a start is refused at any location but the root (`.`, or a form of it
/// such as `./`), with any payload field but `client_id`, and with a
/// `client_id` that is no UUID. The `client_id` it names
pub fn check(location: &str, payload: &Value) -> Result<Option<String>, String> {
    if workdir::normalise(location).as_deref() != Some(LOCATION) {
        return Err(format!(
            "an audit session's location is the macrospace root (\".\"), not {location:?}"
        ));
    }
    if payload.is_null() {
        return Ok(None);
    }
    let options = serde_json::from_value::<StartOptions>(payload.clone())
        .map_err(|err| format!("bad audit start payload: {err}"))?;
    let attach = Attach {
        client_id: options.client_id,
    };
    match attach.client_id {
        Some(id) if !is_uuid(&id) => Err(format!(
            "bad audit start payload: client_id {id:?} is not a UUID"
        )),
        id => Ok(id),
    }
}

/// the chain as served: at most `BREAKS_CAP` breaks, the failures
/// (`mismatch`, `gap`) kept before the torn lines, oldest first; `ok` is
/// the whole log's
pub fn served(chain: &Chain) -> Chain {
    if chain.breaks.len() <= BREAKS_CAP {
        return chain.clone();
    }
    let torn = |b: &&Break| b.kind == BreakKind::Torn;
    let mut kept: Vec<Break> = chain
        .breaks
        .iter()
        .filter(|b| !torn(b))
        .take(BREAKS_CAP)
        .copied()
        .collect();
    let room = BREAKS_CAP - kept.len();
    kept.extend(chain.breaks.iter().filter(torn).take(room).copied());
    kept.sort_by_key(|b| b.seq);
    Chain {
        breaks: kept,
        ..chain.clone()
    }
}

/// what one file holds, counted as it is read
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileIndex {
    pub first_seq: Option<u64>,
    pub last_seq: Option<u64>,
    pub entries: u64,
    pub kinds: BTreeMap<String, u64>,
    pub agents: BTreeMap<String, u64>,
    pub microspaces: BTreeMap<String, u64>,
    pub categories: BTreeMap<String, u64>,
    pub outcomes: BTreeMap<String, u64>,
    /// the `seq`s of its notable entries (`audit::is_notable`), for `unseen`
    pub notable: Vec<u64>,
}

impl FileIndex {
    fn add(&mut self, entry: &Value) {
        if let Some(seq) = entry.get("seq").and_then(Value::as_u64) {
            self.first_seq = Some(self.first_seq.map_or(seq, |first| first.min(seq)));
            self.last_seq = Some(self.last_seq.map_or(seq, |last| last.max(seq)));
            if log::is_notable(entry) {
                self.notable.push(seq);
            }
        }
        self.entries += 1;
        let counts = [
            ("kind", &mut self.kinds),
            ("agent", &mut self.agents),
            ("microspace", &mut self.microspaces),
            ("category", &mut self.categories),
            ("outcome", &mut self.outcomes),
        ];
        for (field, count) in counts {
            if let Some(value) = entry.get(field).and_then(Value::as_str) {
                *count.entry(value.to_owned()).or_default() += 1;
            }
        }
    }

    /// whether an entry of this file could pass the filter's lists
    pub fn may_match(&self, filter: &Filter) -> bool {
        fn any(list: &[String], counts: &BTreeMap<String, u64>) -> bool {
            list.is_empty() || list.iter().any(|value| counts.contains_key(value))
        }
        self.entries > 0
            && any(&filter.kinds, &self.kinds)
            && any(&filter.agents, &self.agents)
            && any(&filter.microspaces, &self.microspaces)
            && any(&filter.categories, &self.categories)
            && any(&filter.outcomes, &self.outcomes)
    }

    /// whether `seq` falls within the file's
    fn holds(&self, seq: u64) -> bool {
        matches!((self.first_seq, self.last_seq), (Some(first), Some(last)) if first <= seq && seq <= last)
    }
}

/// the log as the keeper knows it: the chain so far, where it has read to,
/// and the index
#[derive(Debug)]
pub struct Log {
    dir: PathBuf,
    protect: bool,
    verifier: Verifier,
    /// the file read last, and how far: every whole line before it was fed
    at: Option<(PathBuf, u64)>,
    index: BTreeMap<PathBuf, FileIndex>,
    /// the breaks an `audit` `break` entry has been written for, by anyone
    /// (`seq`, `kind`): each is written once, harness restarts included
    noted: BTreeSet<(u64, String)>,
    /// the shared seen mark, as `seen.json` last said
    seen: u64,
    /// the cursor file of `audit-nano` (`nano`)
    nano_file: PathBuf,
    /// each nanoagent client's last `client_seq` written, as far as the log
    /// and the cursor file have shown
    nano_seqs: BTreeMap<String, u64>,
    /// the `seq`s of the chain's alerts (`audit::is_alert`)
    alerts: BTreeSet<u64>,
    /// each script name's versions run in the chain (`script_seen`)
    scripts: BTreeMap<String, Versions>,
    /// read whole once: from then on a new entry may be surfaced
    opened: bool,
    /// the surfaced entries read since the keeper last took them (a cell,
    /// as the keeper takes them where it has the log shared)
    surfaced: RefCell<Vec<Value>>,
    /// whether the cap on `surfaced` has dropped one since the last take
    /// (said once in the harness's log)
    over_cap: Cell<bool>,
}

impl Log {
    /// the log in `dir`, verified whole; `protect`: new files are made
    /// append-only (off in tests, whose files must be removable)
    pub fn open(dir: impl Into<PathBuf>, protect: bool) -> io::Result<Self> {
        let dir: PathBuf = dir.into();
        let mut log = Self {
            nano_file: nano::default_file(&dir),
            dir,
            protect,
            verifier: Verifier::new(),
            at: None,
            index: BTreeMap::new(),
            noted: BTreeSet::new(),
            seen: 0,
            nano_seqs: BTreeMap::new(),
            alerts: BTreeSet::new(),
            scripts: BTreeMap::new(),
            opened: false,
            surfaced: RefCell::default(),
            over_cap: Cell::new(false),
        };
        log.refresh()?;
        log.opened = true;
        let head = log.verifier.chain().head.map_or(0, |head| head.seq);
        log.seen = match seed_seen(&log.dir, head) {
            Ok(seen) => seen,
            Err(err) => {
                tracing::warn!("can't start the audit log's seen mark: {err}");
                log::read_seen(&log.dir)
            }
        };
        Ok(log)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// the verdict on the whole log so far, with the seen mark and the
    /// notable entries above it; `alerts`: this harness takes
    /// `audit-notified` `what` `alert` and the filter's `hide_routine`
    pub fn chain(&self) -> Chain {
        Chain {
            seen: self.seen,
            unseen: self.unseen(),
            alerts: true,
            ..self.verifier.chain()
        }
    }

    /// the notable entries with a `seq` above the seen mark
    pub fn unseen(&self) -> u64 {
        self.index
            .values()
            .flat_map(|index| &index.notable)
            .filter(|seq| **seq > self.seen)
            .count() as u64
    }

    /// raise the seen mark to `seq`, clamped to the chain's head first (so
    /// a wrong one can't pin it for good); the maximum wins. The mark as
    /// it is now
    pub fn mark_seen(&mut self, seq: u64) -> io::Result<u64> {
        let head = self.verifier.chain().head.map_or(0, |head| head.seq);
        self.seen = log::raise_seen(&self.dir, seq.min(head))?;
        Ok(self.seen)
    }

    /// read `seen.json` again (another harness may have raised it): whether
    /// the mark moved
    pub fn reread_seen(&mut self) -> bool {
        let seen = log::read_seen(&self.dir);
        std::mem::replace(&mut self.seen, seen) != seen
    }

    pub fn index(&self) -> &BTreeMap<PathBuf, FileIndex> {
        &self.index
    }

    /// the `seq`s of the chain's alerts
    pub fn alerts(&self) -> &BTreeSet<u64> {
        &self.alerts
    }

    /// the surfaced entries read since the last take, oldest first
    pub fn take_surfaced(&self) -> Vec<Value> {
        self.over_cap.set(false);
        std::mem::take(&mut *self.surfaced.borrow_mut())
    }

    /// the entries written since the last look, by anyone, oldest first;
    /// the chain and the index follow them. A file read before that is gone
    /// or has shrunk means the log was changed under it (a trim or a
    /// rotation by another writer, say): it is verified again from the
    /// start, and nothing is called new, but the entries above the head read
    /// before it are still surfaced, so an alert appended just before the
    /// change is pushed
    pub fn refresh(&mut self) -> io::Result<Vec<Value>> {
        let segments = log::segments(&self.dir)?;
        let changed = self.at.as_ref().is_some_and(|(path, pos)| {
            !segments.contains(path) || !fs::metadata(path).is_ok_and(|meta| meta.len() >= *pos)
        });
        // the highest `seq` read before: on a reread, only those above it
        // are new
        let read_to = if changed {
            self.verifier.chain().head.map(|head| head.seq)
        } else {
            None
        };
        if changed {
            self.verifier = Verifier::new();
            self.at = None;
            self.index.clear();
            self.alerts.clear();
            self.scripts.clear();
        }
        let opened = self.opened;
        let live = |entry: &Value| {
            opened && read_to.is_none_or(|to| entry.get("seq").and_then(Value::as_u64) > Some(to))
        };
        self.index.retain(|path, _| segments.contains(path));
        let start = self
            .at
            .as_ref()
            .and_then(|(path, _)| segments.iter().position(|seg| seg == path))
            .unwrap_or(0);
        let mut fresh = Vec::new();
        for path in &segments[start..] {
            let from = match &self.at {
                Some((at, pos)) if at == path => *pos,
                _ => 0,
            };
            let bytes = read_from(path, from)?;
            let whole = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            let index = self.index.entry(path.clone()).or_default();
            for line in bytes[..whole].split(|b| *b == b'\n') {
                self.verifier.feed_line(line);
                if let Ok(entry) = serde_json::from_slice::<Value>(line) {
                    if entry.is_object() {
                        if let Some(noted) = noted_break(&entry) {
                            self.noted.insert(noted);
                        }
                        if let Some((client_id, seq)) = nano::client_seq(&entry) {
                            let known = self.nano_seqs.entry(client_id.to_owned()).or_default();
                            *known = (*known).max(seq);
                        }
                        index.add(&entry);
                        if log::is_alert(&entry) {
                            if let Some(seq) = entry.get("seq").and_then(Value::as_u64) {
                                self.alerts.insert(seq);
                            }
                        }
                        // the hub surfaces an alert (`audit::is_alert`), a
                        // crash, a new, changed or `notify` script run, and
                        // a `notify` web read
                        let why = script_seen(&mut self.scripts, &entry);
                        let surfaced = log::is_alert(&entry)
                            || is_crash(&entry)
                            || is_notify_read(&entry)
                            || why.is_some();
                        if surfaced && live(&entry) {
                            let mut held = self.surfaced.borrow_mut();
                            if held.len() < SURFACED_CAP {
                                let mut copy = entry.clone();
                                if let Some(why) = why {
                                    copy["why"] = Value::from(why);
                                }
                                held.push(copy);
                            } else if !self.over_cap.replace(true) {
                                tracing::warn!(
                                    "more than {SURFACED_CAP} alerts and \
                                     crashes came at once: the rest are not pushed (they \
                                     are in the audit log)"
                                );
                            }
                        }
                        fresh.push(entry);
                    }
                }
            }
            self.at = Some((path.clone(), from + whole as u64));
        }
        Ok(if changed { Vec::new() } else { fresh })
    }

    /// write one entry, then look again: what is new, this entry with it
    pub fn append(
        &mut self,
        stamp: &Stamp,
        who: &Who,
        kind: &str,
        fields: Map<String, Value>,
    ) -> io::Result<Vec<Value>> {
        log::append_to(&self.dir, stamp, who, kind, fields, self.protect)?;
        self.refresh()
    }

    /// delete the files past `keep_days` (a `trimmed` entry before each),
    /// then look again: what is new
    pub fn trim(&mut self, stamp: &Stamp, who: &Who, keep_days: i64) -> io::Result<Vec<Value>> {
        log::trim(&self.dir, stamp, who, keep_days, self.protect)?;
        self.refresh()
    }

    /// the size of every file of the log
    pub fn bytes(&self) -> u64 {
        log::segments(&self.dir)
            .unwrap_or_default()
            .iter()
            .filter_map(|path| fs::metadata(path).ok())
            .map(|meta| meta.len())
            .sum()
    }

    /// one page of a query: newest first, at most its page size, `next`
    /// set when an older entry matches too
    pub fn query(&self, query: &Query) -> io::Result<Page> {
        let size = query.page_size();
        let mut entries = Vec::new();
        let mut more = false;
        'files: for (path, index) in self.index.iter().rev() {
            let wholly_after = matches!((query.before, index.first_seq), (Some(before), Some(first)) if first >= before);
            if wholly_after || !index.may_match(&query.filter) {
                continue;
            }
            for entry in read_entries(path)?.into_iter().rev() {
                let Some(seq) = entry.get("seq").and_then(Value::as_u64) else {
                    continue;
                };
                if query.before.is_some_and(|before| seq >= before) || !query.filter.matches(&entry)
                {
                    continue;
                }
                if entries.len() == size {
                    more = true;
                    break 'files;
                }
                entries.push(entry);
            }
        }
        let next = more
            .then(|| {
                entries
                    .last()
                    .and_then(|entry: &Value| entry.get("seq")?.as_u64())
            })
            .flatten();
        Ok(Page {
            entries,
            next,
            chain: served(&self.chain()),
        })
    }

    /// the stored hash of each of `seqs`, in the order asked, read only from
    /// the files that hold one
    pub fn hashes(&self, seqs: &[u64]) -> io::Result<Hashes> {
        let asked: BTreeSet<u64> = seqs.iter().copied().collect();
        let mut found: BTreeMap<u64, String> = BTreeMap::new();
        for (path, index) in &self.index {
            if !asked.iter().any(|seq| index.holds(*seq)) {
                continue;
            }
            for entry in read_entries(path)? {
                let seq = entry.get("seq").and_then(Value::as_u64);
                let hash = entry.get("hash").and_then(Value::as_str);
                if let (Some(seq), Some(hash)) = (seq, hash) {
                    if asked.contains(&seq) {
                        found.entry(seq).or_insert_with(|| hash.to_owned());
                    }
                }
            }
        }
        let list = seqs.iter().map(|seq| found.get(seq).cloned()).collect();
        Ok(Hashes::new(seqs, list, served(&self.chain())))
    }

    /// the answer to a watcher's query or verify, as its wire frame
    pub fn answer(&self, input: &Input) -> io::Result<Option<Value>> {
        let event = match input {
            Input::Query(query) => Event::Page(self.query(query)?),
            Input::Verify(verify) => Event::Hashes(self.hashes(&verify.seqs)?),
            Input::Follow(_) | Input::Notified(_) | Input::Seen(_) | Input::Nano(_) => {
                return Ok(None)
            }
        };
        Ok(serde_json::to_value(event).ok())
    }
}

/// the seen mark at the start: `seen.json`'s, or, with none yet (the first
/// run since mitp 5.19.0), the head, written, so the log's past counts as
/// seen and no old Reports are carried over
fn seed_seen(dir: &Path, head: u64) -> io::Result<u64> {
    if log::seen_path(dir).exists() {
        return Ok(log::read_seen(dir));
    }
    if head > 0 {
        return log::raise_seen(dir, head);
    }
    // (an empty log has nothing to raise to, so `raise_seen` won't write:
    // the 0 is written only if no file is there yet, under the directory's
    // lock, so it can't land over another harness's seed or raise)
    fs::create_dir_all(dir)?;
    let _lock = lock(&log::lock_path(dir))?;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(log::seen_path(dir))
    {
        Ok(mut file) => {
            file.write_all(b"{\"seen\":0}")?;
            file.sync_all()?;
            Ok(0)
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(log::read_seen(dir)),
        Err(err) => Err(err),
    }
}

/// an exclusive `flock` on `path`, as `raise_seen` and the appends take it,
/// held until the file is dropped
fn lock(path: &Path) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    loop {
        // SAFETY: flock on a descriptor this function owns, touching no memory
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(file);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// a file's bytes from `from` to its end
fn read_from(path: &Path, from: u64) -> io::Result<Vec<u8>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// a file's entries, oldest first; a line that is not one is skipped
fn read_entries(path: &Path) -> io::Result<Vec<Value>> {
    let bytes = read_from(path, 0)?;
    Ok(bytes
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .filter(Value::is_object)
        .collect())
}

/// what the keeper is told
enum Job {
    /// write an entry of maha's own
    Append {
        who: Who,
        kind: String,
        fields: Map<String, Value>,
    },
    /// a watcher's query or verify, as the runtime forwarded it:
    /// `{"client":ID,"input":FRAME}`
    Input(String),
    /// the session's output: answers and appends go here from now on
    Watch(Events),
    /// the session named is closing: its output ends
    Unwatch(String),
    /// everything asked so far is done: say so
    Flush(Sender<()>),
    /// an `audit-nano` frame the hub has checked: write it, and answer its
    /// sender
    Nano {
        client: ClientId,
        from: nano::Origin,
        entries: Vec<NanoEntry>,
    },
}

/// what the keeper shares with the handles: the chain, and each nanoagent
/// client's cursor
#[derive(Debug, Default)]
struct Shared {
    /// none until the log has been read and verified whole once
    chain: Option<Chain>,
    nano_seqs: BTreeMap<String, u64>,
    /// the `seq`s of the chain's alerts
    alerts: BTreeSet<u64>,
}

/// the audit log's keeper, for the harness's whole life: a handle on its
/// thread. `off()` keeps nothing (unit tests, unless they name a folder)
#[derive(Debug, Clone)]
pub struct AuditLog {
    tx: Option<Sender<Job>>,
    shared: Arc<Mutex<Shared>>,
    /// each watcher's `client_id`, from its attach: its chains carry
    /// `nano_seq`
    clients: Arc<Mutex<BTreeMap<ClientId, String>>>,
}

/// where the keeper keeps what it keeps beside the log
#[derive(Debug, Clone, Default)]
pub struct Beside {
    /// the old Reports folder (`crate::old_reports`), aged out beside each
    /// daily trim
    pub old_reports: Option<PathBuf>,
    /// `audit-nano`'s cursor file (`nano::file_in`); none: in the log's
    /// folder
    pub nano_file: Option<PathBuf>,
    /// where each new surfaced entry goes (the hub's pushes); none: nowhere
    pub sink: Option<Sink>,
    /// whether each trim and age-out writes its `harness` `chore` entry
    /// (the hub's keeper); off: none
    pub chores: bool,
}

impl AuditLog {
    /// no log: appends go nowhere, and no session starts
    pub fn off() -> Self {
        Self {
            tx: None,
            shared: Arc::default(),
            clients: Arc::default(),
        }
    }

    /// keep the log in `dir`; `who` signs its trims. It is verified whole
    /// first, then trimmed, on the keeper's thread
    pub fn start(dir: PathBuf, protect: bool, who: Who) -> Self {
        Self::start_beside(dir, protect, who, Beside::default())
    }

    /// [`start`](Self::start), with what is kept beside the log
    pub fn start_beside(dir: PathBuf, protect: bool, who: Who, beside: Beside) -> Self {
        let (tx, rx) = mpsc::channel();
        let shared: Arc<Mutex<Shared>> = Arc::default();
        let published = shared.clone();
        thread::spawn(move || keep(dir, protect, who, beside, rx, published));
        Self {
            tx: Some(tx),
            shared,
            clients: Arc::default(),
        }
    }

    /// the `client_id` a watcher's attach named (none: forgotten); its
    /// snapshot carries `nano_seq` from now on
    pub fn name_client(&self, client: ClientId, client_id: Option<String>) {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        match client_id {
            Some(id) => clients.insert(client, id),
            None => clients.remove(&client),
        };
    }

    /// the `nano_seq` a watcher's chain carries: none without a `client_id`
    pub fn nano_seq(&self, client: ClientId) -> Option<u64> {
        let id = self
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&client)
            .cloned()?;
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        Some(shared.nano_seqs.get(&id).copied().unwrap_or(0))
    }

    /// write an `audit-nano` frame's entries, behind; its sender `client`
    /// gets the answer (or the refusal) through the session
    pub fn nano(&self, client: ClientId, from: nano::Origin, entries: Vec<NanoEntry>) {
        self.send(Job::Nano {
            client,
            from,
            entries,
        });
    }

    pub fn is_on(&self) -> bool {
        self.tx.is_some()
    }

    /// write an entry, behind: a failure is told on stderr
    pub fn append(&self, who: Who, kind: &str, fields: Map<String, Value>) {
        self.send(Job::Append {
            who,
            kind: kind.into(),
            fields,
        });
    }

    /// the log has been read and verified whole once: until then there is
    /// no chain to serve, so no session starts
    pub fn is_verified(&self) -> bool {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .chain
            .is_some()
    }

    /// the chain as served, as the keeper last saw it (an empty one before
    /// the first verify, which no session sees: none starts before it)
    pub fn chain(&self) -> Chain {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .chain
            .as_ref()
            .map_or_else(empty_chain, served)
    }

    /// whether `seq` names an alert entry of the chain (`audit::is_alert`),
    /// as the keeper last saw it
    pub fn is_alert_seq(&self, seq: u64) -> bool {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .alerts
            .contains(&seq)
    }

    /// wait, up to `timeout`, for everything asked so far to be done
    pub fn flush(&self, timeout: Duration) -> bool {
        let Some(tx) = &self.tx else {
            return true;
        };
        let (done, wait) = mpsc::channel();
        tx.send(Job::Flush(done)).is_ok() && wait.recv_timeout(timeout).is_ok()
    }

    fn send(&self, job: Job) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(job);
        }
    }
}

fn empty_chain() -> Chain {
    Chain {
        alerts: true,
        ..Verifier::new().chain()
    }
}

/// a failure said once, until it changes or passes
#[derive(Default)]
struct Trouble(Option<String>);

impl Trouble {
    fn result<T>(&mut self, what: &str, result: io::Result<T>) -> Option<T> {
        match result {
            Ok(value) => {
                self.0 = None;
                Some(value)
            }
            Err(err) => {
                let text = format!("{what}: {err}");
                if self.0.as_deref() != Some(text.as_str()) {
                    tracing::error!("{text}");
                    self.0 = Some(text);
                }
                None
            }
        }
    }
}

/// the keeper's loop
fn keep(
    dir: PathBuf,
    protect: bool,
    who: Who,
    beside: Beside,
    rx: Receiver<Job>,
    shared: Arc<Mutex<Shared>>,
) {
    let sink = beside.sink.clone();
    let publish = |log: &Log| {
        {
            let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.chain = Some(log.chain());
            shared.nano_seqs.clone_from(log.nano_seqs());
            if shared.alerts != log.alerts {
                shared.alerts.clone_from(&log.alerts);
            }
        }
        // after the alerts are shared, so a client's report of one is known
        for entry in log.take_surfaced() {
            if let Some(sink) = &sink {
                (sink.0)(entry);
            }
        }
    };
    let old_reports = beside.old_reports;
    let mut trouble = Trouble::default();
    // the appends asked for while the log can't be opened, written once it
    // is (stamped then, so the day files stay in order); no session starts
    // before then, so nothing else is asked
    let mut held: Vec<(Who, String, Map<String, Value>)> = Vec::new();
    let mut log = loop {
        // the log is read whole once; a folder that can't be read is tried
        // again at each poll
        if let Some(mut log) = trouble.result("can't read the audit log", Log::open(&dir, protect))
        {
            if let Some(file) = &beside.nano_file {
                log.use_nano_file(file.clone());
            }
            break log;
        }
        match rx.recv_timeout(POLL) {
            Err(RecvTimeoutError::Disconnected) => return,
            Ok(Job::Flush(done)) => {
                let _ = done.send(());
            }
            Ok(Job::Append { who, kind, fields }) => {
                if held.len() < HELD_CAP {
                    held.push((who, kind, fields));
                } else if held.len() == HELD_CAP {
                    tracing::error!(
                        "the audit log can't be opened, and {HELD_CAP} entries \
                         wait for it: newer ones are dropped"
                    );
                    held.push((who, kind, fields));
                }
            }
            _ => {}
        }
    };
    held.truncate(HELD_CAP);
    let mut watcher: Option<Events> = None;
    for (writer, kind, fields) in held {
        let _ = trouble.result(
            "can't write the audit log",
            log.append(&Stamp::now(), &writer, &kind, fields),
        );
    }
    note_breaks(&mut log, &who, &mut trouble, &watcher);
    let mut next_trim = Instant::now();
    let mut warned = false;
    let mut cap = nano::Cap::default();
    loop {
        publish(&log);
        if Instant::now() >= next_trim {
            next_trim = Instant::now() + TRIM_EVERY;
            let fresh = log.trim(&Stamp::now(), &who, log::KEEP_DAYS);
            let (ok, detail) = match &fresh {
                Ok(entries) => {
                    let trimmed = entries
                        .iter()
                        .filter(|entry| entry["event"] == "trimmed")
                        .count();
                    (true, match trimmed {
                        0 => "nothing to trim".to_owned(),
                        1 => "trimmed 1 day file".to_owned(),
                        n => format!("trimmed {n} day files"),
                    })
                }
                Err(error) => (false, format!("can't trim the audit log: {error}")),
            };
            if let Some(fresh) = trouble.result("can't trim the audit log", fresh) {
                tell_appended(&watcher, &log, fresh);
            }
            if beside.chores {
                chore(&mut log, &who, &mut trouble, &watcher, CHORE_AUDIT_TRIM, ok, &detail);
            }
            let bytes = log.bytes();
            if bytes > WARN_BYTES && !warned {
                tracing::warn!(
                    "the audit log ({}) has grown to {} MB, past {} MB",
                    log.dir().display(),
                    bytes / (1024 * 1024),
                    WARN_BYTES / (1024 * 1024)
                );
            }
            warned = bytes > WARN_BYTES;
            publish(&log);
            // (no chore for a folder long gone: nothing ages out)
            if let Some(folder) = old_reports.as_ref().filter(|folder| folder.exists()) {
                let (ok, detail) = crate::old_reports::check(folder, std::time::SystemTime::now());
                if beside.chores {
                    chore(&mut log, &who, &mut trouble, &watcher, CHORE_REPORT_AGE, ok, &detail);
                }
            }
        }
        match rx.recv_timeout(POLL) {
            Ok(Job::Append {
                who: writer,
                kind,
                fields,
            }) => {
                let fresh = log.append(&Stamp::now(), &writer, &kind, fields);
                if let Some(fresh) = trouble.result("can't write the audit log", fresh) {
                    publish(&log);
                    tell_appended(&watcher, &log, fresh);
                }
            }
            Ok(Job::Input(line)) => {
                if let Some(fresh) = trouble.result("can't read the audit log", log.refresh()) {
                    tell_appended(&watcher, &log, fresh);
                }
                answer(&watcher, &mut log, &line);
                publish(&log);
            }
            Ok(Job::Watch(events)) => {
                if let Some(old) = watcher.replace(events) {
                    old.exited(Some(0));
                }
            }
            Ok(Job::Unwatch(session)) => {
                if watcher.as_ref().is_some_and(|w| w.session() == session) {
                    watcher.take().expect("just checked").exited(Some(0));
                }
            }
            Ok(Job::Flush(done)) => {
                let _ = done.send(());
            }
            Ok(Job::Nano {
                client,
                from,
                entries,
            }) => {
                let written = log.write_nano(&who, &from, &entries, &mut cap, Instant::now());
                let frame = match written {
                    Ok((cursor, fresh)) => {
                        publish(&log);
                        tell_appended(&watcher, &log, fresh);
                        let chain = Chain {
                            nano_seq: Some(cursor),
                            ..served(&log.chain())
                        };
                        serde_json::to_value(Event::Nano(Marked { chain })).unwrap_or(Value::Null)
                    }
                    Err((refused, fresh)) => {
                        if let nano::Refusal::Failed(err) = &refused {
                            tracing::error!("can't write nanoagent entries: {err}");
                        }
                        // other windows' entries read under the lock, and what
                        // was written before a failure, are told all the same
                        publish(&log);
                        tell_appended(&watcher, &log, fresh);
                        refusal(Refused::Nano, refused.detail())
                    }
                };
                if let Some(watcher) = &watcher {
                    watcher.line(
                        json!({"type": ANSWER, "client": client, "frame": frame}).to_string(),
                    );
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(fresh) = trouble.result("can't read the audit log", log.refresh()) {
                    tell_appended(&watcher, &log, fresh);
                }
                if log.reread_seen() {
                    tell_marked(&watcher, &log);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
        note_breaks(&mut log, &who, &mut trouble, &watcher);
    }
    if let Some(watcher) = watcher {
        watcher.exited(Some(0));
    }
}

/// the break an `audit` `break` entry was written for
fn noted_break(entry: &Value) -> Option<(u64, String)> {
    if entry["kind"] != "audit" || entry["event"] != "break" {
        return None;
    }
    let found = &entry["break"];
    Some((found["seq"].as_u64()?, found["kind"].as_str()?.to_owned()))
}

/// an `audit` `break` entry for each failure (`mismatch`, `gap`) the
/// verify has found that has none in the log yet (`Log::noted`, so a break
/// is written once, across a verify from the start and a restart); a torn
/// line is no failure, and gets none. At most `BREAKS_CAP` at a time
fn note_breaks(log: &mut Log, who: &Who, trouble: &mut Trouble, watcher: &Option<Events>) {
    let new: Vec<(u64, String)> = log
        .chain()
        .breaks
        .iter()
        .filter(|b| matches!(b.kind, BreakKind::Mismatch | BreakKind::Gap))
        .filter_map(|b| {
            let kind = serde_json::to_value(b.kind).ok()?.as_str()?.to_owned();
            Some((b.seq, kind))
        })
        .filter(|key| !log.noted.contains(key))
        .take(BREAKS_CAP)
        .collect();
    for (seq, kind) in new {
        let mut fields = Map::new();
        fields.insert("event".into(), json!("break"));
        // nested: an entry's own `seq` and `kind` are the envelope's
        fields.insert("break".into(), json!({"seq": seq, "kind": kind}));
        let fresh = log.append(&Stamp::now(), who, "audit", fields);
        // once, even when the write fails: no retry storm on a log that
        // won't take it
        log.noted.insert((seq, kind));
        if let Some(fresh) = trouble.result("can't write the audit log", fresh) {
            tell_appended(watcher, log, fresh);
        }
    }
}

/// a run of the chore `what` ended: its `harness` `chore` entry, signed by
/// the keeper's `who`, told to the session as any append
fn chore(
    log: &mut Log,
    who: &Who,
    trouble: &mut Trouble,
    watcher: &Option<Events>,
    what: &str,
    ok: bool,
    detail: &str,
) {
    let fields = chore_fields(what, ok, &chore_detail(detail));
    let fresh = log.append(&Stamp::now(), who, log::KIND_HARNESS, fields);
    if let Some(fresh) = trouble.result("can't write the audit log", fresh) {
        tell_appended(watcher, log, fresh);
    }
}

/// a chore's `detail`: `text` on one line, capped (`audit::cap_text`); the
/// keeper's chores and the hub's alike
pub fn chore_detail(text: &str) -> String {
    log::cap_text(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// new entries to the session, which hands each follower what passes its
/// filter
fn tell_appended(watcher: &Option<Events>, log: &Log, fresh: Vec<Value>) {
    let Some(watcher) = watcher else {
        return;
    };
    if fresh.is_empty() {
        return;
    }
    let chain = serde_json::to_value(served(&log.chain())).unwrap_or(Value::Null);
    watcher.line(json!({"type": APPENDED, "entries": fresh, "chain": chain}).to_string());
}

/// the seen mark to the session, for every watcher
fn tell_marked(watcher: &Option<Events>, log: &Log) {
    if let Some(watcher) = watcher {
        mark_to(watcher, log);
    }
}

fn mark_to(watcher: &Events, log: &Log) {
    let chain = serde_json::to_value(served(&log.chain())).unwrap_or(Value::Null);
    watcher.line(json!({"type": MARKED, "chain": chain}).to_string());
}

/// the `audit-error` frame refusing a request of `kind`: the end of its
/// asker's wait
pub fn refusal(kind: Refused, detail: String) -> Value {
    serde_json::to_value(Event::Error(Failure { kind, detail })).unwrap_or(Value::Null)
}

/// the kind of request an input names by its `type`, parsed or not
fn refused_kind(payload: &Value) -> Option<Refused> {
    match payload.get("type").and_then(Value::as_str)? {
        "audit-query" => Some(Refused::Query),
        "audit-follow" => Some(Refused::Follow),
        "audit-verify" => Some(Refused::Verify),
        "audit-notified" => Some(Refused::Notified),
        "audit-seen" => Some(Refused::Seen),
        "audit-nano" => Some(Refused::Nano),
        _ => None,
    }
}

/// a query's or a verify's answer, to the watcher that asked; one the log
/// can't answer gets an `audit-error`. An `audit-seen` raises the mark, and
/// every watcher hears of it
fn answer(watcher: &Option<Events>, log: &mut Log, line: &str) {
    let Some(watcher) = watcher else {
        return;
    };
    let Ok(asked) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let Some(client) = asked.get("client").and_then(Value::as_u64) else {
        return;
    };
    let Ok(input) = serde_json::from_value::<Input>(asked["input"].clone()) else {
        return;
    };
    let kind = match &input {
        Input::Query(_) => Refused::Query,
        Input::Follow(_) => Refused::Follow,
        Input::Verify(_) => Refused::Verify,
        Input::Notified(_) => Refused::Notified,
        Input::Nano(_) => Refused::Nano,
        Input::Seen(seen) => {
            match log.mark_seen(seen.seq) {
                Ok(_) => mark_to(watcher, log),
                Err(err) => {
                    let frame = refusal(Refused::Seen, format!("can't write the seen mark: {err}"));
                    watcher.line(
                        json!({"type": ANSWER, "client": client, "frame": frame}).to_string(),
                    );
                }
            }
            return;
        }
    };
    let frame = match log.answer(&input) {
        Ok(Some(frame)) => frame,
        Ok(None) => return,
        Err(err) => refusal(kind, format!("can't read the audit log: {err}")),
    };
    watcher.line(json!({"type": ANSWER, "client": client, "frame": frame}).to_string());
}

/// the audit session's instance: the keeper's, no process of its own
pub struct AuditSession {
    log: AuditLog,
    session: String,
}

impl AuditSession {
    /// the session's output from now on is the keeper's answers and appends
    pub fn start(log: &AuditLog, events: Events) -> Self {
        let session = events.session().to_owned();
        log.send(Job::Watch(events));
        Self {
            log: log.clone(),
            session,
        }
    }
}

impl Instance for AuditSession {
    fn send(&mut self, line: String) {
        self.log.send(Job::Input(line));
    }

    fn close(&mut self) {
        self.log.send(Job::Unwatch(self.session.clone()));
    }

    fn kill(&mut self) {
        self.log.send(Job::Unwatch(self.session.clone()));
    }
}

/// an audit session's runtime: the snapshot to whoever joins, each
/// watcher's one live follow, and the keeper's frames to whom they are for
#[derive(Debug)]
pub struct AuditRuntime {
    log: AuditLog,
    follows: BTreeMap<ClientId, Filter>,
    /// every watcher, followers or not: a notable entry reaches each
    watchers: BTreeSet<ClientId>,
    /// the chain of the newest frame the keeper sent through here: it is
    /// built from the live log, so it is never behind the keeper's cache
    latest: Option<Chain>,
}

fn head_seq(chain: &Chain) -> u64 {
    chain.head.as_ref().map_or(0, |head| head.seq)
}

/// the chain a snapshot carries: the newest frame's when there is one,
/// since every append sends a frame built from the live log, so it is at
/// least as fresh as the cache (and after a real cut back it is the truth,
/// whether it is above or below the cache); else the cache's
fn fresher(latest: Option<&Chain>, cached: Chain) -> Chain {
    match latest {
        Some(latest) => {
            if head_seq(latest) != head_seq(&cached) {
                tracing::warn!(
                    "the audit keeper's cached chain is at head {}, but the newest frame sent \
                     is at {}: the snapshot uses the frame's",
                    head_seq(&cached),
                    head_seq(latest)
                );
            }
            latest.clone()
        }
        None => cached,
    }
}

impl AuditRuntime {
    pub fn new(log: AuditLog) -> Self {
        Self {
            log,
            follows: BTreeMap::new(),
            watchers: BTreeSet::new(),
            latest: None,
        }
    }

    /// take in the chain of a frame on its way to the watchers; one with a
    /// head below the last frame's is logged (frames leave the keeper in
    /// order, so it should not happen)
    fn note(&mut self, chain: &Chain, frame: &str) {
        if let Some(last) = &self.latest {
            if head_seq(chain) < head_seq(last) {
                tracing::warn!(
                    "an audit {frame} frame carries head {}, below the {} sent before it",
                    head_seq(chain),
                    head_seq(last)
                );
            }
        }
        tracing::debug!("audit {frame} frame: head {}", head_seq(chain));
        self.latest = Some(Chain {
            nano_seq: None,
            ..chain.clone()
        });
    }

    /// the `audit` frame for `watcher`: the chain, with its `nano_seq` when
    /// its attach named a `client_id`; no entries. The keeper's cached
    /// chain can lag its live log, so the newest frame sent is used when
    /// there is one (see `fresher`)
    fn snapshot(&mut self, watcher: ClientId) -> Value {
        let cached = self.log.chain();
        let base = fresher(self.latest.as_ref(), cached);
        tracing::debug!("audit snapshot: head {}", head_seq(&base));
        let chain = Chain {
            nano_seq: self.log.nano_seq(watcher),
            ..base
        };
        serde_json::to_value(Event::Snapshot(Snapshot { chain })).unwrap_or(Value::Null)
    }
}

impl Runtime for AuditRuntime {
    fn output(&mut self, payload: Value) -> Outcome {
        let mut deliveries = Vec::new();
        match payload.get("type").and_then(Value::as_str) {
            Some(ANSWER) => {
                if let (Some(client), Some(frame)) =
                    (payload["client"].as_u64(), payload.get("frame"))
                {
                    if let Ok(chain) = serde_json::from_value::<Chain>(frame["chain"].clone()) {
                        self.note(&chain, "answer");
                    }
                    deliveries.push(Delivery {
                        to: Route::Only(client),
                        payload: frame.clone(),
                    });
                }
            }
            Some(MARKED) => {
                let chain = serde_json::from_value::<Chain>(payload["chain"].clone())
                    .unwrap_or_else(|_| self.log.chain());
                self.note(&chain, "seen");
                if let Ok(payload) = serde_json::to_value(Event::Seen(Marked { chain })) {
                    deliveries.push(Delivery {
                        to: Route::All,
                        payload,
                    });
                }
            }
            Some(APPENDED) => {
                let entries = payload["entries"].as_array().cloned().unwrap_or_default();
                let chain = serde_json::from_value::<Chain>(payload["chain"].clone())
                    .unwrap_or_else(|_| self.log.chain());
                self.note(&chain, "appended");
                let notable = entries.iter().any(log::is_notable);
                for client in &self.watchers {
                    let filter = self.follows.get(client);
                    let passing: Vec<Value> = entries
                        .iter()
                        .filter(|entry| filter.is_some_and(|filter| filter.matches(entry)))
                        .cloned()
                        .collect();
                    // a notable entry its follow misses (or no follow):
                    // the bare frame, so its badge stays true
                    if passing.is_empty() && !notable {
                        continue;
                    }
                    let frame = Event::Appended(Appended {
                        entries: passing,
                        chain: chain.clone(),
                    });
                    if let Ok(payload) = serde_json::to_value(frame) {
                        deliveries.push(Delivery {
                            to: Route::Only(*client),
                            payload,
                        });
                    }
                }
            }
            _ => {}
        }
        Outcome {
            deliveries,
            to_instance: vec![],
        }
    }

    fn input(&mut self, from: ClientId, payload: &Value) -> Result<Forward, String> {
        // a request of a known kind that is refused gets an `audit-error`, to
        // its asker alone (mitp 5.16.0); anything else is the wire's `error`
        let refuse = |kind: Refused, detail: String| Forward {
            line: None,
            resolved: None,
            deliveries: vec![Delivery {
                to: Route::Only(from),
                payload: refusal(kind, detail),
            }],
        };
        let input = match serde_json::from_value::<Input>(payload.clone()) {
            Ok(input) => input,
            Err(err) => {
                let detail = format!("a request the audit session can't read: {err}");
                return match refused_kind(payload) {
                    Some(kind) => Ok(refuse(kind, detail)),
                    None => Err(format!(
                        "an audit session takes audit-query, audit-follow, audit-verify, \
                     audit-notified, audit-seen or audit-nano: {err}"
                    )),
                };
            }
        };
        let line = match input {
            Input::Follow(follow) => {
                self.watchers.insert(from);
                self.follows.insert(from, follow.filter);
                None
            }
            Input::Verify(verify) if verify.seqs.len() > SEQS_CAP => {
                return Ok(refuse(
                    Refused::Verify,
                    format!(
                        "an audit-verify asks for {} seqs: at most {SEQS_CAP} at once",
                        verify.seqs.len()
                    ),
                ));
            }
            Input::Query(_) | Input::Verify(_) | Input::Seen(_) => {
                Some(json!({"client": from, "input": payload}).to_string())
            }
            // the hub resolves it (sessions, asks, mail): one that reaches
            // here has nothing to resolve it by
            Input::Notified(_) => {
                return Ok(refuse(
                    Refused::Notified,
                    "this harness can't resolve a notification here".into(),
                ));
            }
            // the hub checks it and names its sender: likewise
            Input::Nano(_) => {
                return Ok(refuse(
                    Refused::Nano,
                    "this harness can't take nanoagent entries here".into(),
                ));
            }
        };
        Ok(Forward {
            line,
            resolved: None,
            deliveries: vec![],
        })
    }

    fn attached(&mut self, watcher: ClientId) -> Catchup {
        self.watchers.insert(watcher);
        Catchup {
            to_watcher: vec![self.snapshot(watcher)],
            to_instance: vec![],
        }
    }

    fn detached(&mut self, watcher: ClientId) -> Vec<String> {
        self.follows.remove(&watcher);
        self.watchers.remove(&watcher);
        self.log.name_client(watcher, None);
        vec![]
    }

    fn started(&mut self, starter: ClientId) -> Vec<Delivery> {
        self.watchers.insert(starter);
        vec![Delivery {
            to: Route::Only(starter),
            payload: self.snapshot(starter),
        }]
    }
}

pub mod nano;

#[cfg(test)]
mod tests;
