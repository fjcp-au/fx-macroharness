//! A slow microspace walk and a slow hub turn, logged (063939), so a stall
//! shows in the log without a process sample
//!
//! - **A walk** (`Hub::microspaces`) over `Settings::SLOW_WALK` is an `info`
//!   line: its time and the microspaces it found
//! - **A turn** of the run loop over `Settings::SLOW_TURN` is a `warn` line: its
//!   time and the kind of message it handled; it is timed from when the
//!   message (or the deadline) arrives, never the idle wait before it
//! - **A client line's kind** (115939) is the request's `type`, read when the
//!   line parses (`request_kind`), `unparsed` when it doesn't; the line says
//!   how long the handling took and how long the ticks after it took
//! - **A step** of the turn's pass (214230) over `Settings::SLOW_STEP` is kept
//!   with its time; the turn's line names the steps, with the live-session
//!   count; a quick turn logs none, but one line per step per minute names
//!   how often it was slow and its worst time
//! - **The pass** (062147) after a message runs once the gap since the last
//!   pass has passed: the pass's own time times `Settings::PASS_SHARE`, at most
//!   `Settings::PASS_GAP`; a live deadline that came due runs it at once, a
//!   stale one (due when the last pass ran, in the walk it was decided on, and left by it) never does; its share of
//!   the thread is logged each minute (`debug`, `info` over 20%), and the
//!   deadlines' walk is a step named `next_deadline`
//! - **No paths and no agent text** in either line, as the counts line

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::HubMsg;

/// the gap between two lines about one slow step in quick turns
const STEP_LINE_GAP: Duration = Duration::from_secs(60);

/// a pass share over this percent of the thread is an `info` line
const BUSY_PERCENT: f64 = 20.0;

/// the deadlines a pass left: those in `seen` (the walk the pass was decided
/// on) and due at `at`, the pass's `now`, that are still in `all`; one a step
/// of the pass made is live, however old its time (062147)
pub(super) fn stuck(all: &[Instant], seen: &[Instant], at: Instant) -> Vec<Instant> {
    all.iter()
        .copied()
        .filter(|due| *due <= at && seen.contains(due))
        .collect()
}

/// the hub's deadlines, split by what the last pass left due (062147)
///
/// - **stale:** one of the `stuck` deadlines, due when the last pass ran, in
///   the walk it was decided on, and still there after it: the pass has had its chance at it, so it must not
///   run the pass again
/// - **live:** any other; the earliest is kept; one a message just made due
///   is live, however old its time
#[derive(Clone, Copy, Default)]
pub(super) struct Deadlines {
    live: Option<Instant>,
    stale: bool,
}

impl Deadlines {
    /// splits `all` by `stuck`; with no pass run yet nothing is stale
    pub(super) fn split(all: impl Iterator<Item = Instant>, stuck: &[Instant]) -> Self {
        let mut out = Self::default();
        for at in all {
            if stuck.contains(&at) {
                out.stale = true;
            } else if out.live.is_none_or(|live| at < live) {
                out.live = Some(at);
            }
        }
        out
    }

    /// whether a live deadline has come due
    fn due(&self, now: Instant) -> bool {
        self.live.is_some_and(|at| at <= now)
    }
}

/// when the pass of timer steps last started and ended, the gap earned by
/// its time, and whether a message since has left one waiting for the gap's
/// end (214230, 062147)
pub(super) struct Pass {
    /// the `now` of a pass that ran, until the hub takes it (`take_ran`)
    ran: Option<Instant>,
    ended: Instant,
    waiting: bool,
    /// the gap after the last pass: its time times the share, never over
    /// the ceiling
    gap: Duration,
}

impl Pass {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            ran: None,
            ended: now,
            waiting: false,
            gap: Duration::ZERO,
        }
    }

    /// the `now` of a pass that ran since the last call: what its steps
    /// compared against
    pub(super) fn take_ran(&mut self) -> Option<Instant> {
        self.ran.take()
    }

    /// whether the pass runs in this turn: when no message brought it (a
    /// deadline woke the loop), when a live deadline has come due, or when
    /// the earned gap has passed since the last pass; otherwise it stays
    /// waiting
    pub(super) fn due(&mut self, now: Instant, message: bool, deadlines: &Deadlines) -> bool {
        let run = !message
            || deadlines.due(now)
            || now.saturating_duration_since(self.ended) >= self.gap;
        self.waiting = !run;
        if run {
            self.ran = Some(now);
        }
        run
    }

    /// the pass ran for `took`, ending now: the gap after it is `took` times
    /// `share`, at most `ceiling`
    pub(super) fn ended(&mut self, now: Instant, took: Duration, share: u32, ceiling: Duration) {
        self.ended = now;
        self.waiting = false;
        self.gap = took.saturating_mul(share).min(ceiling);
    }

    /// when the loop wakes next: the least of
    /// - the earliest live deadline
    /// - the gap's end, when a pass is waiting
    /// - the ceiling after the last pass, when a stale deadline exists (never
    ///   the earned gap, so a stuck deadline can't spin an idle hub)
    pub(super) fn wake(&self, deadlines: &Deadlines, ceiling: Duration) -> Option<Instant> {
        let gap_end = self.waiting.then_some(self.ended + self.gap);
        let stale = deadlines.stale.then_some(self.ended + ceiling);
        [deadlines.live, gap_end, stale].into_iter().flatten().min()
    }
}

/// the share of the hub's thread the pass takes, counted over a minute
#[derive(Default)]
pub(super) struct PassShare {
    since: Option<Instant>,
    took: Duration,
}

impl PassShare {
    /// adds a pass; at the minute's end returns its line and whether it is
    /// an `info` (over 20%) rather than a `debug`
    pub(super) fn add(&mut self, now: Instant, took: Duration) -> Option<(bool, String)> {
        let since = *self.since.get_or_insert(now);
        self.took += took;
        let span = now.saturating_duration_since(since);
        if span < STEP_LINE_GAP {
            return None;
        }
        let percent = self.took.as_secs_f64() * 100.0 / span.as_secs_f64();
        let line = format!(
            "hub pass: {} ms in {} s, {percent:.1}% of the thread",
            self.took.as_millis(),
            span.as_secs()
        );
        self.since = Some(now);
        self.took = Duration::ZERO;
        Some((percent > BUSY_PERCENT, line))
    }
}

/// the slow steps of the turn under way, and each step's minute so far
#[derive(Default)]
pub(super) struct Steps {
    turn: Vec<(&'static str, Duration)>,
    minute: BTreeMap<&'static str, Minute>,
}

struct Minute {
    since: Instant,
    count: u32,
    worst: Duration,
}

impl Steps {
    /// a step's time, kept when it is over `limit`
    pub(super) fn record(&mut self, name: &'static str, took: Duration, limit: Duration) {
        if took > limit {
            self.turn.push((name, took));
        }
    }

    /// the turn's slow steps, as a suffix for its line; empty when none
    pub(super) fn turn_suffix(&self, live: usize) -> String {
        if self.turn.is_empty() {
            return String::new();
        }
        let steps: Vec<String> = self
            .turn
            .iter()
            .map(|(name, took)| format!("{name} {} ms", took.as_millis()))
            .collect();
        format!(": slow steps {} ({live} live sessions)", steps.join(", "))
    }

    /// ends the turn: its slow steps count in their minutes, and the lines
    /// of the minutes that are over are returned; with `logged` true the
    /// turn's own line named them, so they only count
    pub(super) fn finish(&mut self, now: Instant, logged: bool, live: usize) -> Vec<String> {
        let mut lines = Vec::new();
        for (name, took) in std::mem::take(&mut self.turn) {
            let minute = self.minute.entry(name).or_insert(Minute {
                since: now,
                count: 0,
                worst: Duration::ZERO,
            });
            minute.count += 1;
            minute.worst = minute.worst.max(took);
            if !logged && now.duration_since(minute.since) >= STEP_LINE_GAP {
                lines.push(format!(
                    "slow hub step {name}: {} times in {} s, worst {} ms ({live} live sessions)",
                    minute.count,
                    now.duration_since(minute.since).as_secs(),
                    minute.worst.as_millis()
                ));
                minute.since = now;
                minute.count = 0;
                minute.worst = Duration::ZERO;
            }
        }
        lines
    }
}

/// a start, attach or queue-start that waited over this long in the hub's
/// queue is a warning (220502)
pub(super) const SLOW_QUEUE_WAIT: Duration = Duration::from_secs(10);

/// the line for a start, attach or queue-start taken from the hub's queue: how
/// long it waited since its client sent it (the caller picks the requests, so
/// the log doesn't grow with every input line); the flag is true for a warning
pub(super) fn queue_wait_line(
    kind: &str,
    req: Option<&str>,
    client: u64,
    waited: Duration,
) -> (bool, String) {
    let req = req.unwrap_or("-");
    (
        waited > SLOW_QUEUE_WAIT,
        format!(
            "request {kind} (req {req}, client {client}) taken after {} ms in the queue",
            waited.as_millis()
        ),
    )
}

/// the walk's line, when it took over `limit`
pub(super) fn walk_line(took: Duration, limit: Duration, found: usize) -> Option<String> {
    (took > limit).then(|| {
        format!(
            "slow microspace walk: {} ms, {found} microspaces found",
            took.as_millis()
        )
    })
}

/// the turn's line, when it took over `limit`; `kind` names what it handled,
/// `handle` is the time of the handling alone, the rest being the ticks
pub(super) fn turn_line(
    took: Duration,
    handle: Duration,
    limit: Duration,
    kind: &str,
) -> Option<String> {
    (took > limit).then(|| {
        format!(
            "slow hub turn: {} ms, handling {kind}: handle {} ms, ticks {} ms",
            took.as_millis(),
            handle.as_millis(),
            took.saturating_sub(handle).as_millis()
        )
    })
}

/// what a turn handled, with the request's kind for a client line
pub(super) fn named(kind: &str, request: Option<&str>) -> String {
    match request {
        Some(request) => format!("{kind} ({request})"),
        None => kind.to_owned(),
    }
}

/// a client line's request with the client that sent it (175626), so a
/// repeating request is traced to its sender; other turns have no client
pub(super) fn with_client(request: Option<String>, client: Option<u64>) -> Option<String> {
    match (request, client) {
        (Some(request), Some(client)) => Some(format!("{request}, client {client}")),
        (request, _) => request,
    }
}

/// the `type` of a client line that parsed as a request: only a name of the
/// protocol's, so a line's own text never reaches the log
pub(super) fn request_kind(line: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Tag<'a> {
        #[serde(borrow, rename = "type")]
        kind: &'a str,
    }
    match serde_json::from_str::<Tag>(line) {
        Ok(tag)
            if !tag.kind.is_empty()
                && tag.kind.len() <= 40
                && tag
                    .kind
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'-') =>
        {
            tag.kind.to_owned()
        }
        _ => "unknown".to_owned(),
    }
}

/// the kind of message a turn handles, for its line; `timer` when the turn
/// came from a deadline, with no message
pub(super) fn kind(msg: Option<&HubMsg>) -> &'static str {
    let Some(msg) = msg else {
        return "timer";
    };
    match msg {
        HubMsg::Connected { .. } => "connected",
        HubMsg::Resumed { .. } => "resumed",
        HubMsg::Line { .. } => "client line",
        HubMsg::Lost { .. } => "lost",
        HubMsg::Closed { .. } => "closed",
        HubMsg::Output { .. } => "session output",
        HubMsg::Stderr { .. } => "session stderr",
        HubMsg::Exited { .. } => "exited",
        HubMsg::ShellLink { .. } => "shell link",
        HubMsg::MicrospaceMade { .. } => "microspace made",
        HubMsg::Deleted { .. } => "deleted",
        HubMsg::Archived { .. } => "archived",
        HubMsg::KeptMailArchived { .. } => "kept mail archived",
        HubMsg::ArchiveSwept { .. } => "archive swept",
        HubMsg::Renamed { .. } => "renamed",
        HubMsg::Copied { .. } => "copied",
        HubMsg::MoveRenamed { .. } => "move renamed",
        HubMsg::Switched { .. } => "switched",
        HubMsg::AccountSet { .. } => "account set",
        HubMsg::RecipientSet { .. } => "recipient set",
        HubMsg::Surfaced(_) => "surfaced",
        HubMsg::Refused { .. } => "refused",
        HubMsg::Pushed { .. } => "pushed",
        HubMsg::Chore { .. } => "chore",
        HubMsg::Processes(_) => "processes",
        HubMsg::Ignored { .. } => "ignored",
        HubMsg::Disk { .. } => "disk",
        HubMsg::ReminderRan { .. } => "reminder ran",
        HubMsg::Shutdown => "shutdown",
    }
}
