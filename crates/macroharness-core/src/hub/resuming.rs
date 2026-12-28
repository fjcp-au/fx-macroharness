//! The hub's side of resuming work after a relaunch (design: the suite's design repo's
//! `docs/resume-after-relaunch-design.md`; wire: fx-microprotocol's
//! `docs/resume-queue.md`).
//!
//! - **The book:** `Remembered.agents`, kept current as agents start, end and
//!   move between idle and not idle (`book_sync`, `book_gone`); a shutdown
//!   leaves it as it is, so a crash and a quit look the same to the next
//!   harness
//! - **The queue:** built once at start from the book (the mid-turn agents)
//!   and the microspaces' standing agents, and paced by `resume_tick`: while
//!   the pacer holds (`hub::pacing`, any policy but `off`), as many cut-off
//!   agents as its free slots (a warm agent held for a slot goes first, and
//!   an agent started and not yet in a turn counts once), and nothing at 0
//!   slots; under `off`, all of them at once (151620); nothing while a
//!   window is rejected, or while the Mac is hot (thermal pressure heavy or
//!   above, held for `load`: `hub::thermal`); standing agents first and idle
//!   ones at no cost
//! - **The line:** a resumed agent that was cut off is given a short, neutral
//!   `line` at its first prompt, with the origin `harness`; the note that says
//!   what the cut left unknown is MICA's (it writes it whenever it starts a
//!   turn on a cut-off conversation), so there is never a second one
//! - **File agents resume too:** as any agent, in an agent session on its
//!   conversation (MICA finds its file in its package), and the agent cap
//!   counts it as any other (one kind of agent, 084222)
//! - **The human's side:** the `resume` session (`macroharness_sessions::resume`)
//!   shows the whole queue as it changes, and takes `resume-pause`,
//!   `resume-go` and `resume-skip`
//! - **The report:** one line in the run log per relaunch, when the queue has
//!   settled: who was resumed, and who was held, skipped or failed; a
//!   relaunch with nothing to resume writes one with empty lists (but not
//!   with `resume = "off"`, which looks for nothing)
//! - **Started for mail first:** a queued entry whose agent waiting mail
//!   starts before the queue does (the queue held, say) stays in the queue,
//!   starting, as the queue's own start would: it is recorded as resumed,
//!   and given the human's queued lines and the carry-on (`resume_adopt`)
//! - **The book at start:** `resume_begin` logs how many agents the book
//!   holds and how many are mid-turn, and each mid-turn or stopped one it
//!   doesn't queue, with its state, stop and time, before it makes them idle
//! - **Queued lines:** the lines the human queued for an agent are kept in the
//!   book (`queued`), and a relaunch resumes the agent and sends them, as
//!   his, ahead of the carry-on; except a held one (its age, a crash loop, a
//!   lock), which keeps them only for the relaunch that lists it
//! - **The Claude account** (`accounts.rs`): when the active one changes,
//!   the agents held by a `claude-subscription` limit are tried as a
//!   `resume-go` tries them, unless the new account's figures are rejected
//!   with a reset ahead; and only the active account's figures count
//! - **A limit of another account:** a held agent whose limit notice names
//!   a Claude account other than the active one (a core still on the old
//!   account until its next turn) is queued at once, when held and on each
//!   tick, while the active account's own figure isn't rejected; no sooner
//!   than `RETRY_AFTER` after a try that was limited again. A notice with no
//!   account (an older MICA) waits for its reset, as before; on the hub's
//!   first read of the account record too (`account_first_read`)
//! - **Extra usage, and an early lift:** a figure with extra usage open
//!   (`pacer::overage_open`) rejects nothing, in the queue's hold, the
//!   probes and the timed try alike; a held entry whose window limit is the
//!   active account's is queued on the tick its source's figures, all
//!   observed since it was held, no longer reject, no sooner than its floor
//!   (`resume_lifted`)
//! - **A try that did nothing** (no turn run by `starting_limit`): queued
//!   again when the active account has changed since the try, or the reset
//!   has passed; otherwise held again, with `retry_at` and the floor, as a
//!   try limited again is, so it is not tried in a loop
//! - **The mail probe:** a mail nudge to a limited agent at its prompt goes
//!   through as a probe, at most once per `RETRY_AFTER`, unless the limit is
//!   another account's or its figure is rejected with a reset ahead
//!   (`limit_probe`)
//! - **A stale rejected figure** (044714: one observed more than
//!   `RETRY_AFTER` ago) refuses no probe: figures refresh only on a request,
//!   and none runs while every agent is held
//!   - at most one such probe per `RETRY_AFTER` across the queue
//!     (`stale_probe_at`), taking a pacer slot even while it is Stopped
//!     (`pace_admit_as`)
//!   - with no mail, the queue's check probes one held agent itself
//!     (`resume_stale_probe`): the coordinator's first, then the grant's
//!     rank order; the probe is a try (`resume_try`), the failed turn sent
//!     again
//!   - a probe still refused brings a fresh figure, which refuses the next
//! - **The log:** each queue decision on a limited agent's entry (held,
//!   queued, why not, tried, probed) is a line of the harness's log, once
//!   while it holds (`Item::say`), with no figures
//! - **Running shells** (122005: the toolbox holds them): the agent's
//!   package lists the ones it reruns at every start (`shells.json`, read
//!   by `package_shells`); maha neither books nor starts them. An agent
//!   not stopped with some is queued for them, keeping the `why` it has
//!   for another reason, else `shells`; the entry shows them
//!   (`Item::shells`)
//!   - **Its age** is the book's `alive` (how long the harness was down),
//!     for a cut's hold too; a book with no `alive` falls back to `changed`
//!   - **Not queued** (a skip, a hold for itself, resume off): the entry is
//!     forgotten (`forgotten_for_shells`), as one that ended idle is, so no
//!     later relaunch starts it for its shells; its mail still starts it,
//!     as the human can, and its toolbox reruns them
//!   - **A crash loop is kept:** held (for its cuts, its age or a lock), it
//!     stays in the book,
//!     idle with its cuts, so every relaunch queues it for its shells and
//!     holds it again (`crash_loop`), until a turn it finishes clears them
//!   - **The book's own `shells`** (an older harness's) go to the packages
//!     first (`shells_import`)

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use microprotocol::agents::AgentState;
use microprotocol::limits::LimitNotice;
use microprotocol::resume::{
    Entry, EntryState, Event, Go, HoldReason, Input, Pace, QueueState, RememberedAgent,
    RememberedShell, Skip, Target, Why,
};
use microprotocol::shell_link::{ShellsFile, SHELLS_FILE};
use microprotocol::ui_events::{UsageLimits, USAGE_SOURCE_CLAUDE_SUBSCRIPTION};
use microprotocol_util::claude_accounts::shown;
use microprotocol_util::clock::{parse_stamp, LocalTime};
use serde_json::{json, Value};

use super::auditing::ResumeEntry;
use super::pacing::pacer::overage_open;
use super::pacing::{provider_of, spends_subscription};
use super::{Hub, Remembered, Session, Spawned};
use macroharness_prompts::idle::{Source, HARNESS_CLIENT};
use macroharness_sessions::agent;
use macroharness_sessions::resume as session;
use macroharness_sessions::resume::Snapshot;
use macroharness_spaces::config::Resume;
use macroharness_spaces::{agents, conversations, files};
use macroharness_wire::kind::{Delivery, Route};
use macroharness_wire::wire::{EndReason, SessionId};

/// the line a cut-off agent gets at its first prompt
pub(super) const CARRY_ON: &str = "Carry on with what you were doing.";

/// a cut older than this is listed, not started
const AGE_LIMIT: i64 = 86_400;

/// how often the book's `alive` is stamped
const ALIVE_EVERY: Duration = Duration::from_secs(60);

/// an agent cut off again after this many resumes, with no finished turn
/// between, is held (the design's "cut off twice running")
const CRASH_LOOP_CUTS: u32 = 1;

/// a remembered agent whose state last changed longer ago than this is
/// forgotten at start
const FORGET_AFTER: i64 = 7 * 86_400;

/// how often the queue looks at the usage, the locks and the caps
const CHECK_EVERY: Duration = Duration::from_secs(3);

/// a limited agent's window is tried this long after its reset, in seconds
const LIFT_GRACE: i64 = 60;

/// a limited agent whose try was rejected again is tried again after this,
/// in seconds, while its window has a reset (a reset already past)
const RETRY_AFTER: i64 = 600;

/// how a source's current figures stand on a probe
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rejection {
    /// none is rejected with a reset ahead
    None,
    /// one is, observed within `RETRY_AFTER`: it refuses
    Fresh,
    /// every one that is was observed longer ago: one probe may go
    Stale,
}

/// the figure, or one of its windows, is rejected with a reset ahead (a
/// window with no reset of its own goes by its figure's); never while its
/// extra usage is open (`overage_open`)
fn rejects_ahead(limits: &UsageLimits, epoch: i64) -> bool {
    if overage_open(limits) {
        return false;
    }
    let rejects = |status: Option<&str>, resets_at: Option<i64>| {
        status == Some("rejected") && resets_at.is_some_and(|at| at > epoch)
    };
    rejects(limits.status.as_deref(), limits.resets_at)
        || limits.windows.iter().any(|window| {
            rejects(window.status.as_deref(), window.resets_at.or(limits.resets_at))
        })
}

/// how `figures` stand on a probe at `epoch`
fn rejection(figures: &[UsageLimits], epoch: i64) -> Rejection {
    let rejecting: Vec<&UsageLimits> = figures
        .iter()
        .filter(|limits| rejects_ahead(limits, epoch))
        .collect();
    if rejecting.is_empty() {
        Rejection::None
    } else if rejecting
        .iter()
        .any(|limits| limits.observed_at >= epoch - RETRY_AFTER)
    {
        Rejection::Fresh
    } else {
        Rejection::Stale
    }
}

/// what the pacing reads of the account and the machine: the usage figures,
/// and the Mac's heat (`hub::thermal`; the load average holds nothing since
/// 151620, but the heat does: at heavy every process runs throttled)
pub trait Gauge: Send {
    /// the account's shared usage figures (`usage-limits.json` in the state
    /// directory), by source
    fn usage(&self, state_dir: &Path) -> Vec<UsageLimits>;

    /// macOS's thermal pressure level, 0 (nominal) to 4 (sleeping); none
    /// when it can't be read
    fn thermal_level(&self) -> Option<u8> {
        None
    }

    /// the whole Mac's power draw, in watts; none when it can't be read
    fn watts(&self) -> Option<f64> {
        None
    }

    /// the battery's charge and whether the Mac is on mains power; none
    /// for a Mac with no battery, or when it can't be read
    fn battery(&self) -> Option<super::keepawake::Battery> {
        None
    }

    /// take (`true`) or let go (`false`) the one assertion that keeps the Mac
    /// from sleeping while idle (`hub::keepawake`); an error says why it was
    /// refused
    fn awake(&self, _hold: bool) -> Result<(), String> {
        Ok(())
    }
}

/// the real thing: the shared file
pub struct SystemGauge;

impl Gauge for SystemGauge {
    fn usage(&self, state_dir: &Path) -> Vec<UsageLimits> {
        super::accounts::read_limits(&state_dir.join(super::accounts::LIMITS_FILE))
    }

    fn thermal_level(&self) -> Option<u8> {
        super::thermal::system_level()
    }

    fn battery(&self) -> Option<super::keepawake::Battery> {
        super::keepawake::system_battery()
    }

    fn awake(&self, hold: bool) -> Result<(), String> {
        super::keepawake::system_awake(hold)
    }

    fn watts(&self) -> Option<f64> {
        super::thermal::system_watts()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Queued,
    Starting,
    Held,
    Skipped,
    Failed,
}

/// one conversation in the queue
#[derive(Debug, Clone)]
struct Item {
    microspace: String,
    stamp: String,
    /// the conversation's directory name
    id: String,
    name: String,
    address: Option<String>,
    why: Why,
    /// its turn was cut off: it gets the line
    cut: bool,
    /// the lines the human had queued for it, sent first, as his
    queued: Vec<String>,
    phase: Phase,
    /// with `Held`, why
    reason: Option<HoldReason>,
    /// with `Failed`, why
    detail: Option<String>,
    since: Option<String>,
    /// a started, cut-off agent has been seen running its turn
    busy: bool,
    /// a started limited agent waiting at an approval or a question (the
    /// cold gate): it spends nothing there, so it keeps no pacing place
    gated: bool,
    started: Option<Instant>,
    /// a limited agent's: when its window resets (epoch seconds)
    resets_at: Option<i64>,
    /// a limited agent's: when it is next tried by itself (epoch seconds);
    /// none, only the human's go (credit, a cap)
    retry_at: Option<i64>,
    /// a limited agent's: the Claude account its subscription limit was hit
    /// on, as its notice says (none: not said, or not a subscription's)
    account: Option<String>,
    /// a limited agent's: not queued for another account's limit before
    /// this (epoch seconds), after a try that was limited again
    floor: Option<i64>,
    /// a limited agent's: the active account when its last try was sent
    tried_on: Option<String>,
    /// a limited agent's: the last queue decision written to the harness's
    /// log (`Item::say`), so a decision that holds is written once
    said: Option<String>,
    /// a limited agent's try held for a pacer slot (the entry stays
    /// `Queued`, and the pump passes it by); the grant sends the try
    pace_held: bool,
    /// when it last turned `Held` (epoch seconds; none before): a figure
    /// observed before then can't lift its limit (`resume_lifted`)
    held_at: Option<i64>,
    /// a limited agent's: it has been seen working since its limit was listed
    /// (it leaves when that turn ends answered)
    worked: bool,
    /// a limit was told again since the turn began: it ended limited
    retold: bool,
    /// its agent is seen working now
    in_turn: bool,
    /// first held because another process has its conversation: it leaves
    /// once that has lasted `starting_limit` (that agent runs already)
    locked_since: Option<Instant>,
    /// the shells its package reruns at its start (`package_shells`), shown
    shells: Vec<RememberedShell>,
    /// the provider it last ran on, and whether that spends the
    /// subscription (`usage_limits`; none counts as on it): a rejected
    /// subscription window holds only an entry that does (104857)
    provider: Option<String>,
    usage_limits: Option<bool>,
}

impl Item {
    /// a rejected subscription window holds this entry
    fn spends(&self) -> bool {
        spends_subscription(self.usage_limits)
    }

    /// what it runs on, for the line that says why it waits
    fn provider_words(&self, account: Option<&str>) -> String {
        match (self.provider.as_deref(), self.spends()) {
            (None, _) => "provider not recorded, so counted as on the subscription".to_owned(),
            (Some(provider), true) => match account {
                Some(account) => format!("it runs on provider {provider}, which spends account {account}"),
                None => format!("it runs on provider {provider}, which spends the subscription"),
            },
            (Some(provider), false) => format!("it runs on provider {provider}"),
        }
    }

    fn is(&self, target: &Target) -> bool {
        self.microspace == target.microspace && self.stamp == target.stamp
    }

    fn label(&self) -> String {
        self.address
            .clone()
            .unwrap_or_else(|| format!("{}/{}", self.microspace, self.stamp))
    }

    fn hold(&mut self, reason: HoldReason) {
        self.phase = Phase::Held;
        self.reason = Some(reason);
        self.held_at = Some(LocalTime::now().epoch);
    }

    /// a queue decision on a limited agent's entry, written to the harness's
    /// log when it differs from the last one: what and why, never a figure
    fn say(&mut self, what: &str) {
        if self.said.as_deref() == Some(what) {
            return;
        }
        resume_note(&format!("resume: {}: {what}", self.label()));
        self.said = Some(what.to_owned());
    }

    /// a queue event (a try, a probe), written to the harness's log each time
    fn tell(&mut self, what: &str) {
        self.said = None;
        self.say(what);
    }

    fn fail(&mut self, detail: String) {
        self.phase = Phase::Failed;
        self.reason = None;
        self.detail = Some(detail);
    }
}

/// a `resume:` line, written to the harness's log; under test it is also kept,
/// for `take_resume_notes` (maha has no log capture)
fn resume_note(line: &str) {
    tracing::info!("{line}");
    #[cfg(test)]
    NOTES.lock().expect("the notes").push(line.to_owned());
}

#[cfg(test)]
static NOTES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// the `resume:` lines written since the last call (tests)
#[cfg(test)]
pub(super) fn take_resume_notes() -> Vec<String> {
    std::mem::take(&mut *NOTES.lock().expect("the notes"))
}

/// whether the queue's `hold` lets this entry start: a limited entry's own
/// limit is its entry's hold, and a full subscription window holds only an
/// entry that spends the subscription, the heat still holding the rest
fn opens(item: &Item, hold: Option<HoldReason>, hot: bool) -> bool {
    match hold {
        None => true,
        Some(HoldReason::Rejected) => item.why == Why::Limited || (!item.spends() && !hot),
        Some(_) => false,
    }
}

/// a hold's name on the wire
fn hold_name(hold: HoldReason) -> String {
    serde_json::to_value(hold)
        .ok()
        .and_then(|name| name.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// what the queue is doing, as a whole
struct Status {
    state: QueueState,
    reason: Option<HoldReason>,
    resets_at: Option<i64>,
    pace: Option<Pace>,
}

/// the hub's resume state
pub(super) struct Resuming {
    /// the latest snapshot, for a watcher that joins
    pub cell: Snapshot,
    /// the harness is shutting down: the book and the queue stay as they are
    pub frozen: bool,
    items: Vec<Item>,
    paused: bool,
    /// `resume = "ask"`, until `resume-go`
    ask: bool,
    /// something changed since the last look
    pub dirty: bool,
    next_check: Option<Instant>,
    /// the report entry was written
    reported: bool,
    /// the agents seen running a turn: when one is next idle, its cuts are
    /// zeroed
    seen_busy: BTreeSet<(String, String)>,
    /// the agents started by the queue (microspace, stamp), for the report
    resumed: Vec<(String, String)>,
    /// the stops of agents whose last watcher left, not yet written: when
    /// each is due, and the agent (microspace, stamp)
    late_stops: Vec<(Instant, String, String)>,
    /// the late stops written, each with when and the entry as it was: a
    /// shutdown soon after puts them back (a quit slower than the grace)
    written_stops: Vec<(Instant, RememberedAgent)>,
    /// how the queue was set up, for the report
    mode: Resume,
    /// when the last stale-rejected probe went (epoch seconds): one per
    /// `RETRY_AFTER` across the queue
    stale_probe_at: Option<i64>,
    /// the queue's state as last written to the log (`resume_queue_line`)
    queue_said: Option<String>,
    /// when the book's `alive` is next stamped: first at the hub's start
    alive_at: Instant,
}

impl Default for Resuming {
    fn default() -> Self {
        let cell = Snapshot::default();
        cell.set(serde_json::to_value(Event::empty()).expect("plain data"));
        Self {
            cell,
            frozen: false,
            written_stops: Vec::new(),
            items: Vec::new(),
            paused: false,
            ask: false,
            dirty: false,
            next_check: None,
            reported: true,
            seen_busy: BTreeSet::new(),
            resumed: Vec::new(),
            late_stops: Vec::new(),
            mode: Resume::default(),
            stale_probe_at: None,
            queue_said: None,
            alive_at: Instant::now(),
        }
    }
}

/// a state that is a turn at work (or stopped at a gate in one)
pub(super) fn mid_turn(state: AgentState) -> bool {
    matches!(
        state,
        AgentState::Working | AgentState::Approval | AgentState::Waiting
    )
}

/// `skipped_why`'s for an agent with no reason to start
pub(super) const IDLE_WHY: &str = "idle, not standing or kept awake, and no shells";

/// why resume did not queue a book entry, for the harness's log; `off`,
/// whether resume is off; `stop`, whether a Stop is pending for it (011503)
pub(super) fn skipped_why(entry: &RememberedAgent, off: bool, stop: bool) -> &'static str {
    if off {
        "resume is off"
    } else if entry.stopped || stop {
        "stopped"
    } else if mid_turn(entry.state) || !entry.queued.is_empty() {
        "cut off, but its microspace or package was not found"
    } else if !entry.shells.is_empty() {
        "it held shells, but its microspace or package was not found"
    } else {
        IDLE_WHY
    }
}

/// the book's entries left out of `book` as too old to keep, and not queued
/// either (a standing or kept-awake one is queued whatever its entry), as
/// `microspace/stamp`, for the harness's log (011503)
pub(super) fn forgotten_unlisted(
    all: &[RememberedAgent],
    book: &[RememberedAgent],
    listed: impl Fn(&RememberedAgent) -> bool,
) -> Vec<String> {
    all.iter()
        .filter(|entry| {
            !book
                .iter()
                .any(|kept| kept.microspace == entry.microspace && kept.stamp == entry.stamp)
        })
        .filter(|entry| !listed(entry))
        .map(|entry| format!("{}/{}", entry.microspace, entry.stamp))
        .collect()
}

/// the log's lines for the entries too old to keep and not queued
/// (`forgotten_unlisted`): one agent a line (154835)
pub(super) fn week_old_lines(old: &[String]) -> Vec<String> {
    old.iter()
        .map(|agent| {
            format!("resume: not queued, unchanged for a week (or never dated) and no shells: {agent}")
        })
        .collect()
}

/// the state a session's summary names
pub(super) fn state_of(live: &Session) -> Option<AgentState> {
    let summary = agent_summary(live)?;
    serde_json::from_value(summary.get("state")?.clone()).ok()
}

/// the conversation (by stamp) of an agent session: as MICA announced it, else
/// the one it was started on; a file's view has none
pub(super) fn stamp_of(live: &Session) -> Option<String> {
    if live.viewing.is_some() {
        return None;
    }
    let announced = agent_summary(live)
        .and_then(|summary| summary["conversation"].as_str().map(str::to_owned));
    let conversation = announced.or_else(|| live.conversation.clone())?;
    Some(conversations::stamp(&conversation).to_owned())
}

/// what MICA last said of itself, in the session's summary (a view runs no
/// MICA, so has none)
fn agent_summary(live: &Session) -> Option<Value> {
    if live.viewing.is_some() {
        return None;
    }
    live.runtime.summary()
}

/// an aware local time (`2026-11-20 09:09:00+11:00`) as epoch seconds
pub(super) fn epoch_of(aware: &str) -> Option<i64> {
    let day = aware.get(..10)?;
    let time = aware.get(11..19)?.replace(':', "");
    let zone = aware.get(19..)?.replace(':', "");
    parse_stamp(&format!("{day}-{time}{zone}"))
}

/// an entry held for its own sake (its age, a crash loop, a lock), not for
/// the queue's (ask, a rejected window, the pacer) or a full microspace
fn held_for_itself(item: &Item) -> bool {
    item.phase == Phase::Held
        && matches!(
            item.reason,
            Some(HoldReason::Age | HoldReason::CrashLoop | HoldReason::Locked)
        )
}

/// a try held for a pacer slot whose entry left the queue: where its agent
/// is, to find the session the pacer holds
struct Held {
    microspace: String,
    stamp: String,
}

/// a leaving entry's hold for a slot, taken
fn held_of(item: &mut Item) -> Option<Held> {
    std::mem::take(&mut item.pace_held).then(|| Held {
        microspace: item.microspace.clone(),
        stamp: item.stamp.clone(),
    })
}

/// a held entry's book entry, once it is listed: idle, with nothing queued,
/// so no later relaunch lists it again; its cuts stay, so a crash loop
/// resumed by hand that is cut again is held again (one with shells is
/// forgotten after, but for a crash loop: `forgotten_for_shells`)
fn settle(entry: &mut RememberedAgent) {
    if mid_turn(entry.state) {
        entry.state = AgentState::Idle;
    }
    entry.queued.clear();
}

/// whether an entry not resumed is forgotten: one whose package lists
/// `shells`, which it reruns at every start, else every relaunch would
/// queue it for them (an older harness dropped them from the book). It is
/// forgotten as an agent that ended idle is, so its mail still starts it;
/// one still owed an import (`shells_import`) is kept, for the next start,
/// and so is a crash loop (its cuts kept, whatever held it: age, a lock),
/// to be held again (`crash_loop`)
fn forgotten_for_shells(entry: &RememberedAgent, shells: bool) -> bool {
    shells && entry.shells.is_empty() && entry.cuts < CRASH_LOOP_CUTS
}

/// whether a book entry is a crash loop: cut again after it was carried
/// on (its `cuts`), or such a one held and settled idle, queued again only
/// for its shells (`why` `Shells`): a finished turn clears its cuts
/// (`book_sync`), so an idle entry still with some never finished one
fn crash_loop(entry: &RememberedAgent, why: Why) -> bool {
    entry.cuts >= CRASH_LOOP_CUTS && (mid_turn(entry.state) || why == Why::Shells)
}

/// the shells the package of the agent `stamp` in the microspace at `dir`
/// reruns at its start (`shells.json`, the toolbox's): none for an agent
/// with no package, or a file missing or unreadable
pub(super) fn package_shells(dir: &Path, stamp: &str) -> Vec<RememberedShell> {
    let Some(package) = conversations::package_of(dir, stamp) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(dir.join(package).join(SHELLS_FILE)) else {
        return Vec::new();
    };
    serde_json::from_str::<ShellsFile>(&text)
        .map(|file| {
            file.shells
                .into_iter()
                .map(|shell| RememberedShell {
                    label: shell.label,
                    cwd: shell.cwd,
                    command: shell.command,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// a limited agent's hold: `rejected` until a reset, else `credit` (credit,
/// a cap, a window with no reset given), which only the human's go clears
fn limit_hold(notice: &LimitNotice) -> HoldReason {
    if notice.limit.resets_at.is_some() {
        HoldReason::Rejected
    } else {
        HoldReason::Credit
    }
}

/// a limit's account as a hold says it: `account anthropic2`, with `, not
/// the active one` when it is `other` than the active account; the name as
/// shown (`claude_accounts::shown`: `default` is `anthropic1`)
fn account_words(account: Option<&str>, other: bool) -> String {
    match (account.map(shown), other) {
        (Some(account), true) => format!("account {account}, not the active one"),
        (Some(account), false) => format!("account {account}"),
        (None, _) => "no account named".to_owned(),
    }
}

/// a hold again after a try, as the harness's log says it: what the try
/// did, then what it is held for (the limit, when it lifts, its account):
/// `held again: its try did nothing; its limit: Claude 5-hour window, until
/// 18:20 (account anthropic2, not the active one)` (014120)
pub(super) fn held_again_text(busy: bool, notice: &LimitNotice, other: bool, now: i64) -> String {
    let tried = if busy { "was limited" } else { "did nothing" };
    let what = super::limits::what_text(&notice.limit, now);
    let reset = if notice.limit.resets_at.is_none() { ", no reset given" } else { "" };
    let account = account_words(limit_account(notice).as_deref(), other);
    format!("held again: its try {tried}; its limit: {what}{reset} ({account})")
}

/// the limit is a Claude account's known not to be `active`: what a hold
/// again calls "not the active one"
pub(super) fn limit_off_account(active: Option<&str>, notice: &LimitNotice) -> bool {
    limit_account(notice).is_some_and(|account| super::accounts::known_other(active, &account))
}

/// the Claude account a subscription limit was hit on, as the notice says
/// (an older MICA's says none); none for any other source
fn limit_account(notice: &LimitNotice) -> Option<String> {
    (notice.limit.source.as_deref() == Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION))
        .then(|| notice.limit.account.clone())
        .flatten()
}

fn is_agent(live: &Session) -> bool {
    live.kind == agent::KIND && live.viewing.is_none()
}

/// an agent the book follows: every agent session, its file's or its
/// folder's (a view runs none)
fn is_booked(live: &Session) -> bool {
    is_agent(live)
}

/// the agent session on this agent
fn runs(live: &Session, microspace: &str, stamp: &str) -> bool {
    is_agent(live) && live.location == microspace && stamp_of(live).as_deref() == Some(stamp)
}

/// the microspace an agent's row is kept under: its session's
fn booked_in(live: &Session) -> String {
    live.location.clone()
}

impl Hub {
    /// change the remembered agents, and save them when they differ
    pub(super) fn book_edit(&mut self, edit: impl FnOnce(&mut Vec<RememberedAgent>)) {
        let mut remembered: Remembered = self.remembered.clone();
        edit(&mut remembered.agents);
        self.store(remembered);
    }

    /// the remembered agents follow the live ones: a new one is added, one
    /// that moved between states is stamped, and one that finished a turn
    /// has no cuts; each keeps the lines the human has queued for it (its
    /// shells are its package's, not the book's: 122005). Called after
    /// every message, so it only looks
    pub(super) fn book_sync(&mut self) {
        if self.resuming.frozen || self.settings.anonymous {
            return;
        }
        type Seen = (String, String, AgentState, Vec<String>, Option<String>, Option<bool>);
        let seen: Vec<Seen> = self
            .sessions
            .values()
            .filter(|live| is_booked(live) && live.down.is_none())
            .filter_map(|live| {
                let (provider, limits) = provider_of(live);
                Some((
                    booked_in(live),
                    stamp_of(live)?,
                    state_of(live)?,
                    live.queue.texts(Source::Watcher),
                    provider,
                    limits,
                ))
            })
            .collect();
        if seen.is_empty() {
            return;
        }
        let now = LocalTime::now().ymd_hms_offset();
        let mut book = self.remembered.agents.clone();
        for (microspace, stamp, state, queued, provider, limits) in seen {
            let key = (microspace.clone(), stamp.clone());
            let at = book
                .iter()
                .position(|entry| entry.microspace == microspace && entry.stamp == stamp);
            let entry = match at {
                Some(at) => &mut book[at],
                None => {
                    book.push(RememberedAgent {
                        microspace,
                        stamp,
                        state: AgentState::Unknown,
                        ..Default::default()
                    });
                    book.last_mut().expect("just pushed")
                }
            };
            if entry.state != state || entry.changed.is_none() {
                entry.state = state;
                entry.changed = Some(now.clone());
            }
            entry.stopped = false;
            entry.queued = queued;
            // what it last ran on: kept while its summary says nothing
            if provider.is_some() {
                entry.provider = provider;
                entry.usage_limits = limits;
            }
            if mid_turn(state) {
                self.resuming.seen_busy.insert(key);
            } else if state == AgentState::Idle && self.resuming.seen_busy.remove(&key) {
                entry.cuts = 0;
            }
        }
        if book != self.remembered.agents {
            self.book_edit(|agents| *agents = book);
        }
    }

    /// an agent session is gone: the human's Stop marks it stopped, and his
    /// closing its tab (its last watcher leaving) does so after a grace, but
    /// not when the harness is shut down within it (a quit detaches every
    /// pane, then closes the input); a conversation deleted is forgotten; one whose MICA
    /// exited by itself, mid-turn, stays as it was (a crash), and one that
    /// exited idle is forgotten. A clean exit (`code` 0: `end-agent`, or a
    /// quit typed in MICA) is forgotten whatever the last state: `end-agent`
    /// exits from its turn with no idle title first, and is no cut (a restart
    /// MICA asked for never comes here: `restart-requested` ends it first).
    /// A switch to another agent (`/agent X`) is booked as a stop: the old
    /// agent is kept stopped, and no cut is counted.
    /// A shutdown, and a restart, leave the book as it is
    pub(super) fn book_gone(&mut self, live: &Session, reason: EndReason, code: Option<i32>) {
        if !is_booked(live) {
            return;
        }
        let Some(stamp) = stamp_of(live) else {
            return;
        };
        let state = state_of(live).unwrap_or(AgentState::Unknown);
        self.book_exit(booked_in(live), stamp, state, reason, code);
    }

    /// an agent's end, as `book_gone` books it, for a session gone
    pub(super) fn book_exit(
        &mut self,
        microspace: String,
        stamp: String,
        state: AgentState,
        reason: EndReason,
        code: Option<i32>,
    ) {
        if self.resuming.frozen
            || self.settings.anonymous
            || reason == EndReason::Shutdown
            || reason == EndReason::Restarting
        {
            return;
        }
        self.resuming
            .seen_busy
            .remove(&(microspace.clone(), stamp.clone()));
        if reason == EndReason::LastWatcherLeft {
            let due = Instant::now() + self.settings.quit_grace;
            self.resuming.late_stops.push((due, microspace, stamp));
            return;
        }
        let stopped_at = LocalTime::now().ymd_hms_offset();
        self.book_edit(|book| {
            let Some(at) = book
                .iter()
                .position(|entry| entry.microspace == microspace && entry.stamp == stamp)
            else {
                return;
            };
            match reason {
                EndReason::Stopped | EndReason::Switching => {
                    book[at].stopped = true;
                    book[at].changed = Some(stopped_at);
                    book[at].cuts = 0;
                }
                EndReason::Exited if mid_turn(state) && code != Some(0) => {}
                _ => {
                    book.remove(at);
                }
            }
        });
    }

    /// when the next late stop falls due
    pub(super) fn stops_deadline(&self) -> Option<Instant> {
        if self.resuming.frozen {
            return None;
        }
        self.resuming.late_stops.iter().map(|(at, ..)| *at).min()
    }

    /// the late stops now due are written in the book, unless the agent is
    /// running again (its tab reopened within the grace)
    pub(super) fn stops_tick(&mut self, now: Instant) {
        if self.resuming.frozen || self.resuming.late_stops.is_empty() {
            return;
        }
        let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.resuming.late_stops)
            .into_iter()
            .partition(|(at, ..)| now >= *at);
        self.resuming.late_stops = waiting;
        let due: Vec<(String, String)> = due
            .into_iter()
            .map(|(_, microspace, stamp)| (microspace, stamp))
            .filter(|(microspace, stamp)| {
                !self
                    .sessions
                    .values()
                    .any(|live| runs(live, microspace, stamp))
            })
            .collect();
        if due.is_empty() {
            return;
        }
        let stopped_at = LocalTime::now().ymd_hms_offset();
        let mut was = Vec::new();
        self.book_edit(|book| {
            for entry in book.iter_mut() {
                if due.iter().any(|(microspace, stamp)| {
                    entry.microspace == *microspace && entry.stamp == *stamp
                }) {
                    was.push((now, entry.clone()));
                    entry.stopped = true;
                    entry.changed = Some(stopped_at.clone());
                    entry.cuts = 0;
                }
            }
        });
        self.resuming.written_stops.extend(was);
    }

    /// when the book's `alive` is next stamped: none while frozen or
    /// anonymous
    pub(super) fn alive_deadline(&self) -> Option<Instant> {
        if self.resuming.frozen || self.settings.anonymous {
            return None;
        }
        Some(self.resuming.alive_at)
    }

    /// the book's `alive` is stamped each minute, so a relaunch knows how
    /// long the harness was down (the age hold); never while frozen (a
    /// shutdown) or anonymous
    pub(super) fn alive_tick(&mut self, now: Instant) {
        if self.resuming.frozen || self.settings.anonymous {
            return;
        }
        if now < self.resuming.alive_at {
            return;
        }
        self.resuming.alive_at = now + ALIVE_EVERY;
        let mut remembered = self.remembered.clone();
        remembered.alive = Some(LocalTime::now().ymd_hms_offset());
        self.store(remembered);
    }

    /// the harness is shutting down: the late stops written within
    /// `quit_undo` are put back as they were, since a quit detaches every
    /// pane before it closes the input, and a slow one outlasts the grace;
    /// the mail they held goes with them
    pub(super) fn undo_late_stops(&mut self, now: Instant) {
        let undo = self.settings.quit_undo;
        let recent: Vec<RememberedAgent> = std::mem::take(&mut self.resuming.written_stops)
            .into_iter()
            .filter(|(at, _)| now.saturating_duration_since(*at) <= undo)
            .map(|(_, was)| was)
            .collect();
        if recent.is_empty() || self.settings.anonymous {
            return;
        }
        for was in &recent {
            tracing::info!(
                "{} {}: the quit came soon after its tab closed; left to be resumed",
                was.microspace, was.stamp
            );
            self.mail
                .stopped
                .remove(&(was.microspace.clone(), was.stamp.clone()));
        }
        self.book_edit(|book| {
            for entry in book.iter_mut() {
                if let Some(was) = recent
                    .iter()
                    .find(|was| was.microspace == entry.microspace && was.stamp == entry.stamp)
                {
                    if entry.stopped {
                        *entry = was.clone();
                    }
                }
            }
        });
    }

    /// the queue, built from the book and the standing agents, as the
    /// harness starts
    pub(super) fn resume_begin(&mut self) {
        if self.settings.anonymous {
            return;
        }
        let now = LocalTime::now();
        self.resuming.mode = self.settings.resume;
        // the last harness's last minute, before this one's tick stamps it
        let alive = self.remembered.alive.clone();
        // each microspace of the book moved to packages before any agent
        // there resumes, and before its packages' shells are read
        let spaces: BTreeSet<String> = self
            .remembered
            .agents
            .iter()
            .map(|entry| entry.microspace.clone())
            .collect();
        let mut dirs = BTreeMap::new();
        for space in spaces {
            if let Ok((location, dir)) = self.locate(&space) {
                self.migrate_at(&location, &dir);
                dirs.insert(space, dir);
            }
        }
        // an entry whose microspace folder is gone (one under a group the
        // macrospace no longer has, `_common/...`, say) can never resume:
        // it is logged once, and leaves the book (154835)
        let gone: Vec<RememberedAgent> = self
            .remembered
            .agents
            .iter()
            .filter(|entry| dirs.get(&entry.microspace).is_some_and(|dir| !dir.is_dir()))
            .cloned()
            .collect();
        let is_gone = |entry: &RememberedAgent| {
            gone.iter()
                .any(|was| was.microspace == entry.microspace && was.stamp == entry.stamp)
        };
        // an older harness's shells go to the packages next, before any
        // agent starts and its toolbox reads them
        self.shells_import(&dirs);
        // each agent not stopped carries, for the queue, the shells its
        // package reruns at its start; one with some is kept whatever its
        // `changed`: an idle agent's loop may have run for days (the age
        // hold lists an old one); so is one whose import failed, for the
        // next start to try again
        let book: Vec<RememberedAgent> = self
            .remembered
            .agents
            .iter()
            .filter(|entry| !is_gone(entry))
            .cloned()
            .map(|mut entry| {
                let owed = !entry.shells.is_empty();
                entry.shells = match dirs.get(&entry.microspace) {
                    Some(dir) if !entry.stopped => package_shells(dir, &entry.stamp),
                    _ => Vec::new(),
                };
                (entry, owed)
            })
            .filter(|(entry, owed)| {
                *owed
                    || !entry.shells.is_empty()
                    || entry
                        .changed
                        .as_deref()
                        .and_then(epoch_of)
                        .is_some_and(|at| now.epoch - at < FORGET_AFTER)
            })
            .map(|(entry, _)| entry)
            .collect();
        // what the human stopped stays stopped for mail too: the mail created by
        // the Stop's time (`changed`)
        for entry in book.iter().filter(|entry| entry.stopped) {
            let at = entry
                .changed
                .as_deref()
                .and_then(epoch_of)
                .unwrap_or(now.epoch);
            self.mail
                .stopped
                .insert((entry.microspace.clone(), entry.stamp.clone()), at);
        }
        let items = if self.settings.resume == Resume::Off {
            Vec::new()
        } else {
            self.resume_items(&book, now.epoch, alive.as_deref())
        };
        self.resume_log_book(&book, &items, &gone);
        // an agent that is not queued has nothing to resume next time either;
        // one held for itself (its age, a crash loop, a lock) is listed this
        // once, and is idle in the book after, so the next relaunch lists it
        // no more: the human sees it held, with the reason, here and in the
        // audit trail, and resumes it by hand
        let queued: BTreeSet<(String, String)> = items
            .iter()
            .filter(|item| !held_for_itself(item))
            .map(|item| (item.microspace.clone(), item.stamp.clone()))
            .collect();
        let held: BTreeSet<(String, String)> = items
            .iter()
            .filter(|item| held_for_itself(item))
            .map(|item| (item.microspace.clone(), item.stamp.clone()))
            .collect();
        // one with shells not queued (resume off, a pending stop) is
        // forgotten, as a held one is: no later relaunch starts it for them;
        // a crash loop stays, settled, to be held again
        let mut forgotten = BTreeSet::new();
        let mut book = book;
        for entry in &mut book {
            let key = (entry.microspace.clone(), entry.stamp.clone());
            let shells = !entry.shells.is_empty();
            // the book keeps only what a failed import left (`shells_import`)
            entry.shells = self
                .remembered
                .agents
                .iter()
                .find(|was| was.microspace == entry.microspace && was.stamp == entry.stamp)
                .map(|was| was.shells.clone())
                .unwrap_or_default();
            if queued.contains(&key) {
                continue;
            }
            if held.contains(&key) {
                settle(entry);
            } else {
                if mid_turn(entry.state) {
                    entry.state = AgentState::Idle;
                    entry.cuts = 0;
                }
                entry.queued.clear();
            }
            if forgotten_for_shells(entry, shells) {
                forgotten.insert(key);
            }
        }
        book.retain(|entry| !forgotten.contains(&(entry.microspace.clone(), entry.stamp.clone())));
        self.book_edit(|agents| *agents = book);
        self.resuming.paused = false;
        self.resuming.ask = self.settings.resume == Resume::Ask;
        self.resuming.resumed.clear();
        self.resuming.reported = false;
        if items.is_empty() {
            if self.settings.resume == Resume::Off {
                // nothing was looked for: nothing to say
                self.resuming.reported = true;
            } else {
                // "checked, nothing to do": a row with empty lists
                self.resume_report(&[]);
            }
        }
        self.resuming.items = items;
        self.resuming.dirty = true;
        self.resume_pump(Instant::now());
    }

    /// the book as the queue found it, in the harness's log: its size, its
    /// mid-turn count, and every entry not queued with why, since
    /// `resume_begin` makes them idle next (234044, 011503): a line each,
    /// but the plain idle ones, all on one line; the ones too old to keep
    /// and the ones whose microspace is gone, a line each (154835)
    fn resume_log_book(&self, book: &[RememberedAgent], items: &[Item], gone: &[RememberedAgent]) {
        let mid = book.iter().filter(|entry| mid_turn(entry.state)).count();
        tracing::info!(
            "resume: the book holds {} agents ({} recent), {mid} mid-turn; {} queued",
            self.remembered.agents.len(),
            book.len(),
            items.len()
        );
        let listed = |entry: &RememberedAgent| {
            items
                .iter()
                .any(|item| item.microspace == entry.microspace && item.stamp == entry.stamp)
        };
        let off = self.settings.resume == Resume::Off;
        let mut idle = Vec::new();
        for entry in book.iter().filter(|entry| !listed(entry)) {
            let stop = self.stop_at(&entry.microspace, &entry.stamp).is_some();
            let why = skipped_why(entry, off, stop);
            if why == IDLE_WHY {
                idle.push(format!("{}/{}", entry.microspace, entry.stamp));
                continue;
            }
            tracing::info!(
                "resume: not queued: {}/{}: {:?}, stopped {}, changed {}: {why}",
                entry.microspace,
                entry.stamp,
                entry.state,
                entry.stopped,
                entry.changed.as_deref().unwrap_or("never")
            );
        }
        if !idle.is_empty() {
            tracing::info!("resume: not queued, {IDLE_WHY}: {}", idle.join(", "));
        }
        for entry in gone {
            tracing::info!(
                "resume: not queued, and forgotten: {}/{}: its microspace is gone",
                entry.microspace,
                entry.stamp
            );
        }
        let all: Vec<RememberedAgent> = self
            .remembered
            .agents
            .iter()
            .filter(|entry| {
                !gone
                    .iter()
                    .any(|was| was.microspace == entry.microspace && was.stamp == entry.stamp)
            })
            .cloned()
            .collect();
        let old = forgotten_unlisted(&all, book, listed);
        for line in week_old_lines(&old) {
            tracing::info!("{line}");
        }
    }

    /// an agent's MICA restarted mid-turn: that counts as a cut; whether it
    /// may carry on, which it may not once it is in a crash loop (it
    /// restarted mid-turn before finishing the last turn it carried on)
    pub(super) fn restart_cut(&mut self, microspace: &str, stamp: &str) -> bool {
        if self.resuming.frozen || self.settings.anonymous {
            return true;
        }
        let mut cuts = 0;
        self.book_edit(|book| {
            if let Some(entry) = book
                .iter_mut()
                .find(|entry| entry.microspace == microspace && entry.stamp == stamp)
            {
                cuts = entry.cuts;
                entry.cuts = entry.cuts.saturating_add(1);
            }
        });
        cuts < CRASH_LOOP_CUTS
    }

    /// a held entry is listed once: its book entry is idle from now on, and
    /// forgotten when its package lists `shells`
    fn book_settle(&mut self, microspace: &str, stamp: &str, shells: bool) {
        let found = self.remembered.agents.iter().any(|entry| {
            entry.microspace == microspace
                && entry.stamp == stamp
                && (mid_turn(entry.state) || !entry.queued.is_empty() || shells)
        });
        if found {
            self.book_edit(|book| {
                let Some(at) = book
                    .iter()
                    .position(|entry| entry.microspace == microspace && entry.stamp == stamp)
                else {
                    return;
                };
                settle(&mut book[at]);
                if forgotten_for_shells(&book[at], shells) {
                    book.remove(at);
                }
            });
        }
    }

    /// the standing agents of every microspace, in the configs' order, then
    /// the cut-off ones, the latest active first, then the idle ones with
    /// running shells; any other agent open when the last harness stopped
    /// stays inactive (034624); `alive`, the book's, is when the last
    /// harness last ran
    fn resume_items(&self, book: &[RememberedAgent], now: i64, alive: Option<&str>) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
        // a Stop's, or one stopped after its turn (`hub::stopping`)
        let stopped = |location: &str, stamp: &str| {
            self.stop_at(location, stamp).is_some()
                || book
                    .iter()
                    .any(|a| a.stopped && a.microspace == location && a.stamp == stamp)
        };
        let cut_of = |location: &str, stamp: &str| {
            book.iter()
                .find(|a| !a.stopped && a.microspace == location && a.stamp == stamp)
        };
        for info in self.microspaces() {
            let Ok((location, dir)) = self.locate(&info.location) else {
                continue;
            };
            let convos = self.convos(&location, &dir);
            // any agent the list names, attached to a file or not (maha-13),
            // then every folder agent kept awake (`/stay-awake`)
            let named = agents::standing(&dir)
                .into_iter()
                .filter_map(|name| agents::by_name(&convos, &name));
            for found in named.chain(agents::staying_awake(&convos)) {
                if stopped(&location, &found.stamp)
                    || !seen.insert((location.clone(), found.stamp.clone()))
                {
                    continue;
                }
                let cut = cut_of(&location, &found.stamp);
                items.push(self.resume_item(
                    &location,
                    &convos,
                    &found,
                    Why::Standing,
                    cut,
                    now,
                    alive,
                ));
            }
        }
        let is_cut = |a: &RememberedAgent| mid_turn(a.state) || !a.queued.is_empty();
        let mut cuts: Vec<&RememberedAgent> = book
            .iter()
            .filter(|a| !a.stopped && (is_cut(a) || !a.shells.is_empty()))
            .filter(|a| !seen.contains(&(a.microspace.clone(), a.stamp.clone())))
            .filter(|a| self.stop_at(&a.microspace, &a.stamp).is_none())
            .collect();
        // the cuts, the latest first, one with no time last; then the ones
        // queued only for their shells, in the same order
        cuts.sort_by_key(|a| {
            (
                !is_cut(a),
                std::cmp::Reverse(a.changed.as_deref().and_then(epoch_of).unwrap_or(i64::MIN)),
            )
        });
        for entry in cuts {
            let Some((location, convos, found)) = self.locate_agent(&entry.microspace, &entry.stamp)
            else {
                // moved or gone: nothing to start
                continue;
            };
            seen.insert((location.clone(), found.stamp.clone()));
            let why = if is_cut(entry) { Why::MidTurn } else { Why::Shells };
            items.push(self.resume_item(&location, &convos, &found, why, Some(entry), now, alive));
        }
        items
    }

    /// an agent of `microspace` by its stamp: a folder agent's, else a file
    /// agent's; with its location and conversations' directory
    fn locate_agent(
        &self,
        microspace: &str,
        stamp: &str,
    ) -> Option<(String, std::path::PathBuf, microharness_convos::Entry)> {
        let (location, dir) = self.locate(microspace).ok()?;
        let convos = self.convos(&location, &dir);
        let found = agents::folder_by_stamp(&convos, stamp).or_else(|| agents::file_by_stamp(&convos, stamp))?;
        Some((location, convos, found))
    }

    /// a conversation was renamed: its queue entry takes the new name (an
    /// unnamed one keeps the name `conversations::display_name` gave it)
    pub(super) fn resume_renamed(&mut self, location: &str, stamp: &str, renamed: &str) {
        let short = renamed
            .strip_prefix(stamp)
            .map(|rest| rest.trim_start_matches('-'))
            .unwrap_or_default()
            .to_owned();
        for item in &mut self.resuming.items {
            if item.microspace == location && item.stamp == stamp {
                item.id = renamed.to_owned();
                if !short.is_empty() {
                    item.name = short.clone();
                }
            }
        }
    }

    /// one conversation's entry, with the hold its own state gives it;
    /// `remembered`, its book entry, says whether its turn was cut, what
    /// The human had queued for it and its running shells; `alive`, the book's,
    /// dates a cut or the shells for the age hold
    #[allow(clippy::too_many_arguments)]
    fn resume_item(
        &self,
        location: &str,
        convos: &Path,
        found: &microharness_convos::Entry,
        why: Why,
        remembered: Option<&RememberedAgent>,
        now: i64,
        alive: Option<&str>,
    ) -> Item {
        let cut = remembered.filter(|entry| mid_turn(entry.state));
        let shells = remembered
            .map(|entry| entry.shells.clone())
            .unwrap_or_default();
        let mut item = Item {
            microspace: location.to_owned(),
            stamp: found.stamp.clone(),
            id: found.id.clone(),
            name: conversations::display_name(found),
            address: agents::address_in(convos, &self.code_of(location), &found.stamp),
            why,
            cut: cut.is_some(),
            queued: remembered
                .map(|entry| entry.queued.clone())
                .unwrap_or_default(),
            phase: Phase::Queued,
            reason: None,
            detail: None,
            // a cut's time, else the shells' (the harness's last minute)
            since: cut.and_then(|entry| entry.changed.clone()).or_else(|| {
                alive
                    .filter(|_| !shells.is_empty())
                    .map(str::to_owned)
            }),
            busy: false,
            gated: false,
            started: None,
            resets_at: None,
            retry_at: None,
            account: None,
            floor: None,
            tried_on: None,
            said: None,
            pace_held: false,
            held_at: None,
            worked: false,
            retold: false,
            in_turn: false,
            locked_since: None,
            shells,
            provider: remembered.and_then(|entry| entry.provider.clone()),
            usage_limits: remembered.and_then(|entry| entry.usage_limits),
        };
        if cut.is_some() || !item.shells.is_empty() {
            // how long the harness was down; with no `alive` (the first
            // start after the upgrade), when its state last changed
            let at = alive.and_then(epoch_of).or_else(|| {
                remembered
                    .and_then(|entry| entry.changed.as_deref())
                    .and_then(epoch_of)
            });
            let old = at.is_some_and(|at| now - at > AGE_LIMIT);
            if old && why == Why::Standing && cut.is_none() {
                // a standing agent starts as always, and its toolbox
                // reruns its shells: no age to show
                item.since = None;
            } else if old {
                item.hold(HoldReason::Age);
            } else if remembered.is_some_and(|entry| crash_loop(entry, why)) {
                item.hold(HoldReason::CrashLoop);
            }
        }
        if item.phase == Phase::Queued && found.held {
            item.hold(HoldReason::Locked);
            item.locked_since = Some(Instant::now());
        }
        item
    }

    /// a `limit` event told for the session: its limited entry has not seen
    /// a turn that ended answered
    pub(super) fn resume_limit_told(&mut self, session: &str) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let (Some(stamp), location) = (stamp_of(live), live.location.clone()) else {
            return;
        };
        for item in &mut self.resuming.items {
            if item.why == Why::Limited && item.microspace == location && item.stamp == stamp {
                item.retold = true;
                // a tick that sees it working after this must not clear the
                // flag: this turn's limit is its own (a late tick, 194308)
                item.in_turn = true;
            }
        }
    }

    /// the limited folder agents' entries, as the notices have them: one
    /// is listed when its limit is seen (held `rejected` until its reset, or
    /// `credit` for the human's go), queued when its reset (and a grace) has
    /// passed, held again when its try is rejected, and leaves when its
    /// limit clears or its session ends; whether anything changed
    fn resume_limits(&mut self, now: Instant) -> bool {
        let wanted: Vec<(String, String, SessionId, LimitNotice)> = self
            .limits
            .iter()
            .filter_map(|(session, notice)| {
                let live = self.sessions.get(session).filter(|live| is_agent(live))?;
                let stamp = stamp_of(live)?;
                Some((
                    live.location.clone(),
                    stamp,
                    session.clone(),
                    notice.clone(),
                ))
            })
            .collect();
        if wanted.is_empty()
            && !self
                .resuming
                .items
                .iter()
                .any(|item| item.why == Why::Limited)
        {
            return false;
        }
        let mut changed = false;
        let mut dropped = Vec::new();
        self.resuming.items.retain_mut(|item| {
            let kept = item.why != Why::Limited
                || wanted.iter().any(|(microspace, stamp, ..)| {
                    item.microspace == *microspace && item.stamp == *stamp
                });
            if !kept {
                dropped.extend(held_of(item));
            }
            changed |= !kept;
            kept
        });
        self.resume_close_held(dropped);
        let epoch = LocalTime::now().epoch;
        // a fresh usage figure still rejected, with a reset ahead: a timed
        // try waits for it (read only when a try is due)
        let due = self.resuming.items.iter().any(|item| {
            item.why == Why::Limited
                && item.phase == Phase::Held
                && item.retry_at.is_some_and(|retry| epoch >= retry)
        });
        let figure_reset = if due {
            let (rejected, resets_at) = self.usage_figures(None);
            resets_at.filter(|at| rejected && *at > epoch)
        } else {
            None
        };
        for (microspace, stamp, session, notice) in wanted {
            let at = self.resuming.items.iter().position(|item| {
                item.why == Why::Limited && item.microspace == microspace && item.stamp == stamp
            });
            let Some(at) = at else {
                // a relaunch's entry for it, still open, comes first
                let open = self.resuming.items.iter().any(|item| {
                    item.microspace == microspace
                        && item.stamp == stamp
                        && matches!(item.phase, Phase::Queued | Phase::Starting | Phase::Held)
                });
                if !open {
                    if let Some(mut item) = self.limited_item(&microspace, &stamp, &notice) {
                        let until = match (item.reason, item.resets_at) {
                            (Some(HoldReason::Rejected), Some(at)) => format!(
                                "until its reset at {}",
                                super::limits::until_text(at, LocalTime::now().epoch)
                            ),
                            (Some(HoldReason::Rejected), None) => "until its reset".to_owned(),
                            _ => "until the human's go (no reset given)".to_owned(),
                        };
                        let on = item
                            .provider
                            .as_deref()
                            .map_or_else(String::new, |provider| format!(" on provider {provider}"));
                        let other = item
                            .account
                            .as_deref()
                            .is_some_and(|account| self.account_other(account));
                        let account = if item.reason == Some(HoldReason::Credit) {
                            "out of credit, no account".to_owned()
                        } else {
                            account_words(item.account.as_deref(), other)
                        };
                        item.say(&format!("held: its limit was seen{on} ({account}), {until}"));
                        self.resuming.items.push(item);
                        changed = true;
                    }
                }
                continue;
            };
            let state = self.sessions.get(&session).and_then(state_of);
            // its agent ran a turn and no limit was told since: its limit is
            // lifted, though its summary reads `limited` while the notice
            // stands (the notice goes too, or it would be listed again)
            let item = &mut self.resuming.items[at];
            if state == Some(AgentState::Working) {
                if !item.in_turn {
                    // a turn begins: a limit told in it is its own
                    item.in_turn = true;
                    item.retold = false;
                }
                item.worked = true;
            } else if matches!(
                state,
                Some(AgentState::Idle | AgentState::Paused | AgentState::Limited)
            ) {
                item.in_turn = false;
            }
            if item.worked
                && !item.retold
                && !item.in_turn
                && item.phase != Phase::Starting
                && matches!(
                    state,
                    Some(AgentState::Idle | AgentState::Paused | AgentState::Limited)
                )
            {
                let mut gone = self.resuming.items.remove(at);
                gone.tell("left the queue: its agent ran a turn that ended answered");
                self.resume_close_held(held_of(&mut gone).into_iter().collect());
                self.limits_gone(&session, false);
                changed = true;
                continue;
            }
            // the account its try went on is no longer the active one
            let moved = self.resuming.items[at]
                .tried_on
                .as_deref()
                .is_some_and(|on| self.account_other(on));
            let reset_past = notice.limit.resets_at.is_some_and(|at| epoch >= at);
            // the limit is an account's other than the active one
            let other = limit_off_account(self.account_active(), &notice);
            // what its session says now of its provider (it may have moved)
            let live = self.sessions.get(&session).map(provider_of);
            let item = &mut self.resuming.items[at];
            match item.phase {
                Phase::Held => {
                    if let Some((Some(provider), limits)) = live {
                        item.provider = Some(provider.clone());
                        item.usage_limits = limits;
                        if item.account.is_some() && limits == Some(false) {
                            // a subscription limit, and it now runs on an API provider
                            item.phase = Phase::Queued;
                            item.reason = None;
                            item.account = None;
                            item.tell(&format!(
                                "released: it moved to provider {provider}, which spends no subscription"
                            ));
                            changed = true;
                            continue;
                        }
                    }
                    let account = limit_account(&notice);
                    if item.account != account {
                        item.account = account;
                        changed = true;
                    }
                    if item.retry_at.is_some_and(|retry| epoch >= retry) {
                        if let Some(reset) = figure_reset {
                            // shown with its hold: the real time, not a past one
                            item.resets_at = Some(reset);
                            item.retry_at = Some(reset + LIFT_GRACE);
                            item.say(
                                "not queued: its reset is past, but a usage figure is \
                                 still rejected with a later reset",
                            );
                            changed = true;
                            continue;
                        }
                        item.phase = Phase::Queued;
                        item.reason = None;
                        item.tell("released: its reset is past");
                        changed = true;
                    }
                }
                Phase::Starting => {
                    if matches!(
                        state,
                        Some(AgentState::Working | AgentState::Approval | AgentState::Waiting)
                    ) && !item.busy
                    {
                        item.busy = true;
                        changed = true;
                    }
                    let gated = matches!(state, Some(AgentState::Approval | AgentState::Waiting));
                    if gated != item.gated {
                        item.gated = gated;
                        changed = true;
                    }
                    let waited = item.started.is_some_and(|at| now >= at + self.settings.starting_limit);
                    let limited = state == Some(AgentState::Limited);
                    if limited && waited && !item.busy && (moved || reset_past) {
                        // it never ran a turn, and its account or its reset
                        // has moved on since: the try said nothing of the
                        // limit, so it is tried again, not held
                        item.phase = Phase::Queued;
                        item.started = None;
                        item.gated = false;
                        item.account = limit_account(&notice);
                        item.resets_at = notice.limit.resets_at;
                        item.tell("released: its try did nothing, so it is tried again");
                        changed = true;
                    } else if limited && (item.busy || waited) {
                        // the limit is still on (a turn limited again, or a
                        // try that did nothing, its account unchanged and
                        // before its reset): held again, with no new beacon (MICA's, for
                        // the same limit), and a floor, so no loop of tries
                        let what = held_again_text(item.busy, &notice, other, epoch);
                        // a turn that ended limited is not an answered one,
                        // whether or not MICA told the limit again (194308)
                        item.worked = false;
                        item.retold = true;
                        item.hold(limit_hold(&notice));
                        item.resets_at = notice.limit.resets_at;
                        item.retry_at = notice
                            .limit
                            .resets_at
                            .map(|at| (at + LIFT_GRACE).max(epoch + RETRY_AFTER));
                        item.account = limit_account(&notice);
                        item.floor = Some(epoch + RETRY_AFTER);
                        item.started = None;
                        item.busy = false;
                        item.gated = false;
                        item.tell(&what);
                        changed = true;
                    }
                }
                Phase::Queued | Phase::Skipped | Phase::Failed => {}
            }
        }
        changed |= self.resume_off_account(epoch);
        changed |= self.resume_lifted(epoch);
        changed
    }

    /// the entries held for a window's limit on the active account whose
    /// source's current figures, all observed since the hold began, no
    /// longer reject (extra usage open, an early reset): queued, no sooner
    /// than their floor; a credit hold waits for the human's go, and another
    /// account's limit for `resume_off_account`; whether any moved
    fn resume_lifted(&mut self, epoch: i64) -> bool {
        let mut lifted = Vec::new();
        for (at, item) in self.resuming.items.iter().enumerate() {
            let held = item.why == Why::Limited
                && item.phase == Phase::Held
                && item.reason == Some(HoldReason::Rejected)
                && item.floor.is_none_or(|floor| epoch >= floor)
                && !item.account.as_deref().is_some_and(|account| self.account_other(account));
            let Some(held_at) = item.held_at.filter(|_| held) else {
                continue;
            };
            let source = self
                .session_on(&item.microspace, &item.stamp)
                .and_then(|session| self.limits.get(&session))
                .and_then(|notice| notice.limit.source.clone());
            let figures = self.current_figures(source.as_deref());
            let fresh = !figures.is_empty() && figures.iter().all(|limits| limits.observed_at > held_at);
            if fresh && !figures.iter().any(|limits| rejects_ahead(limits, epoch)) {
                lifted.push(at);
            }
        }
        for &at in &lifted {
            let item = &mut self.resuming.items[at];
            item.phase = Phase::Queued;
            item.reason = None;
            item.tell("released: its usage figure no longer rejects (extra usage, or an early reset)");
        }
        !lifted.is_empty()
    }

    /// the held limited entries whose limit names a Claude account other
    /// than the active one, queued at once while the active account's own
    /// figure isn't rejected (another source's is not this limit's), and no
    /// sooner than their floor; whether any moved
    fn resume_off_account(&mut self, epoch: i64) -> bool {
        let off: Vec<usize> = (0..self.resuming.items.len())
            .filter(|&at| {
                let item = &self.resuming.items[at];
                item.why == Why::Limited
                    && item.phase == Phase::Held
                    && item.floor.is_none_or(|floor| epoch >= floor)
                    && item
                        .account
                        .as_deref()
                        .is_some_and(|account| self.account_other(account))
            })
            .collect();
        if off.is_empty() {
            return false;
        }
        let (rejected, _) = self.usage_figures(Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION));
        for at in off {
            let item = &mut self.resuming.items[at];
            let account = shown(item.account.as_deref().unwrap_or_default()).to_owned();
            if rejected {
                item.say(&format!(
                    "not queued: its limit is account {account}'s, not the active one's, \
                     but the active account's own figure is rejected"
                ));
                continue;
            }
            item.phase = Phase::Queued;
            item.reason = None;
            item.tell(&format!("released: its limit is account {account}'s, not the active one's"));
        }
        !rejected
    }

    /// the first read of the account record (`accounts.rs`): the held
    /// entries whose limit names another account queued now, as each tick
    /// queues them (`resume_off_account`), not one tick on
    pub(super) fn account_first_read(&mut self) {
        if self.resuming.frozen {
            return;
        }
        if self.resume_off_account(LocalTime::now().epoch) {
            self.resuming.dirty = true;
        }
    }

    /// a mail nudge to a limited folder agent at its prompt, let through as
    /// a probe (the suite's design `2026-11-29-limited-agents-resume-design.md`,
    /// "The mail probe"); whether it goes:
    ///
    /// - no sooner than its entry's floor, which a probe moves `RETRY_AFTER`
    ///   on; the entry stays held, and a probe that works lifts the limit
    /// - never for a limit of another account (`resume_off_account` decides)
    /// - never while a figure of the limit's source (the active account's,
    ///   for a subscription) is rejected with a reset ahead, observed within
    ///   `RETRY_AFTER`; a missing figure doesn't stop it, and a stale one lets
    ///   one probe through per `RETRY_AFTER` across the queue, past the
    ///   pacer's hold (044714)
    /// - only with a pacer slot: refused one, the session is held for it,
    ///   and the grant asks again; refused for any other reason, the
    ///   pacer's hold on it is released
    pub(super) fn limit_probe(&mut self, session: &str) -> bool {
        let entry = self.sessions.get(session).filter(|live| is_agent(live)).and_then(|live| {
            let stamp = stamp_of(live)?;
            self.resuming.items.iter().position(|item| {
                item.why == Why::Limited
                    && item.phase == Phase::Held
                    && item.microspace == live.location
                    && item.stamp == stamp
            })
        });
        let Some(at) = entry else {
            self.pace_release(session);
            return false;
        };
        let epoch = LocalTime::now().epoch;
        let item = &self.resuming.items[at];
        let mut stale = false;
        let refused = if item.floor.is_some_and(|floor| epoch < floor) {
            Some("no probe: within the wait after its last probe or try".to_owned())
        } else if let Some(account) = item.account.as_deref().filter(|account| self.account_other(account)) {
            Some(format!(
                "no probe: its limit is account {}'s, not the active one's",
                shown(account)
            ))
        } else {
            let source = self
                .limits
                .get(session)
                .and_then(|notice| notice.limit.source.clone());
            match rejection(&self.current_figures(source.as_deref()), epoch) {
                Rejection::None => None,
                Rejection::Fresh => {
                    Some("no probe: its usage figure is rejected, with a reset ahead".to_owned())
                }
                Rejection::Stale if self.stale_probe_recent(epoch) => Some(
                    "no probe: its usage figure is rejected and stale, but a probe went within the wait"
                        .to_owned(),
                ),
                Rejection::Stale => {
                    stale = true;
                    None
                }
            }
        };
        if let Some(why) = refused {
            self.resuming.items[at].say(&why);
            self.pace_release(session);
            return false;
        }
        if !self.pace_admit_as(session, stale) {
            self.resuming.items[at].say("no probe yet: held for a pacer slot");
            return false;
        }
        if stale {
            self.resuming.stale_probe_at = Some(epoch);
        }
        let item = &mut self.resuming.items[at];
        item.floor = Some(epoch + RETRY_AFTER);
        item.tell(if stale {
            "probe: a mail nudge sent (its rejected usage figure is stale)"
        } else {
            "probe: a mail nudge sent"
        });
        self.resuming.dirty = true;
        true
    }

    /// a stale-rejected probe went within `RETRY_AFTER`
    fn stale_probe_recent(&self, epoch: i64) -> bool {
        self.resuming
            .stale_probe_at
            .is_some_and(|at| epoch < at + RETRY_AFTER)
    }

    /// with no mail to probe with: one held limited agent tried, when its
    /// source's rejected figure is stale and no such probe went within
    /// `RETRY_AFTER` (044714); the coordinator's agents first, then the
    /// grant's rank order; one past its floor, on the active account, at
    /// its prompt. The try takes a pacer slot whatever the slots
    fn resume_stale_probe(&mut self, now: Instant) {
        let epoch = LocalTime::now().epoch;
        if self.stale_probe_recent(epoch) {
            return;
        }
        let sessions: Vec<String> = self
            .resuming
            .items
            .iter()
            .filter(|item| {
                item.why == Why::Limited
                    && item.phase == Phase::Held
                    && !item.pace_held
                    && item.floor.is_none_or(|floor| epoch >= floor)
                    && !item
                        .account
                        .as_deref()
                        .is_some_and(|account| self.account_other(account))
            })
            .filter_map(|item| self.session_on(&item.microspace, &item.stamp))
            .filter(|session| {
                let source = self
                    .limits
                    .get(session)
                    .and_then(|notice| notice.limit.source.clone());
                rejection(&self.current_figures(source.as_deref()), epoch) == Rejection::Stale
            })
            .collect();
        for session in self.pacing_probe_order(sessions) {
            let at = self.resuming.items.iter().position(|item| {
                item.why == Why::Limited
                    && item.phase == Phase::Held
                    && self
                        .session_on(&item.microspace, &item.stamp)
                        .is_some_and(|on| on == session)
            });
            let Some(at) = at else {
                continue;
            };
            if !self.resume_try(at, now, false) {
                continue;
            }
            self.pace_admit_as(&session, true);
            self.resuming.stale_probe_at = Some(epoch);
            let item = &mut self.resuming.items[at];
            item.floor = Some(epoch + RETRY_AFTER);
            item.tell("probe: tried, its rejected usage figure being stale");
            self.resuming.dirty = true;
            return;
        }
    }

    /// a limited agent's entry: its conversation's, held for its limit
    fn limited_item(&self, microspace: &str, stamp: &str, notice: &LimitNotice) -> Option<Item> {
        let (location, dir) = self.locate(microspace).ok()?;
        let convos = self.convos(&location, &dir);
        let found = agents::folder_by_stamp(&convos, stamp)?;
        let mut item = self.resume_item(&location, &convos, &found, Why::Limited, None, 0, None);
        // its session holds the conversation: no lock hold; its provider
        // is its session's
        item.microspace = microspace.to_owned();
        if let Some(live) = self.item_session(&item).and_then(|id| self.sessions.get(&id)) {
            (item.provider, item.usage_limits) = provider_of(live);
        }
        item.cut = true;
        item.since = notice
            .since
            .clone()
            .or_else(|| Some(LocalTime::now().ymd_hms_offset()));
        item.hold(limit_hold(notice));
        item.resets_at = notice.limit.resets_at;
        item.retry_at = notice.limit.resets_at.map(|at| at + LIFT_GRACE);
        item.account = limit_account(notice);
        Some(item)
    }

    /// a limited agent's try (on its reset, or the human's go): its failed turn
    /// sent again (an empty line, the harness's), if it is at its prompt;
    /// whether it went; `paced`, it waits for a pacer slot first (held for
    /// one, the grant sends it: `resume_granted`), and the human's go doesn't
    fn resume_try(&mut self, at: usize, now: Instant, paced: bool) -> bool {
        let item = &self.resuming.items[at];
        let stopped = self.stop_at(&item.microspace, &item.stamp).is_some();
        let Some(session) = self.session_on(&item.microspace, &item.stamp) else {
            self.resume_unhold(at, None);
            return false;
        };
        let Some(live) = self.sessions.get(&session) else {
            self.resume_unhold(at, Some(&session));
            return false;
        };
        if live.down.is_some() || !super::idle::at_prompt(live.runtime.summary()) {
            let why = if live.down.is_some() {
                "down".to_owned()
            } else {
                state_of(live).map_or_else(|| "no state".to_owned(), |state| format!("{state:?}"))
            };
            self.resume_unhold(at, Some(&session));
            self.resuming.items[at].say(&format!("not tried: not at its prompt ({why})"));
            return false;
        }
        // stopped after its turn since it was queued (`hub::stopping`)
        if stopped {
            self.resume_unhold(at, Some(&session));
            self.resuming.items[at].say("not tried: stopped after its turn");
            return false;
        }
        if paced && !self.pace_admit(&session) {
            self.resume_hold(at);
            self.resuming.items[at].say("not tried yet: held for a pacer slot");
            return false;
        }
        // (the human's go past a hold releases it)
        self.resume_unhold(at, Some(&session));
        let Some(live) = self.sessions.get_mut(&session) else {
            return false;
        };
        // the resend is the carry-on: no second line after it
        live.held_note = None;
        let line = json!({
            "type": "line",
            "text": "",
            "origin": microprotocol::ui_events::ORIGIN_HARNESS,
        });
        match live.runtime.input(HARNESS_CLIENT, &line) {
            Ok(forward) => {
                live.watcher_line = false;
                self.forward(&session, forward);
            }
            Err(message) => {
                tracing::warn!("try of {session}: {message}");
                return false;
            }
        }
        let tried_on = self.account_active().map(str::to_owned);
        let entry = &mut self.resuming.items[at];
        entry.phase = Phase::Starting;
        entry.reason = None;
        entry.started = Some(now);
        entry.busy = false;
        entry.gated = false;
        entry.tried_on = tried_on;
        entry.tell("tried: its failed turn sent again");
        true
    }

    /// a try refused a pacer slot: its entry marked, once, when the hold
    /// begins
    fn resume_hold(&mut self, at: usize) {
        if self.resuming.items[at].pace_held {
            return;
        }
        self.resuming.items[at].pace_held = true;
        self.resuming.dirty = true;
        self.resume_refresh_row(at);
    }

    /// the row of the entry's agent pushed again: its `held` changed (180610)
    fn resume_refresh_row(&mut self, at: usize) {
        let item = &self.resuming.items[at];
        if let Some(session) = self.session_on(&item.microspace, &item.stamp) {
            self.refresh(&session);
        }
    }

    /// the entry's hold for a pacer slot ended; with `session`, the pacer's
    /// hold released too (a try that can't go any more)
    fn resume_unhold(&mut self, at: usize, session: Option<&str>) {
        if !std::mem::take(&mut self.resuming.items[at].pace_held) {
            return;
        }
        if let Some(session) = session {
            self.pace_release(session);
        }
        self.resuming.dirty = true;
        self.resume_refresh_row(at);
    }

    /// whether the queue still means to start the agent (queued, starting or held): its
    /// reminders wait for its session, and are skipped if the queue drops it
    pub(super) fn resume_holds(&self, microspace: &str, stamp: &str) -> bool {
        self.resuming.items.iter().any(|item| {
            item.microspace == microspace
                && item.stamp == stamp
                && matches!(item.phase, Phase::Queued | Phase::Starting | Phase::Held)
        })
    }

    /// a limited agent's try held for a pacer slot on `session`
    pub(super) fn resume_pace_held(&self, session: &str) -> bool {
        self.resuming.items.iter().any(|item| {
            item.pace_held
                && self
                    .session_on(&item.microspace, &item.stamp)
                    .is_some_and(|on| on == session)
        })
    }

    /// the grant's turn for a held try: sent through `resume_try` (admitted
    /// now in rank, it moves its entry as a direct try does; else held on)
    pub(super) fn resume_granted(&mut self, session: &str) {
        let at = self.resuming.items.iter().position(|item| {
            item.pace_held
                && self
                    .session_on(&item.microspace, &item.stamp)
                    .is_some_and(|on| on == session)
        });
        if let Some(at) = at {
            self.resume_try(at, Instant::now(), true);
            self.resume_publish(Instant::now());
        }
    }

    /// how long before the queue next needs a look
    pub(super) fn resume_deadline(&self) -> Option<Instant> {
        if self.resuming.frozen || self.resuming.items.is_empty() {
            return None;
        }
        self.resuming.next_check
    }

    /// the queue, after each message: the agents started that have run their
    /// turns leave it, one someone else started leaves it, and the pacing
    /// is looked at when something changed or it is time
    pub(super) fn resume_tick(&mut self, now: Instant) {
        if self.resuming.frozen {
            return;
        }
        let limits_moved = self.resume_limits(now);
        if limits_moved {
            self.resuming.dirty = true;
        }
        if self.resuming.items.is_empty() {
            // the last limited entry gone with its lift: the empty queue told
            if limits_moved {
                self.resume_pump(now);
            }
            return;
        }
        if self.resume_progress(now) {
            self.resuming.dirty = true;
        }
        let due = self.resuming.next_check.is_none_or(|at| now >= at);
        if self.resuming.dirty || due {
            self.resume_pump(now);
        }
    }

    /// the starting entries' progress, and the waiting ones started by
    /// another; whether anything changed
    fn resume_progress(&mut self, now: Instant) -> bool {
        let mut changed = self.resume_adopt(now);
        let mut dropped = Vec::new();
        let mut items = std::mem::take(&mut self.resuming.items);
        items.retain_mut(|item| {
            let kept = self.resume_progress_one(item, now, &mut changed);
            if !kept {
                dropped.extend(held_of(item));
            }
            kept
        });
        // a request may have changed the items while it ran
        items.append(&mut self.resuming.items);
        self.resuming.items = items;
        self.resume_close_held(dropped);
        changed
    }

    /// the queued entries, and those held for a full microspace, whose
    /// agents waiting mail started first (as the harness starts, while the
    /// queue is held, or as a slot frees before the next pump): each stays,
    /// starting, as `resume_start` leaves its own, recorded as resumed, with
    /// The human's queued lines and the carry-on (234044); whether any was
    /// taken. One the human or another agent started still leaves, and so does
    /// one held for a lock, as another process had it
    /// (`resume_progress_one`)
    fn resume_adopt(&mut self, now: Instant) -> bool {
        let mut adopted = false;
        for at in 0..self.resuming.items.len() {
            let item = self.resuming.items[at].clone();
            let waiting = item.phase == Phase::Queued
                || (item.phase == Phase::Held && item.reason == Some(HoldReason::Cap));
            if item.why == Why::Limited || !waiting || item.pace_held {
                continue;
            }
            let Some(session) = self.session_on(&item.microspace, &item.stamp) else {
                continue;
            };
            let Some(live) = self.sessions.get_mut(&session) else {
                continue;
            };
            if !live.by_mail || live.watcher_line || live.down.is_some() {
                continue;
            }
            for text in &item.queued {
                live.queue.push(Source::Watcher, None, text);
            }
            if item.cut && live.held_note.is_none() {
                live.held_note = Some(CARRY_ON.to_owned());
            }
            let entry = &mut self.resuming.items[at];
            entry.phase = Phase::Starting;
            entry.reason = None;
            entry.started = Some(now);
            entry.busy = false;
            entry.gated = false;
            entry.tell("started for its mail: kept in the queue");
            self.resuming.resumed.push((item.microspace.clone(), item.stamp.clone()));
            if item.cut {
                let (microspace, stamp) = (item.microspace.clone(), item.stamp.clone());
                self.book_edit(|book| {
                    if let Some(entry) = book
                        .iter_mut()
                        .find(|entry| entry.microspace == microspace && entry.stamp == stamp)
                    {
                        entry.cuts = entry.cuts.saturating_add(1);
                    }
                });
            }
            adopted = true;
        }
        adopted
    }

    /// a started entry's session: its agent's
    fn item_session(&self, item: &Item) -> Option<SessionId> {
        self.session_on(&item.microspace, &item.stamp)
    }

    /// the tries held for a slot whose entries left the queue: the pacer's
    /// hold on each one's session released, as `resume_unhold` does
    fn resume_close_held(&mut self, dropped: Vec<Held>) {
        for Held { microspace, stamp } in dropped {
            if let Some(session) = self.session_on(&microspace, &stamp) {
                self.pace_release(&session);
                // its `held` gone from the row (180610)
                self.refresh(&session);
            }
        }
    }

    /// one entry's progress (`resume_progress`): whether it stays
    fn resume_progress_one(&self, item: &mut Item, now: Instant, changed: &mut bool) -> bool {
        {
            // a limited agent's entry is `resume_limits`'s
            if item.why == Why::Limited {
                return true;
            }
            let live = if item.phase == Phase::Starting {
                self.item_session(item)
            } else {
                self.session_on(&item.microspace, &item.stamp)
            };
            match item.phase {
                Phase::Queued | Phase::Held => {
                    // The human or mail started it first: it leaves
                    if live.is_some() {
                        item.tell("left the queue: started by the human or another agent");
                        *changed = true;
                        return false;
                    }
                    // another process has held its conversation this long:
                    // that agent runs already
                    if item
                        .locked_since
                        .is_some_and(|at| now >= at + self.settings.starting_limit)
                    {
                        item.tell("left the queue: running in another process");
                        *changed = true;
                        return false;
                    }
                }
                Phase::Starting => {
                    let Some(live) = live.and_then(|id| self.sessions.get(&id)) else {
                        // its session ended: it is no longer the queue's
                        item.tell("left the queue: its session ended");
                        *changed = true;
                        return false;
                    };
                    let state = state_of(live);
                    if state == Some(AgentState::Working) && !item.busy {
                        item.busy = true;
                        *changed = true;
                    }
                    let waited = item.started.is_some_and(|at| now >= at + self.settings.starting_limit);
                    // The human's lines and the carry-on have gone in
                    let taken = live.held_note.is_none() && !live.queue.has(Source::Watcher);
                    let nothing_to_hand_in = !item.cut && item.queued.is_empty();
                    let why = match state {
                        // a limit stopped it: its limited entry takes over
                        Some(AgentState::Approval | AgentState::Waiting | AgentState::Limited) => {
                            Some("a limit took over")
                        }
                        Some(AgentState::Idle | AgentState::Paused) => {
                            if nothing_to_hand_in {
                                Some("started, nothing to hand in")
                            } else if taken && (item.busy || waited) {
                                // the lines went in, and the turn ran
                                Some("its turn ran")
                            } else {
                                None
                            }
                        }
                        // working is started (002753); with lines or a cut,
                        // they must have gone in first, but the turn need
                        // not end: a busy agent's may never (111434)
                        Some(AgentState::Working) => {
                            (nothing_to_hand_in || taken).then_some("started and working")
                        }
                        // no state, or one this build doesn't know: nothing
                        // to wait for past the starting limit
                        _ => None,
                    };
                    // every started entry leaves past the starting limit, in any state
                    // past the limit it says what held it, so a lingering entry explains itself
                    let why = why.map(str::to_owned).or_else(|| {
                        waited.then(|| {
                            let state = state.map_or("none".to_owned(), |s| format!("{s:?}"));
                            let carry_on = if taken { "taken" } else { "pending" };
                            format!(
                                "still starting after {}s, so the starting limit passed: state {state}, carry-on {carry_on}",
                                self.settings.starting_limit.as_secs()
                            )
                        })
                    });
                    if let Some(why) = why {
                        item.tell(&format!("left the queue: {why}"));
                        *changed = true;
                        return false;
                    }
                }
                Phase::Skipped | Phase::Failed => {}
            }
            true
        }
    }

    /// the pacing: look at the machine and the account, hold or release the
    /// queue, start what it allows, and tell the watchers the new queue
    fn resume_pump(&mut self, now: Instant) {
        if self.resuming.frozen {
            return;
        }
        self.resuming.dirty = false;
        self.pacing_compute();
        let (state, hold) = self.resume_status();
        // holds that clear by themselves
        let mut items = std::mem::take(&mut self.resuming.items);
        for item in &mut items {
            if matches!(item.reason, Some(HoldReason::Cap | HoldReason::Locked))
                && item.phase == Phase::Held
            {
                item.phase = Phase::Queued;
                item.reason = None;
            }
        }
        self.resuming.items = items;
        // the queue's own rejected hold is a relaunch's: a limited agent's
        // own limit is its entry's hold
        let hot = self.thermal.hot().is_some();
        let open = |item: &Item| opens(item, hold, hot);
        let account = self.account_active().map(|name| shown(name).to_owned());
        self.resume_queue_line(&state);
        // why a queued entry waits on the queue's own hold (every entry, 040119)
        let paused = state.state == QueueState::Paused;
        for item in &mut self.resuming.items {
            if item.phase != Phase::Queued {
                continue;
            }
            if paused {
                item.say("not started: the queue is paused");
            } else if !open(item) {
                let provider = item.provider_words(account.as_deref());
                if hold == Some(HoldReason::Rejected) && !item.spends() {
                    // an API entry the full window leaves alone, kept back by the heat
                    item.say(&format!("not started: the Mac is hot (load); {provider}"));
                } else if hold == Some(HoldReason::Rejected) {
                    item.say(&format!("not started: the queue is held (rejected); {provider}"));
                } else {
                    let name = hold.map_or_else(String::new, hold_name);
                    item.say(&format!("not started: the queue is held ({name})"));
                }
            }
        }
        if state.state != QueueState::Paused {
            // the pacer's free slots; under `off`, no cap of the queue's own
            // (the per-microspace cap still holds, in `resume_start`)
            let mut free = self.resume_slots().unwrap_or(usize::MAX);
            for at in 0..self.resuming.items.len() {
                let item = &self.resuming.items[at];
                // a try held for a pacer slot is the grant's
                if item.phase != Phase::Queued || !open(item) || item.pace_held {
                    continue;
                }
                // an idle standing agent costs nothing: only the cut ones
                // wait for a free place
                if self.resuming.items[at].cut {
                    let limited = self.resuming.items[at].why == Why::Limited;
                    // while the pacer holds, its hold decides a limited try
                    if limited && self.pacing_holds() {
                        self.resume_try(at, now, true);
                        continue;
                    }
                    if free == 0 {
                        continue;
                    }
                    let started = if limited {
                        self.resume_try(at, now, true)
                    } else {
                        self.resume_start(at, now)
                    };
                    if started {
                        free -= 1;
                    }
                } else {
                    self.resume_start(at, now);
                }
            }
            self.resume_stale_probe(now);
        }
        self.resume_publish(now);
    }

    /// the queue's state, as one log line each time it changes (040119): held
    /// and why, paused, or running again; never a figure's number
    fn resume_queue_line(&mut self, status: &Status) {
        let queued = self
            .resuming
            .items
            .iter()
            .filter(|item| item.phase == Phase::Queued)
            .count();
        let now = LocalTime::now().epoch;
        let line = match (status.state, status.reason) {
            (QueueState::Paused, _) => format!("queue paused; {queued} queued"),
            (QueueState::Held, Some(HoldReason::Rejected)) => {
                let until = status.resets_at.map_or_else(
                    || "its reset".to_owned(),
                    |at| super::limits::until_text(at, now),
                );
                let window = self.account_active().map_or_else(
                    || "the usage window".to_owned(),
                    |name| format!("account {}'s usage window", shown(name)),
                );
                let spending = self
                    .resuming
                    .items
                    .iter()
                    .filter(|item| item.phase == Phase::Queued && item.spends())
                    .count();
                format!(
                    "queue held (rejected): {window} is full, until {until}; {queued} queued, {spending} on the subscription"
                )
            }
            (QueueState::Held, Some(HoldReason::Ask)) => {
                format!("queue held (ask): until the human's go; {queued} queued")
            }
            (QueueState::Held, Some(HoldReason::Load)) => {
                format!("queue held (load): until the Mac cools; {queued} queued")
            }
            (QueueState::Held, _) => {
                format!("queue held (pacer): until the pacer frees a slot; {queued} queued")
            }
            // nothing waiting and nothing said before: nothing to say
            _ if queued == 0 && self.resuming.queue_said.is_none() => return,
            _ if self.resuming.queue_said.is_none() => format!("queue running; {queued} queued"),
            _ => format!("queue running again; {queued} queued"),
        };
        // the count moves as entries start: only the state is a change
        let state = if line.starts_with("queue running") {
            "queue running".to_owned()
        } else if line.starts_with("queue held (") {
            // the hold's name: its account, its time and its counts move it not
            line.split("):").next().unwrap_or_default().to_owned()
        } else {
            line.split(';').next().unwrap_or_default().to_owned()
        };
        let was = self.resuming.queue_said.replace(state.clone());
        if was.as_deref() != Some(&state) {
            resume_note(&format!("resume: {line}"));
        }
    }

    /// the queue's state: held for `ask`, a rejected window, or the Mac's
    /// heat (`load`: thermal pressure heavy or above, `hub::thermal`; the
    /// load average holds nothing since 151620); paused; held for the pacer
    /// at its 0 slots; else running, singly at the pacer's 1 slot. The
    /// second value is whether the queue is held (a held queue starts
    /// nothing)
    fn resume_status(&self) -> (Status, Option<HoldReason>) {
        let waiting = self
            .resuming
            .items
            .iter()
            .any(|item| item.phase == Phase::Queued);
        let (rejected, resets_at) = self.usage_figures(Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION));
        // the window holds the queue only while an entry waiting on it
        // spends the subscription (104857)
        let rejected = rejected
            && self
                .resuming
                .items
                .iter()
                .any(|item| item.phase == Phase::Queued && item.spends());
        let mut status = Status {
            state: QueueState::Running,
            reason: None,
            resets_at: None,
            pace: None,
        };
        if self.resuming.paused {
            status.state = QueueState::Paused;
            return (status, None);
        }
        let hold = if !waiting {
            None
        } else if self.resuming.ask {
            Some(HoldReason::Ask)
        } else if rejected {
            Some(HoldReason::Rejected)
        } else if self.thermal.hot().is_some() {
            Some(HoldReason::Load)
        } else {
            None
        };
        if let Some(reason) = hold {
            status.state = QueueState::Held;
            status.reason = Some(reason);
            if reason == HoldReason::Rejected {
                status.resets_at = resets_at;
            }
        } else if waiting && self.pacing_holds() && self.pacing.last().is_some_and(|last| last.slots == 0) {
            // the pacer's 0 slots: the queue starts nothing, as `resume_slots`
            // gives 0; held for the pacer, but its entries stay queued (the
            // pacer holds the whole queue, not each entry), so no hold
            status.state = QueueState::Held;
            status.reason = Some(HoldReason::Pacer);
        } else {
            status.pace = (self.resume_slots() == Some(1)).then_some(Pace::Single);
        }
        (status, hold)
    }

    /// the pacer's free slots the queue may take, while it holds (none under
    /// `off`): a warm agent held for a slot goes first, and a cut agent the
    /// queue started that is not yet in a turn has one already
    fn resume_slots(&self) -> Option<usize> {
        if !self.pacing_holds() {
            return None;
        }
        let free = usize::try_from(self.pacing_free()).unwrap_or(usize::MAX);
        let starting = self
            .resuming
            .items
            .iter()
            .filter(|item| item.phase == Phase::Starting && item.cut && !item.gated)
            .filter(|item| {
                self.session_on(&item.microspace, &item.stamp)
                    .is_none_or(|session| !self.pacing_in_turn(&session))
            })
            .count();
        Some(free.saturating_sub(self.pacing.warm_held()).saturating_sub(starting))
    }

    /// the active account's switch (`accounts.rs`): the agents held by a
    /// `claude-subscription` limit queued for a try, as `resume-go` queues
    /// them, unless the new account's figures are rejected with a reset
    /// ahead: held, or started with no turn run yet (its try sent on the old
    /// account), each one's floor cleared; a queued one is left as it is, as
    /// is a busy start
    pub(super) fn account_try(&mut self) {
        if self.resuming.frozen {
            return;
        }
        // held, or started with no turn run yet (a try sent on the old
        // account); a queued one is tried anyway, and a busy one's turn
        // runs on the new account already
        let held: Vec<usize> = (0..self.resuming.items.len())
            .filter(|&at| {
                let item = &self.resuming.items[at];
                let open = match item.phase {
                    Phase::Held => true,
                    Phase::Starting => !item.busy,
                    Phase::Queued | Phase::Skipped | Phase::Failed => false,
                };
                item.why == Why::Limited
                    && open
                    && self
                        .session_on(&item.microspace, &item.stamp)
                        .and_then(|session| self.limits.get(&session))
                        .is_some_and(|notice| {
                            notice.limit.source.as_deref()
                                == Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION)
                        })
            })
            .collect();
        if held.is_empty() {
            return;
        }
        // the new account's own figures only (another source's rejected
        // figure is not this limit's); past their reset they reject no more
        // (`usage_figures`)
        let (rejected, _) = self.usage_figures(Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION));
        for at in held {
            let item = &mut self.resuming.items[at];
            if rejected {
                item.say(match item.phase {
                    Phase::Held => {
                        "not queued on the account switch: the new account's figure is rejected"
                    }
                    _ => "not tried again on the account switch: the new account's figure is rejected",
                });
                continue;
            }
            let what = match item.phase {
                Phase::Starting => "queued again: the active account switched mid-try",
                _ => "queued: the active account switched",
            };
            item.phase = Phase::Queued;
            item.reason = None;
            item.started = None;
            item.gated = false;
            // an earlier try's floor was the old account's
            item.floor = None;
            item.tell(what);
        }
        if !rejected {
            self.resuming.dirty = true;
        }
    }

    /// the usage figures, the gauge's and MICA's newest: a Claude
    /// subscription's count only for the active account (a figure with no
    /// account is `default`'s); `only` one source's, when given
    pub(super) fn current_figures(&self, only: Option<&str>) -> Vec<UsageLimits> {
        let current = |limits: &UsageLimits| {
            only.is_none_or(|source| limits.source == source)
                && self.account_current(&limits.source, limits.account.as_deref())
        };
        let mut figures = self.gauge.usage(&self.settings.state_dir);
        figures.retain(|limits| current(limits));
        for held in self.usage.values().filter(|limits| current(limits)) {
            match figures.iter_mut().find(|own| own.source == held.source) {
                Some(own) if held.supersedes(own) => *own = held.clone(),
                Some(_) => {}
                None => figures.push(held.clone()),
            }
        }
        figures
    }

    /// the current figures (`current_figures`): whether one is rejected,
    /// and the latest reset of those that are
    fn usage_figures(&self, only: Option<&str>) -> (bool, Option<i64>) {
        let mut figures = self.current_figures(only);
        // a figure with extra usage open rejects nothing (`overage_open`)
        figures.retain(|limits| !overage_open(limits));
        // a figure rejected until a reset now past rejects no more: nothing
        // else would make the request that brings newer figures (a window
        // with no reset of its own goes by its figure's)
        let epoch = LocalTime::now().epoch;
        let rejects = |status: Option<&str>, resets_at: Option<i64>| {
            status == Some("rejected") && resets_at.is_none_or(|at| at > epoch)
        };
        let rejected = figures.iter().any(|limits| {
            rejects(limits.status.as_deref(), limits.resets_at)
                || limits.windows.iter().any(|window| {
                    rejects(
                        window.status.as_deref(),
                        window.resets_at.or(limits.resets_at),
                    )
                })
        });
        let resets_at = figures
            .iter()
            .filter(|limits| rejects(limits.status.as_deref(), limits.resets_at))
            .filter_map(|limits| limits.resets_at)
            .chain(figures.iter().flat_map(|limits| {
                limits
                    .windows
                    .iter()
                    .filter(|window| {
                        rejects(
                            window.status.as_deref(),
                            window.resets_at.or(limits.resets_at),
                        )
                    })
                    .filter_map(|window| window.resets_at.or(limits.resets_at))
            }))
            .max();
        (rejected, resets_at)
    }

    /// start the queue's item at `at`; whether it started (a conversation
    /// another process holds, or a microspace at its cap, keeps it held)
    fn resume_start(&mut self, at: usize, now: Instant) -> bool {
        let item = self.resuming.items[at].clone();
        let Ok((location, dir)) = self.locate(&item.microspace) else {
            self.resuming.items[at].fail("its microspace is gone".into());
            return false;
        };
        let convos = self.convos(&location, &dir);
        // by its stamp: a rename since the queue was made moves the name; a
        // package's id (one the migration just moved, say) is its path
        let id = macroharness_spaces::convo_delete::resolve(&convos, &item.stamp)
            .ok()
            .or_else(|| files::named(&convos, &item.stamp));
        let Some(id) = id else {
            self.resuming.items[at].fail("its conversation is gone".into());
            return false;
        };
        self.resuming.items[at].id = id.clone();
        let item = Item { id, ..item };
        if conversations::held_in(&convos, &item.id) {
            let held = &mut self.resuming.items[at];
            held.hold(HoldReason::Locked);
            held.locked_since.get_or_insert(now);
            self.book_settle(&item.microspace, &item.stamp, !item.shells.is_empty());
            return false;
        }
        self.resuming.items[at].locked_since = None;
        // every agent, on a file or not (084222)
        let (_, count) = self.active_agents(&location, &dir);
        if count >= self.settings.agent_cap {
            self.resuming.items[at].hold(HoldReason::Cap);
            return false;
        }
        // a Red Alert holds every start but the human's: the agent is marked, and stays queued
        // (and after the alert ends the mark stays: ending lets nobody go)
        let key = (item.microspace.clone(), item.stamp.clone());
        let marked = self
            .stop_at(&key.0, &key.1)
            .is_some_and(|stop| stop.cause == microprotocol::agents::STOP_CAUSE_RED_ALERT);
        if self.red_alert_hold(&key) || marked {
            self.resuming.items[at].say("not tried: held by the Red Alert");
            return false;
        }
        let started = self.spawn_session(
            None,
            agent::KIND,
            &location,
            &json!({ "conversation": item.id }),
        );
        match started {
            Ok(Spawned::New { session, .. }) => {
                let live = self.sessions.get_mut(&session).expect("just started");
                // its stamp, as MICA will name it: a package's id holds none
                live.conversation = Some(item.stamp.clone());
                // The human's queued lines go first, as his, then the carry-on
                for text in &item.queued {
                    live.queue.push(Source::Watcher, None, text);
                }
                if item.cut {
                    live.held_note = Some(CARRY_ON.to_owned());
                }
                self.announce_started(&session);
                self.resume_started(at, item, now);
                true
            }
            // another start got there first: it is its, and leaves the
            // queue
            Ok(Spawned::Running(_)) => {
                self.resuming.items[at].phase = Phase::Starting;
                self.resuming.items[at].started = Some(now);
                true
            }
            Err(message) => {
                self.resuming.items[at].fail(message);
                false
            }
        }
    }

    /// the queue started the entry at `at`: it is `Starting`, listed as
    /// resumed, and a cut one's start is counted in the book
    fn resume_started(&mut self, at: usize, item: Item, now: Instant) {
        let entry = &mut self.resuming.items[at];
        entry.phase = Phase::Starting;
        entry.reason = None;
        entry.started = Some(now);
        entry.busy = false;
        entry.gated = false;
        self.resuming.resumed.push((item.microspace.clone(), item.stamp.clone()));
        if item.cut {
            let (microspace, stamp) = (item.microspace, item.stamp);
            self.book_edit(|book| {
                if let Some(entry) = book
                    .iter_mut()
                    .find(|entry| entry.microspace == microspace && entry.stamp == stamp)
                {
                    entry.cuts = entry.cuts.saturating_add(1);
                }
            });
        }
    }

    /// an agent the queue started has exited: before it was up, the entry
    /// failed
    pub(super) fn resume_failed(&mut self, session: &str, code: Option<i32>) {
        if self.resuming.frozen || self.resuming.items.is_empty() {
            return;
        }
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        if !is_booked(live) {
            return;
        }
        let Some(stamp) = stamp_of(live) else {
            return;
        };
        let microspace = booked_in(live);
        let up = state_of(live).is_some();
        let Some(item) = self.resuming.items.iter_mut().find(|item| {
            item.phase == Phase::Starting && item.microspace == microspace && item.stamp == stamp
        }) else {
            return;
        };
        if !up {
            let how = code.map_or("was killed".to_owned(), |code| {
                format!("exited with {code}")
            });
            item.fail(format!("its MICA {how} before it was up"));
            self.resuming.dirty = true;
        }
    }

    /// start one entry now, whatever it was held for; Try now for a limited
    /// one
    fn resume_force(&mut self, at: usize, now: Instant) {
        let key = (self.resuming.items[at].microspace.clone(), self.resuming.items[at].stamp.clone());
        let went = if self.resuming.items[at].why == Why::Limited {
            // its limit has lifted: nothing to try (040059)
            let noticed = self
                .session_on(&key.0, &key.1)
                .is_some_and(|session| self.limits.contains_key(&session));
            if !noticed {
                self.resuming.items[at].tell("left the queue: its limit has lifted");
                self.resuming.items.remove(at);
                return;
            }
            self.resume_try(at, now, false)
        } else {
            let went = self.resume_start(at, now);
            // another process has it: that agent runs already (040059)
            let item = &mut self.resuming.items[at];
            if item.phase == Phase::Held && item.reason == Some(HoldReason::Locked) {
                item.tell("left the queue: running in another process");
                self.resuming.items.remove(at);
                return;
            }
            went
        };
        // said once the start has taken: a `cap` or `locked` entry stays held
        if went {
            if let Some(item) = self
                .resuming
                .items
                .iter_mut()
                .find(|item| (&item.microspace, &item.stamp) == (&key.0, &key.1))
            {
                item.tell("released: the human's go");
            }
        }
    }

    /// the agent line `resume-go` (040059): a go for one waiting entry, or
    /// `all` of them, as the human's from an app; the answer names what each
    /// entry is now
    pub(super) fn resume_line(
        &mut self,
        target: Option<(&str, &str, &str)>,
    ) -> Result<(String, Value), String> {
        let waits = |item: &Item| matches!(item.phase, Phase::Queued | Phase::Held);
        if !self.resuming.items.iter().any(waits) {
            return Err("nothing waits in the Resumer".into());
        }
        let payload = match target {
            Some((microspace, stamp, address)) => {
                let named = self
                    .resuming
                    .items
                    .iter()
                    .any(|item| waits(item) && item.microspace == microspace && item.stamp == stamp);
                if !named {
                    return Err(format!("{address} isn't waiting in the Resumer"));
                }
                json!({"type": "resume-go", "microspace": microspace, "stamp": stamp})
            }
            None => json!({"type": "resume-go", "all": true}),
        };
        let touched: Vec<(String, String, String)> = self
            .resuming
            .items
            .iter()
            .filter(|item| waits(item))
            .map(|item| (item.microspace.clone(), item.stamp.clone(), item.label()))
            .filter(|(microspace, stamp, _)| {
                target.is_none_or(|(m, s, _)| m == microspace && s == stamp)
            })
            .collect();
        self.resume_request(&payload);
        let rows: Vec<Value> = touched
            .iter()
            .map(|(microspace, stamp, label)| {
                let now = self
                    .resuming
                    .items
                    .iter()
                    .find(|item| &item.microspace == microspace && &item.stamp == stamp);
                let state = match now {
                    None => "left the queue".to_owned(),
                    Some(item) => match (item.phase, item.reason) {
                        (Phase::Held, Some(reason)) => format!("held ({reason:?})").to_lowercase(),
                        (Phase::Starting, _) => "starting".to_owned(),
                        (Phase::Queued, _) => "queued".to_owned(),
                        (Phase::Held, None) => "held".to_owned(),
                        (Phase::Skipped, _) => "skipped".to_owned(),
                        (Phase::Failed, _) => "failed".to_owned(),
                    },
                };
                json!({"agent": label, "state": state})
            })
            .collect();
        let detail = rows
            .iter()
            .map(|row| format!("{}: {}", row["agent"].as_str().unwrap_or_default(), row["state"].as_str().unwrap_or_default()))
            .collect::<Vec<_>>()
            .join("; ");
        Ok((detail, json!({"entries": rows})))
    }

    /// a request of the resume session (its runtime has checked the frame)
    pub(super) fn resume_request(&mut self, payload: &Value) {
        let Ok(input) = serde_json::from_value::<Input>(payload.clone()) else {
            return;
        };
        if self.resuming.items.is_empty() {
            return;
        }
        let now = Instant::now();
        match input {
            Input::Pause => self.resuming.paused = true,
            Input::Go(Go::Queue) => {
                self.resuming.paused = false;
                self.resuming.ask = false;
                // Try now for every limited agent, in the queue's pace
                for item in &mut self.resuming.items {
                    if item.why == Why::Limited && item.phase == Phase::Held {
                        item.phase = Phase::Queued;
                        item.reason = None;
                        item.tell("released: the human's go");
                    }
                }
            }
            Input::Go(Go::One(target)) => {
                let at = self.resuming.items.iter().position(|item| {
                    item.is(&target) && matches!(item.phase, Phase::Queued | Phase::Held)
                });
                if let Some(at) = at {
                    self.resume_force(at, now);
                }
            }
            Input::Go(Go::All) => {
                // a bare go, and every held entry started whatever it was
                // held for (`cap` and `locked` still refuse, in the start)
                self.resuming.paused = false;
                self.resuming.ask = false;
                // last to first: an entry a start removes leaves the rest in place
                for at in (0..self.resuming.items.len()).rev() {
                    if matches!(self.resuming.items[at].phase, Phase::Queued | Phase::Held) {
                        self.resume_force(at, now);
                    }
                }
            }
            Input::Skip(skip) => {
                let mut skipped = Vec::new();
                for item in &mut self.resuming.items {
                    let wanted = match &skip {
                        Skip::All => true,
                        Skip::One(target) => item.is(target),
                    };
                    if wanted && matches!(item.phase, Phase::Queued | Phase::Held) {
                        item.phase = Phase::Skipped;
                        item.reason = None;
                        let key = (item.microspace.clone(), item.stamp.clone());
                        skipped.push((key, !item.shells.is_empty()));
                    }
                }
                // nothing to resume for it next time either: one with
                // shells is forgotten (`forgotten_for_shells`)
                self.book_edit(|book| {
                    book.retain_mut(|entry| {
                        let key = (entry.microspace.clone(), entry.stamp.clone());
                        let Some((_, shells)) = skipped.iter().find(|(was, _)| *was == key) else {
                            return true;
                        };
                        entry.state = AgentState::Idle;
                        entry.cuts = 0;
                        !forgotten_for_shells(entry, *shells)
                    });
                });
            }
        }
        self.resuming.dirty = true;
        self.resume_pump(now);
    }

    /// the queue as the wire shows it, told to the watchers when it
    /// differs from what they have; the settled queue is reported, and the
    /// done one clears
    fn resume_publish(&mut self, now: Instant) {
        let (status, hold) = self.resume_status();
        let hot = self.thermal.hot().is_some();
        let open = self
            .resuming
            .items
            .iter()
            .any(|item| matches!(item.phase, Phase::Queued | Phase::Starting | Phase::Held));
        if !open {
            let had = std::mem::take(&mut self.resuming.items);
            if !self.resuming.reported {
                self.resume_report(&had);
            }
            self.resuming.paused = false;
            self.resuming.ask = false;
            self.resuming.next_check = None;
            // done: no entries, and never `resumed` (051116: the Resumer
            // shows its queue alone); told only when it differs from what
            // the watchers have
            self.resume_tell(Event::ResumeQueue {
                state: QueueState::Running,
                reason: None,
                resets_at: None,
                pace: None,
                entries: Vec::new(),
                resumed: Vec::new(),
            });
            return;
        }
        let entries: Vec<Entry> = self
            .resuming
            .items
            .iter()
            .map(|item| {
                let (state, reason) = match item.phase {
                    Phase::Queued => match hold {
                        Some(hold) if opens(item, Some(hold), hot) => (EntryState::Queued, None),
                        Some(reason) => (EntryState::Held, Some(reason)),
                        None => (EntryState::Queued, None),
                    },
                    Phase::Starting => (EntryState::Starting, None),
                    Phase::Held => (EntryState::Held, item.reason),
                    Phase::Skipped => (EntryState::Skipped, None),
                    Phase::Failed => (EntryState::Failed, None),
                };
                Entry {
                    microspace: item.microspace.clone(),
                    stamp: item.stamp.clone(),
                    name: item.name.clone(),
                    address: item.address.clone(),
                    why: item.why,
                    state,
                    reason,
                    detail: item.detail.clone().filter(|_| item.phase == Phase::Failed),
                    since: item.since.clone(),
                    resets_at: item.resets_at.filter(|_| {
                        item.why == Why::Limited && reason == Some(HoldReason::Rejected)
                    }),
                    // the account its limit was hit on: not sent yet
                    account: None,
                    shells: item.shells.iter().map(|shell| shell.label.clone()).collect(),
                }
            })
            .collect();
        self.resuming.next_check = Some(now + CHECK_EVERY);
        // settled: nothing waits to start any more
        if !self.resuming.reported
            && !self
                .resuming
                .items
                .iter()
                .any(|item| item.phase == Phase::Queued)
        {
            let items = self.resuming.items.clone();
            self.resume_report(&items);
        }
        self.resume_tell(Event::ResumeQueue {
            state: status.state,
            reason: status.reason,
            resets_at: status.resets_at,
            pace: status.pace,
            entries,
            resumed: Vec::new(),
        });
    }

    /// the snapshot to the watchers (and the session's joiners), when it is new
    fn resume_tell(&mut self, event: Event) {
        let value = serde_json::to_value(&event).expect("plain data");
        if self.resuming.cell.get().as_ref() == Some(&value) {
            return;
        }
        self.resuming.cell.set(value.clone());
        if let Some(running) = self.running(session::KIND) {
            self.tell(
                &running,
                vec![Delivery {
                    to: Route::All,
                    payload: value,
                }],
            );
        }
    }

    /// one entry in the audit trail for this relaunch: who was resumed, and
    /// who was held, skipped or failed (`harness` `resume-queue`); each
    /// agent once, in the state it ended in: one started, then held for its
    /// limit (its limited entry), is held, not resumed (014121); every name
    /// is worked out now, so an agent named by its folder at the start (its
    /// mail code not yet known) has the same name in each list
    fn resume_report(&mut self, items: &[Item]) {
        self.resuming.reported = true;
        let ended_otherwise = |microspace: &str, stamp: &str| {
            items.iter().any(|item| {
                item.microspace == microspace
                    && item.stamp == stamp
                    && matches!(item.phase, Phase::Held | Phase::Skipped | Phase::Failed)
            })
        };
        let mut seen: BTreeSet<(&str, &str)> = BTreeSet::new();
        let resumed: Vec<String> = self
            .resuming
            .resumed
            .iter()
            .filter(|(microspace, stamp)| !ended_otherwise(microspace, stamp))
            .filter(|(microspace, stamp)| seen.insert((microspace.as_str(), stamp.as_str())))
            .map(|(microspace, stamp)| {
                self.resume_label(microspace, stamp)
                    .unwrap_or_else(|| format!("{microspace}/{stamp}"))
            })
            .collect();
        // held, skipped and failed are not deduped: `resume_limits` gives an
        // agent a second item only when its first is no longer open, so two
        // entries for one agent are two holds, not one counted twice
        let listed = |phase: Phase| -> Vec<ResumeEntry> {
            items
                .iter()
                .filter(|item| item.phase == phase)
                .map(|item| ResumeEntry {
                    agent: self
                        .resume_label(&item.microspace, &item.stamp)
                        .unwrap_or_else(|| item.label()),
                    reason: item
                        .reason
                        .and_then(|reason| serde_json::to_value(reason).ok())
                        .and_then(|name| name.as_str().map(str::to_owned)),
                    detail: item.detail.clone(),
                })
                .collect()
        };
        let (held, skipped, failed) = (
            listed(Phase::Held),
            listed(Phase::Skipped),
            listed(Phase::Failed),
        );
        self.audit_resume_queue(
            self.resuming.mode.name(),
            &resumed,
            &held,
            &skipped,
            &failed,
        );
    }

    /// an agent's address as it is now (`CODE/name`), as `resume_item` gives
    /// it: none when its microspace or conversation can't be found
    fn resume_label(&self, microspace: &str, stamp: &str) -> Option<String> {
        let (location, dir) = self.locate(microspace).ok()?;
        let convos = self.convos(&location, &dir);
        agents::address_in(&convos, &self.code_of(&location), stamp)
    }
}

