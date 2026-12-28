//! The hub's side of pacing to the quota (design: the suite's design repo's
//! `docs/2026-11-28-pace-to-quota-design.md`; wire: fx-microprotocol's
//! `docs/pacing.md`). The calculation is `pacer`'s, pure; here it is fed and
//! acted on.
//!
//! - **The inputs:** the usage figures the resume queue reads (the gauge's
//!   and the cores' newest, the active account's; the Claude subscription's
//!   alone), the spend, and the agents
//!   in a turn (working, waiting or at an approval; one at the cold-resume
//!   gate is not: that gate gives its slot back)
//! - **An API provider:** when the agents wanting a slot (in a turn, granted
//!   a line whose turn hasn't shown, held, or asking for one now) are all on
//!   a provider that reports no usage (`provider-changed.usage_limits`
//!   `false`: an API key), the subscription's figures are not what they
//!   spend: none is read, so `api_slots` stands (a stale rejected figure
//!   would stop them); one agent on the subscription among them, and its
//!   figures pace them all; an agent whose provider hasn't said
//!   (`usage_limits` absent) counts as on the subscription
//! - **The hold:** a harness-started line (a task, a carry-on, a mail nudge)
//!   for an idle agent waits in `submit_if_idle` while no slot is free; its
//!   summary says `held: "pace"`; a watcher's line is never held; a
//!   window-limited agent whose resume try waits for a slot says it too
//!   (180610, from the queue's own hold, `resume_pace_held`), and reads
//!   paused-by-pacer
//! - **The grant:** one place hands out the slots, in rank order (engineers,
//!   then reviewers, then helpers; warm before cold; then the longest
//!   waiting), on the minute tick, when an agent goes in or out of a turn,
//!   and when a session ends; a line granted counts as in use for a minute,
//!   until its turn shows
//! - **Privileged:** the coordinator (`[pacing] coordinator`: its `comms`
//!   agent, and the agent its inbox is addressed to, both on purpose) and an
//!   agent the human typed to in the last 15 minutes wait only at 0 slots
//! - **The stale-rejected probe** (`hub::resuming`, 044714) takes a slot
//!   even at 0 slots, Stopped included (`pace_admit_as` with `probe`): one
//!   per `RETRY_AFTER` across the queue, the coordinator's agents first
//!   (`pacing_probe_order`)
//! - **Economy** runs no helper
//! - **The resume queue** (`hub::resuming`) starts no more than the free
//!   slots while the policy holds; under `off` it keeps its own rule
//! - **Kept** in `macroharness/pacing/<key>.json` under the state directory,
//!   one file per macrospace (the key: its root's SHA-256, cut to 16 hex):
//!   the policy chosen, the override, the recent figures; written through a
//!   temporary name unique to the writer; a file that can't be read is
//!   logged and the pacing starts from the config's
//! - **Several windows:** each macrospace's harness paces the one account by
//!   itself, so two at once may together run more turns than either allows
//! - **The day** of the credit rule is the system's local day (UTC when the
//!   system gives no offset)
//! - **Shown:** the `pacing` event to every client (a last value, replayed on
//!   connect), a push when the speed is Stopped and when an override ends
//! - **Changed** by a client's `pacing-set` (the human's) or a MICA's (the
//!   `set-pacing` tool), each an audit line naming the client that answered
//! - **A MICA's change needs a watcher's yes:** a `decide` approve, by ask
//!   id, to that very change; a typed answer never counts; the yes counts
//!   once, and a newer approval, MICA's next hello or a minute's wait voids
//!   it
//! - **Which accounts are spent** (`[pacing] accounts`, 213420): `accounts`
//! - **The switch between them** (213420): `switch`, on the minute tick and
//!   when the active account's figures arrive; the latest switch is every
//!   `pacing` event's `account_switch`

pub(super) mod accounts;
pub(super) mod pacer;
pub(super) mod switch;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use microprotocol::agents::AgentState;
use microprotocol::pacing::{Change, Pacing, Policy, Speed};
use microprotocol::ui_events::{Event as Line, Request, USAGE_SOURCE_CLAUDE_SUBSCRIPTION};
use microprotocol_util::audit::KIND_HARNESS;
use serde_json::{json, Value};

use super::{auditing, limits, Hub, Session};
use macroharness_push::Message;
use macroharness_prompts::idle::Source;
use macroharness_wire::kind::{Asked, ClientId};
use macroharness_wire::wire::Outbound;

use pacer::{Class, Input, Kept, Pacer, Waiting};

/// where the pacer keeps its state, under the state directory: a file per
/// macrospace
pub(super) const PACING_DIR: &str = "macroharness/pacing";

/// the hex of a macrospace root's SHA-256 kept in its file's name
const KEY_LEN: usize = 16;

/// how long a granted line counts as in use before its turn shows
const PENDING_FOR: i64 = 60;

/// an agent the human typed to this recently waits only at 0 slots
const TYPED_FOR: i64 = 15 * 60;

/// the tick: the calculation again, and the grant
const TICK: Duration = Duration::from_secs(60);

/// the setter of a client's change: the human
const FELIX: &str = microprotocol::agents::STARTER_FELIX;

/// how long a watcher's yes to a pacing approval waits for MICA's
/// `pacing-set` before it is void
const YES_FOR: i64 = 60;

/// a watcher's `decide` yes to a MICA's pacing approval, until its
/// `pacing-set` takes it
#[derive(Clone, Debug)]
pub(super) struct PacingYes {
    /// the approval's ask id
    ask: String,
    /// its subject (`set-pacing: ...`, or `set-pacing --- pacing-set {...}`)
    subject: String,
    /// the client that answered
    client: ClientId,
    /// a phone's (a client that registered a push token), or a Mac's
    phone: bool,
    /// whether that client came over the network
    remote: bool,
    /// when, in the pacer's epoch seconds
    at: i64,
}

/// the clock the pacer reads: epoch seconds
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// the hub's pacing state
pub(super) struct PacingState {
    /// made at first use, from the settings and `pacing.json`
    pacer: Option<Pacer>,
    /// the sessions held, and since when
    held: BTreeMap<String, i64>,
    /// the sessions granted a line, and when, until their turn shows
    granted: BTreeMap<String, i64>,
    /// the sessions that left a turn in this process (their core runs)
    warm: BTreeSet<String>,
    /// each session's in-a-turn, as last seen
    in_turn: BTreeMap<String, bool>,
    /// the MICA sessions offered `pacing`
    offered: BTreeSet<String>,
    /// each session's watcher's yes to its pacing approval, not yet taken
    yes: BTreeMap<String, PacingYes>,
    /// the state the clients were last told
    last: Option<Pacing>,
    /// what `pacing.json` holds
    saved: Option<Kept>,
    /// the next tick
    next_at: Option<Instant>,
    /// the `[pacing] accounts` names the record doesn't hold, logged once
    pub(super) unknown_accounts: BTreeSet<String>,
    /// the switch between `[pacing] accounts`
    pub(super) switching: switch::Switching,
    /// epoch seconds (a test's fake clock)
    pub(super) clock: Clock,
}

impl Default for PacingState {
    fn default() -> Self {
        Self {
            pacer: None,
            held: BTreeMap::new(),
            granted: BTreeMap::new(),
            warm: BTreeSet::new(),
            in_turn: BTreeMap::new(),
            offered: BTreeSet::new(),
            yes: BTreeMap::new(),
            last: None,
            saved: None,
            next_at: None,
            unknown_accounts: BTreeSet::new(),
            switching: switch::Switching::default(),
            clock: Arc::new(|| {
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX))
            }),
        }
    }
}

impl PacingState {
    pub(super) fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    /// the MICA session was offered `pacing`
    pub(super) fn offer(&mut self, session: &str) {
        self.offered.insert(session.to_owned());
    }

    /// the session is held now
    pub(super) fn holds(&self, session: &str) -> bool {
        self.held.contains_key(session)
    }

    /// the state the clients were last told (replayed on connect)
    pub(super) fn last(&self) -> Option<&Pacing> {
        self.last.as_ref()
    }

    /// the warm sessions held for a slot (they go before the resume queue)
    pub(super) fn warm_held(&self) -> usize {
        self.held.keys().filter(|session| self.warm.contains(*session)).count()
    }

    /// the next tick
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.next_at
    }
}

/// a session's summary, its agent's (a file's view runs none)
fn summary_of(live: &Session) -> Option<Value> {
    if live.viewing.is_some() {
        return None;
    }
    live.runtime.summary()
}

/// the state a session's agent is in
fn state_of(live: &Session) -> Option<AgentState> {
    serde_json::from_value(summary_of(live)?.get("state")?.clone()).ok()
}

/// the session's agent spends the subscription: its provider reports usage
/// (`usage_limits` `true`), or hasn't said (absent, or nothing told yet);
/// only `false`, an API key, does not
fn on_subscription(live: &Session) -> bool {
    spends_subscription(
        summary_of(live).and_then(|summary| summary.get("usage_limits").and_then(Value::as_bool)),
    )
}

/// a provider's `usage_limits` says it spends the subscription: only
/// `Some(false)`, an API key, does not (absent counts as on it)
pub(super) fn spends_subscription(usage_limits: Option<bool>) -> bool {
    usage_limits != Some(false)
}

/// a session's provider and whether it spends the subscription, as its
/// summary says (a file's view runs none)
pub(super) fn provider_of(live: &Session) -> (Option<String>, Option<bool>) {
    let Some(summary) = summary_of(live) else {
        return (None, None);
    };
    (
        summary
            .get("provider")
            .and_then(Value::as_str)
            .map(str::to_owned),
        summary.get("usage_limits").and_then(Value::as_bool),
    )
}

/// a reviewer's role: the old `review`, or a role named for one
/// (`code-reviewer`, `design-reviewer`, 135630)
fn reviews(role: &str) -> bool {
    role == "review" || role.ends_with("reviewer")
}

/// the local day at `now` (days since the epoch, at the system's offset
/// then; UTC when the system gives none)
fn local_day(now: i64) -> i64 {
    (now + local_offset(now)).div_euclid(86_400)
}

/// the system's offset from UTC at `now`, in seconds
fn local_offset(now: i64) -> i64 {
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(now).unwrap_or(0));
    microprotocol_util::clock::LocalTime::at(at).offset
}

/// the key of a macrospace's pacing file: the first `KEY_LEN` hex digits of
/// the SHA-256 of its root, canonicalised first (a link, a trailing `/`), so
/// one macrospace has one file; the root as given when it can't be
fn pacing_key(root: &Path) -> String {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut hex = macroharness_spaces::ident::sha256_hex(root.as_os_str().as_encoded_bytes());
    hex.truncate(KEY_LEN);
    hex
}

/// the session has harness work waiting (a task, a carry-on, a mail
/// nudge), and no watcher's line, which is never held
pub(super) fn wants(live: &Session) -> bool {
    !live.queue.has(Source::Watcher)
        && (live.held_task.is_some() || live.held_note.is_some() || !live.queue.is_empty())
}

/// what the pacer is configured with: `[pacing]`, the defaults filled in
fn config_of(given: &macroharness_spaces::config::Pacing) -> pacer::Config {
    let default = pacer::Config::default();
    pacer::Config {
        policy: given.policy.unwrap_or(default.policy),
        max_slots: given.max_slots.unwrap_or(default.max_slots),
        reserve: given.reserve.unwrap_or(default.reserve),
        credit_per_day: given.credit_per_day.unwrap_or(default.credit_per_day),
        api_slots: given.api_slots.unwrap_or(default.api_slots),
    }
}

/// the pacing file, if it can be read; one that can't is logged, and the
/// pacing starts from the config's
fn load(path: &Path) -> Option<Kept> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str(&text) {
        Ok(kept) => Some(kept),
        Err(error) => {
            tracing::warn!(
                "can't read {}, so the pacing starts from the config's: {error}",
                path.display()
            );
            None
        }
    }
}

/// the writes so far, for a temporary name unique to this one
static SAVES: AtomicU64 = AtomicU64::new(0);

/// write the pacing file whole: a temporary file named for this process and
/// write, synced, renamed over it
fn save(path: &Path, kept: &Kept) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let count = SAVES.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{count}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(kept).map_err(std::io::Error::other)?;
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// the speed as words, for the pushes
fn speed_words(speed: Speed) -> String {
    serde_json::to_value(speed)
        .ok()
        .and_then(|value| value.as_str().map(|word| word.replace('-', " ")))
        .unwrap_or_else(|| "unknown".into())
}

/// a pacing state, its time aside (a new figure alone is no change)
fn same(a: &Pacing, b: &Pacing) -> bool {
    Pacing {
        observed_at: 0,
        ..a.clone()
    } == Pacing {
        observed_at: 0,
        ..b.clone()
    }
}

impl Hub {
    /// the pacer's clock: epoch seconds
    pub(super) fn pacing_now(&self) -> i64 {
        (self.pacing.clock)()
    }

    /// the macrospace's own pacing file
    fn pacing_file(&self) -> PathBuf {
        self.settings
            .state_dir
            .join(PACING_DIR)
            .join(format!("{}.json", pacing_key(&self.settings.root)))
    }

    /// the pacer, made at first use
    fn pacer(&mut self) -> &mut Pacer {
        if self.pacing.pacer.is_none() {
            let now = self.pacing_now();
            let kept = load(&self.pacing_file()).unwrap_or_default();
            self.pacing.saved = Some(kept.clone());
            let config = config_of(&self.settings.pacing);
            self.pacing.pacer = Some(Pacer::new(config, kept, now));
        }
        self.pacing.pacer.as_mut().expect("just made")
    }

    /// the session is in a turn (working, waiting, at an approval; not at
    /// the cold-resume gate)
    pub(super) fn pacing_in_turn(&self, session: &str) -> bool {
        let Some(live) = self.sessions.get(session) else {
            return false;
        };
        match state_of(live) {
            Some(AgentState::Approval) => !self.asks.get(session).is_some_and(|ask| ask.cold),
            Some(state) => super::resuming::mid_turn(state),
            None => false,
        }
    }

    /// the agents in a turn
    pub(super) fn pacing_in_use(&self) -> u32 {
        let count = self
            .sessions
            .keys()
            .filter(|session| self.pacing_in_turn(session))
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// the lines granted in the last minute whose turns haven't shown yet
    fn pacing_pending(&self, besides: Option<&str>) -> u32 {
        let now = self.pacing_now();
        let count = self
            .pacing
            .granted
            .iter()
            .filter(|(session, at)| {
                Some(session.as_str()) != besides
                    && now - **at < PENDING_FOR
                    && self.sessions.contains_key(session.as_str())
                    && !self.pacing_in_turn(session)
                    && !self.asks.get(session.as_str()).is_some_and(|ask| ask.cold)
            })
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// the policy, as last worked out, holds lines (not `off`)
    pub(super) fn pacing_holds(&self) -> bool {
        self.pacing.last.as_ref().is_some_and(Pacing::holds)
    }

    /// whether the subscription's figures pace the turns: any agent wanting
    /// a slot is on it (in a turn, granted a line whose turn hasn't shown,
    /// held, or `asking` now), or none wants one; else they are all on an
    /// API provider, and `api_slots` stands. All of them together, so one
    /// API agent working can't let the subscription's agents run on
    /// `api_slots`
    fn pacing_on_subscription(&self, asking: Option<&str>) -> bool {
        let now = self.pacing_now();
        let mut considered = self
            .sessions
            .iter()
            .filter(|(session, _)| {
                let session = session.as_str();
                asking == Some(session)
                    || self.pacing_in_turn(session)
                    || self.pacing.held.contains_key(session)
                    || self
                        .pacing
                        .granted
                        .get(session)
                        .is_some_and(|at| now - *at < PENDING_FOR)
            })
            .map(|(_, live)| live)
            .peekable();
        considered.peek().is_none() || considered.any(on_subscription)
    }

    /// the slots free now, as last worked out: what the resume queue may
    /// start while the policy holds
    pub(super) fn pacing_free(&self) -> u32 {
        let slots = self.pacing.last.as_ref().map_or(0, |pacing| pacing.slots);
        slots.saturating_sub(self.pacing_in_use() + self.pacing_pending(None))
    }

    /// the figures the pacer reads: the resume queue's
    fn pacing_spend(&self) -> Option<microprotocol::ui_events::UsageSpend> {
        self.spend
            .get(USAGE_SOURCE_CLAUDE_SUBSCRIPTION)
            .or_else(|| self.spend.values().next())
            .cloned()
    }

    /// work the pacing out now: the clients told of a change, `pacing.json`
    /// saved, the pushes; never the grant
    pub(super) fn pacing_compute(&mut self) {
        self.pacing_compute_asked(None);
    }

    /// `pacing_compute`, with the session `asking` for a slot now counted
    /// among the agents wanting one
    fn pacing_compute_asked(&mut self, asking: Option<&str>) {
        let now = self.pacing_now();
        // the subscription's quota is what is paced (an API provider's
        // figures, if any, are not: `api_slots` stands for it, and for
        // agents all on an API provider)
        let figures = if self.pacing_on_subscription(asking) {
            self.current_figures(Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION))
        } else {
            Vec::new()
        };
        let spend = self.pacing_spend();
        let in_use = self.pacing_in_use();
        let held = u32::try_from(self.pacing.held.len()).unwrap_or(u32::MAX);
        let wanting = held.saturating_add(self.pacing_pending(None));
        let account = self.account_active().map(str::to_owned);
        // another account free to switch to: this one is used to 100% (091334)
        let reserve = self.pacing.switching.to_the_full.then_some(0.0);
        let ended = self.pacer().expire(now);
        let mut pacing = self.pacer().compute(
            Input {
                figures: &figures,
                spend: spend.as_ref(),
                in_use,
                wanting,
                today: local_day(now),
                account: account.as_deref(),
                reserve,
            },
            now,
        );
        pacing.account_switch = self.pacing.switching.last.clone();
        if let Some(ended) = ended {
            let text = format!(
                "Pace: the {} override has ended; back to {}",
                policy_word(ended.policy),
                policy_word(pacing.effective_policy())
            );
            self.pacing_push(text);
        }
        let before = self.pacing.last.clone();
        let changed = before.as_ref().is_none_or(|before| !same(before, &pacing));
        self.pacing.last = Some(pacing.clone());
        if changed {
            self.clients
                .send_all(&Outbound::Pacing(Box::new(pacing.clone())));
        }
        let kept = self.pacer().kept().clone();
        if self.pacing.saved.as_ref() != Some(&kept) {
            match save(&self.pacing_file(), &kept) {
                Ok(()) => self.pacing.saved = Some(kept),
                Err(error) => tracing::warn!("can't save the pacing: {error}"),
            }
        }
        let speed_before = before.as_ref().filter(|before| before.holds()).map(|before| before.speed);
        let speed_now = pacing.holds().then_some(pacing.speed);
        if speed_before != speed_now && speed_now == Some(Speed::Stopped) {
            let text = match pacing
                .windows
                .iter()
                .filter(|window| window.slots == Some(0))
                .find_map(|window| window.resets_at)
            {
                Some(resets_at) => format!(
                    "Pace: stopped, no agent starts a turn; until {}",
                    limits::until_text(resets_at, now)
                ),
                None => "Pace: stopped, no agent starts a turn".into(),
            };
            self.pacing_push(text);
        }
        // the held rows show it, or show it no more
        if before.as_ref().map(Pacing::holds) != Some(pacing.holds()) {
            let held: Vec<String> = self.pacing.held.keys().cloned().collect();
            for session in held {
                self.refresh(&session);
            }
        }
    }

    /// one push to every phone, collapsing the last
    fn pacing_push(&mut self, text: String) {
        let message = Message::Alert {
            text,
            collapse_id: "pacing".into(),
            category: None,
        };
        self.push_all(&message, &json!({}), None);
    }

    /// the coordinator's `comms` or mail recipient, or an agent the human typed
    /// to lately: waits only at 0 slots
    fn pacing_privileged(&self, session: &str, now: i64) -> bool {
        let typed = self
            .sessions
            .get(session)
            .is_some_and(|live| live.typed_at.is_some_and(|at| now - at < TYPED_FOR));
        typed || self.pacing_coordinator(session)
    }

    /// the coordinator's `comms` agent, or the agent its inbox is addressed to
    fn pacing_coordinator(&self, session: &str) -> bool {
        let Some(live) = self.sessions.get(session) else {
            return false;
        };
        let Some(coordinator) = self.settings.pacing.coordinator.as_deref() else {
            return false;
        };
        let microspace = super::starting::microspace_of(live);
        if self.code_of(&microspace) != coordinator {
            return false;
        }
        let Some(stamp) = self.stamp_of(session) else {
            return false;
        };
        let address = self.address_of(session, &microspace, &stamp);
        if address.rsplit('/').next() == Some("comms") {
            return true;
        }
        let conversation = live.conversation.clone().unwrap_or(stamp);
        self.mail.inboxes.iter().any(|inbox| {
            self.location_of(&inbox.path).as_deref() == Some(microspace.as_str())
                && inbox
                    .recipient
                    .as_deref()
                    .is_some_and(|recipient| self.is_recipient(&microspace, recipient, &conversation))
        })
    }

    /// the session's class and place in the line
    fn pacing_waiting(&self, session: &str, now: i64) -> Waiting {
        let live = self.sessions.get(session);
        let fields = live.and_then(|live| live.agent_fields.as_ref().map(|(_, fields)| fields));
        let helper = fields
            .and_then(|fields| fields.starter.as_deref())
            .is_some_and(|starter| starter != FELIX);
        let coordinator = self.settings.pacing.coordinator.as_deref();
        let reviewer = fields
            .and_then(|fields| fields.role.as_ref())
            .is_some_and(|role| reviews(role.as_str()))
            || live.is_some_and(|live| {
                let microspace = super::starting::microspace_of(live);
                coordinator.is_some_and(|code| self.code_of(&microspace) == code)
                    || self.stamp_of(session).is_some_and(|stamp| {
                        self.address_of(session, &microspace, &stamp)
                            .rsplit('/')
                            .next()
                            .is_some_and(|name| name.starts_with("reviewer"))
                    })
            });
        let class = if helper {
            Class::Helper
        } else if reviewer {
            Class::Reviewer
        } else {
            Class::Engineer
        };
        Waiting {
            class,
            warm: self.pacing.warm.contains(session),
            since: self.pacing.held.get(session).copied().unwrap_or(now),
        }
    }

    /// may the session's harness line go now? If not, it is held (its
    /// summary says so); if so, the slot is its for a minute
    pub(super) fn pace_admit(&mut self, session: &str) -> bool {
        self.pace_admit_as(session, false)
    }

    /// `pace_admit`; with `probe`, the stale-rejected probe (044714), which
    /// the resume queue allows one of per `RETRY_AFTER`: admitted at any
    /// slots, 0 and Stopped included, since only a request brings a newer
    /// figure
    pub(super) fn pace_admit_as(&mut self, session: &str, probe: bool) -> bool {
        self.pacing_compute_asked(Some(session));
        let now = self.pacing_now();
        let Some(pacing) = self.pacing.last.clone() else {
            return true;
        };
        if !pacing.holds() {
            if self.pacing.held.remove(session).is_some() {
                self.refresh(session);
            }
            return true;
        }
        let economy = pacing.effective_policy() == Policy::Economy;
        let me = self.pacing_waiting(session, now);
        let admit = if probe {
            true
        } else if self.pacing_privileged(session, now) {
            pacing.slots > 0
        } else if economy && me.class == Class::Helper {
            false
        } else {
            let used = self.pacing_in_use() + self.pacing_pending(Some(session));
            let free = pacing.slots.saturating_sub(used);
            usize::try_from(free).unwrap_or(usize::MAX) > self.pacing_ahead(session, now)
        };
        if admit {
            let was = self.pacing.held.remove(session).is_some();
            self.pacing.granted.insert(session.to_owned(), now);
            if was {
                self.refresh(session);
            }
        } else if !self.pacing.held.contains_key(session) {
            self.pacing.held.insert(session.to_owned(), now);
            self.refresh(session);
        }
        admit
    }

    /// the held sessions ranked ahead of `session`: a held session gone, or
    /// wanting no more, is not ahead (the grant clears it), nor a helper
    /// under `economy`
    pub(super) fn pacing_ahead(&self, session: &str, now: i64) -> usize {
        let economy = self
            .pacing
            .last
            .as_ref()
            .is_some_and(|pacing| pacing.effective_policy() == Policy::Economy);
        let me = self.pacing_waiting(session, now);
        self.pacing
            .held
            .keys()
            .filter(|other| other.as_str() != session)
            .filter(|other| self.pace_wants(other))
            .map(|other| self.pacing_waiting(other, now))
            .filter(|other| !(economy && other.class == Class::Helper))
            .filter(|other| other.rank() < me.rank())
            .count()
    }

    /// `sessions` in the order a stale-rejected probe picks them: the
    /// coordinator's agents first, then the grant's rank order
    pub(super) fn pacing_probe_order(&self, mut sessions: Vec<String>) -> Vec<String> {
        let now = self.pacing_now();
        sessions.sort_by_cached_key(|session| {
            (
                !self.pacing_coordinator(session),
                self.pacing_waiting(session, now).rank(),
            )
        });
        sessions
    }

    /// the session waits for a slot no more: its hold released
    pub(super) fn pace_release(&mut self, session: &str) {
        if self.pacing.held.remove(session).is_some() {
            self.refresh(session);
        }
    }

    /// the session has a harness line waiting for a slot: its own (`wants`),
    /// or a limited agent's try held for one (`resume_pace_held`); none for
    /// an agent stopped after its turn (`hub::stopping`)
    fn pace_wants(&self, session: &str) -> bool {
        let stopped = self
            .session_stop(session)
            .is_some_and(|stop| stop.state == microprotocol::agents::StopState::Stopped);
        !stopped
            && (self.sessions.get(session).is_some_and(wants) || self.resume_pace_held(session))
    }

    /// hand out the free slots: the held sessions tried in rank order
    pub(super) fn pacing_grant(&mut self) {
        let now = self.pacing_now();
        let gone: Vec<String> = self
            .pacing
            .held
            .keys()
            .filter(|session| !self.sessions.contains_key(session.as_str()) || !self.pace_wants(session))
            .cloned()
            .collect();
        for session in gone {
            self.pacing.held.remove(&session);
            self.refresh(&session);
        }
        let mut order: Vec<((Class, bool, i64), String)> = self
            .pacing
            .held
            .keys()
            .map(|session| (self.pacing_waiting(session, now).rank(), session.clone()))
            .collect();
        order.sort();
        for (_, session) in order {
            // a limited agent's try goes back through the queue
            if self.resume_pace_held(&session) {
                self.resume_granted(&session);
            } else {
                self.submit_if_idle(&session);
            }
            self.refresh(&session);
        }
    }

    /// the session's output was taken in: a turn begun or ended changes
    /// the slots in use, so the grant runs again
    pub(super) fn pacing_seen(&mut self, session: &str) {
        let now = self.pacing_in_turn(session);
        let before = self.pacing.in_turn.insert(session.to_owned(), now);
        if before.unwrap_or(false) == now {
            return;
        }
        if now {
            self.pacing.granted.remove(session);
        } else {
            self.pacing.warm.insert(session.to_owned());
            // a turn ended: the Failed wake count goes back to 0
            self.fails_reset_session(session);
        }
        self.pacing_compute();
        self.pacing_grant();
    }

    /// the session ended: its slot is free
    pub(super) fn pacing_gone(&mut self, session: &str) {
        self.pacing.held.remove(session);
        self.pacing.granted.remove(session);
        self.pacing.warm.remove(session);
        self.pacing.offered.remove(session);
        self.pacing.yes.remove(session);
        let was = self.pacing.in_turn.remove(session).unwrap_or(false);
        if was {
            self.pacing_compute();
        }
        self.pacing_grant();
    }

    /// the minute's tick: the account switch's check, the calculation again
    /// (an override past its time ends), and the grant
    pub(super) fn pacing_tick(&mut self, now: Instant) {
        if self.pacing.next_at.is_some_and(|at| now < at) {
            return;
        }
        self.pacing.next_at = Some(now + TICK);
        self.pacing_switch_check();
        self.pacing_compute();
        self.pacing_grant();
    }

    /// apply a change from `by`; the audit line, the new state to every
    /// client, the grant
    fn pacing_apply(
        &mut self,
        change: Change,
        by: &str,
        via: &str,
        answered: Answered,
        who: Option<microprotocol_util::audit::Who>,
    ) -> Result<(), String> {
        let now = self.pacing_now();
        self.pacer().change(change, by, now)?;
        if let (true, Some(who)) = (self.audit.is_on(), who) {
            let change = serde_json::to_value(change).unwrap_or(Value::Null);
            self.audit.append(
                who,
                KIND_HARNESS,
                auditing::fields(vec![
                    ("event", json!("pacing-set")),
                    ("by", json!(by)),
                    ("via", json!(via)),
                    ("change", change),
                    ("client", json!(answered.kind())),
                    ("client_id", json!(answered.client)),
                    ("remote", json!(answered.remote)),
                ]),
            );
        }
        self.pacing_compute();
        self.pacing_grant();
        Ok(())
    }

    /// a client's `pacing-set` (the human's): strict on the wire, no answer
    /// but the new state, to every client
    pub(super) fn pacing_set(&mut self, client: ClientId, change: Change) -> super::Handled {
        let who = self.audit.is_on().then(|| self.harness_who());
        let via = self.via_transcript(client);
        let answered = self.answered_by(client);
        self.pacing_apply(change, FELIX, via, answered, who)
            .map_err(|message| Outbound::error(None, None, message))
    }

    /// a MICA's `pacing-set` (the `set-pacing` tool, after the human's y/N),
    /// answered with `pacing-answer` (on a change, its `detail` says the
    /// pacing now); whether the line was one
    pub(super) fn pacing_take(&mut self, session: &str, payload: &Value) -> bool {
        if payload.get("type").and_then(Value::as_str) != Some("pacing-set") {
            return false;
        }
        let req = payload
            .get("req")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let result = self.pacing_from_agent(session, payload);
        let (ok, detail) = match result {
            Ok(()) => (true, self.pacing_said()),
            Err(detail) => {
                self.audit_pacing_refused(session, payload, &detail);
                (false, detail)
            }
        };
        self.tell_agent(session, &Request::PacingAnswer { req, ok, detail });
        true
    }

    fn pacing_from_agent(&mut self, session: &str, payload: &Value) -> Result<(), String> {
        if !self.pacing.offered.contains(session) {
            return Err("the session was not offered pacing".into());
        }
        let change = match serde_json::from_value::<Line>(payload.clone()) {
            Ok(Line::PacingSet { change, .. }) => change,
            _ => return Err("a pacing-set line this harness can't read".into()),
        };
        change.check()?;
        // a watcher's `decide` yes to this very change: to the approval
        // still MICA's last, within the minute, taken so it counts once; a
        // `pacing-set` without one changes nothing (sp-maha-1)
        let yes = self.pacing.yes.remove(session);
        let last = self
            .sessions
            .get(session)
            .and_then(|live| live.runtime.last_approval());
        let now = self.pacing_now();
        let yes = yes.filter(|yes| {
            Some(&yes.ask) == last.as_ref() && now - yes.at <= YES_FOR && approves(&yes.subject, change)
        });
        let away = self
            .sessions
            .get(session)
            .and_then(|live| live.runtime.summary())
            .is_some_and(|summary| summary.get("state") == Some(&json!("paused")));
        if away {
            return Err("the agent is away".into());
        }
        let Some(yes) = yes else {
            return Err(NOT_APPROVED.into());
        };
        // the setter is the session's own agent, never what the line says
        let live = self.sessions.get(session).ok_or("the session is gone")?;
        let microspace = super::starting::microspace_of(live);
        let stamp = self.stamp_of(session).unwrap_or_default();
        let by = self.shown_as(session, &microspace, &stamp);
        let who = self.audit_who(session);
        let answered = Answered {
            client: yes.client,
            phone: yes.phone,
            remote: yes.remote,
        };
        self.pacing_apply(change, &by, "agent", answered, who)
    }

    /// a watcher's `decide` approve reached the session: if it answered
    /// MICA's pacing approval, it is that approval's yes (sp-maha-1)
    pub(super) fn pacing_yes_given(&mut self, session: &str, client: ClientId, asked: Option<&Asked>) {
        let Some(asked) = asked else {
            return;
        };
        let pacing = |s: &&String| s.starts_with(SET_PACING) || s.starts_with(SET_PACING_LINE);
        let Some(subject) = asked.subject.as_ref().filter(pacing) else {
            return;
        };
        let answered = self.answered_by(client);
        let yes = PacingYes {
            ask: asked.id.clone(),
            subject: subject.clone(),
            client: answered.client,
            phone: answered.phone,
            remote: answered.remote,
            at: self.pacing_now(),
        };
        self.pacing.yes.insert(session.to_owned(), yes);
    }

    /// a MICA's `pacing-set` refused: the audit line says so, and why
    fn audit_pacing_refused(&self, session: &str, payload: &Value, detail: &str) {
        if !self.audit.is_on() {
            return;
        }
        let who = self.audit_who(session).unwrap_or_else(|| self.harness_who());
        let change = match serde_json::from_value::<Line>(payload.clone()) {
            Ok(Line::PacingSet { change, .. }) => serde_json::to_value(change).unwrap_or(Value::Null),
            _ => Value::Null,
        };
        self.audit.append(
            who,
            KIND_HARNESS,
            auditing::fields(vec![
                ("event", json!("pacing-refused")),
                ("change", change),
                ("detail", json!(detail)),
            ]),
        );
    }

    /// who a client is, for the audit: a phone's or a Mac's, local or remote
    pub(super) fn answered_by(&self, client: ClientId) -> Answered {
        Answered {
            client,
            phone: self.push_clients.contains_key(&client),
            remote: self.clients.0.get(&client).is_some_and(|c| c.remote),
        }
    }

    /// the pacing now, in words, for a `pacing-answer`'s `detail`
    fn pacing_said(&self) -> String {
        let Some(pacing) = self.pacing.last.as_ref() else {
            return String::new();
        };
        let mut said = format!(
            "policy {}, speed {}",
            policy_word(pacing.policy),
            speed_words(pacing.speed)
        );
        if let Some(over) = &pacing.r#override {
            said.push_str(&format!(
                "; override {} until {}",
                policy_word(over.policy),
                limits::until_text(over.until, self.pacing_now())
            ));
        }
        said
    }
}

/// the client that answered for a change, as its audit line names it
#[derive(Clone, Copy, Debug)]
pub(super) struct Answered {
    pub(super) client: ClientId,
    phone: bool,
    pub(super) remote: bool,
}

impl Answered {
    /// `phone` for a client that registered a push token, else `mac`
    pub(super) fn kind(self) -> &'static str {
        if self.phone { "phone" } else { "mac" }
    }
}

/// the head of MICA's pacing approvals' subjects
const SET_PACING: &str = "set-pacing:";

/// the head of the subject MICA 3.74 asks a toolbox's `set-pacing` line
/// with: `set-pacing --- pacing-set {json}`, the json the line's change
/// (fx-microharness `tool_asks.rs`; 113452)
const SET_PACING_LINE: &str = "set-pacing --- pacing-set ";

/// a MICA `pacing-set` refused for want of the human's yes
const NOT_APPROVED: &str = "The human has not approved this change --- nothing changed";

/// whether an approval's subject is MICA's for `change` (fx-microharness
/// `tools/pacing.rs` `change_of`: `set-pacing: policy P`, `set-pacing:
/// override P for L`, `set-pacing: back to the policy`; or a toolbox
/// line's, `set-pacing --- pacing-set {json}`, whose json reads as that
/// very change)
fn approves(subject: &str, change: Change) -> bool {
    if let Some(json) = subject.strip_prefix(SET_PACING_LINE) {
        return serde_json::from_str::<Change>(json)
            .is_ok_and(|said| said == change && said.check().is_ok());
    }
    let word = |value: Value| value.as_str().unwrap_or_default().to_owned();
    let said = match change {
        Change::Policy(policy) => format!("policy {}", policy_word(policy)),
        Change::Override { policy, length } => format!(
            "override {} for {}",
            policy_word(policy),
            word(serde_json::to_value(length).unwrap_or(Value::Null))
        ),
        Change::Back => "back to the policy".into(),
        Change::Other => return false,
    };
    let squeezed = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    squeezed(subject) == squeezed(&format!("set-pacing: {said}"))
}

/// a policy as its word
fn policy_word(policy: Policy) -> String {
    serde_json::to_value(policy)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_day_turns_at_the_systems_local_midnight() {
        // a moment in each half of the year, so a daylight-saving offset is
        // met in one of them where the system has one
        for now in [1_780_000_000_i64, 1_795_000_000] {
            let offset = local_offset(now);
            let day = local_day(now);
            assert_eq!(day, (now + offset).div_euclid(86_400));
            // the next local midnight: the day before it, the next day at it
            let midnight = (day + 1) * 86_400 - local_offset((day + 1) * 86_400);
            assert_eq!(local_day(midnight - 1), day);
            assert_eq!(local_day(midnight), day + 1);
        }
    }

    #[test]
    fn one_macrospace_has_one_pacing_key_however_its_root_is_spelt() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("space");
        std::fs::create_dir(&root).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let key = pacing_key(&root);
        assert_eq!(key.len(), KEY_LEN);
        assert!(key.chars().all(|c| c.is_ascii_hexdigit()), "{key}");
        assert_eq!(pacing_key(&link), key);
        assert_eq!(pacing_key(&dir.path().join("space/")), key);
        assert_eq!(pacing_key(&dir.path().join("space/../space")), key);
        // a root that isn't there is keyed as given, and differs
        assert_ne!(pacing_key(&dir.path().join("gone")), key);
    }

    #[test]
    fn a_reviewers_role_is_the_old_review_or_one_named_for_it() {
        for role in ["review", "reviewer", "code-reviewer", "design-reviewer"] {
            assert!(reviews(role), "{role}");
        }
        for role in ["other", "engineer", "designer", "reviewers-lead", ""] {
            assert!(!reviews(role), "{role}");
        }
    }
}
