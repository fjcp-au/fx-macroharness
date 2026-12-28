//! What the hub did, counted and logged once a minute (115119), so a CPU
//! spike can be read from the log alone: events in (client lines and
//! session output among them), tree builds and the disk reads among them,
//! level refreshes, and lines sent to clients
//!
//! - **The log line:** at `info`, at the first turn of the run loop a
//!   minute or more after the last, with the seconds it covers
//! - **Client lines by kind:** the line ends with the three commonest request
//!   kinds (`rescan 18, input 2`, `none` for no client line); a line that
//!   doesn't parse is `unparsed` (115939)
//! - **A quiet minute** (no event in) logs nothing

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::{Hub, HubMsg};

/// how often the counts are logged
const EVERY: Duration = Duration::from_secs(60);

/// the counts since `since`
pub(super) struct Counts {
    since: Instant,
    /// messages the run loop handled
    events: u64,
    /// of them, lines from clients
    lines: u64,
    /// of them, session output
    outputs: u64,
    /// sidebar trees built (`hub::nav`)
    pub(super) builds: u64,
    /// of them, the ones that read the agents from disk
    pub(super) reads: u64,
    /// open levels refreshed (`hub::levels`)
    pub(super) levels: u64,
    /// lines sent to clients, as the clients' count stood at `since`
    sent: u64,
    /// client lines by request kind (115939)
    kinds: BTreeMap<String, u64>,
    /// the kind of the client line this turn handled; the run loop takes it
    /// right after the handling, before `counts_tick` can start the counts afresh
    pub(super) turn_kind: Option<String>,
}

impl Counts {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            since: now,
            events: 0,
            lines: 0,
            outputs: 0,
            builds: 0,
            reads: 0,
            levels: 0,
            sent: 0,
            kinds: BTreeMap::new(),
            turn_kind: None,
        }
    }

    /// the kind of a client line the hub is about to handle
    pub(super) fn request(&mut self, kind: String) {
        *self.kinds.entry(kind.clone()).or_insert(0) += 1;
        self.turn_kind = Some(kind);
    }

    /// the three commonest kinds, e.g. `rescan 18, star 3, input 2`
    pub(super) fn top_kinds(&self) -> String {
        let mut kinds: Vec<(&String, &u64)> = self.kinds.iter().collect();
        kinds.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        if kinds.is_empty() {
            return "none".into();
        }
        kinds
            .iter()
            .take(3)
            .map(|(kind, count)| format!("{kind} {count}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// a message the run loop is about to handle
    pub(super) fn event(&mut self, msg: &HubMsg) {
        self.events += 1;
        match msg {
            HubMsg::Line { .. } => self.lines += 1,
            HubMsg::Output { .. } => self.outputs += 1,
            _ => {}
        }
    }
}

impl Hub {
    /// the counts logged and started again, once a minute has passed
    pub(super) fn counts_tick(&mut self, now: Instant) {
        let counts = &self.counts;
        let took = now.saturating_duration_since(counts.since);
        if took < EVERY {
            return;
        }
        let sent = self.clients.2.get();
        if counts.events > 0 {
            tracing::info!(
                "in the last {}s: {} events in ({} client lines, {} session output), {} tree builds ({} reading the agents), {} level refreshes, {} lines sent; client lines by kind: {}",
                took.as_secs(),
                counts.events,
                counts.lines,
                counts.outputs,
                counts.builds,
                counts.reads,
                counts.levels,
                sent.saturating_sub(counts.sent),
                counts.top_kinds()
            );
        }
        self.counts = Counts {
            sent,
            ..Counts::new(now)
        };
    }
}
